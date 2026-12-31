//! A file's sound in its own rate and channels, each sample at its exact
//! place.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use studio_core::{AudioSpec, MediaError, Rational};

use super::{undecodable, unsupported};
use crate::Decoding;
use crate::libav::{Decoder, Input, Packet, RawFrame, Received, Speaker, ToFloat};

/// How long before the sample asked for decoding starts, in milliseconds. A
/// decoder needs a moment to be exact again: Opus 80 of them, and MP3 the
/// frames that hold the bits of the next.
const RUN_UP: i64 = 250;
/// The least of that a seek must leave.
const LEAST_RUN_UP: i64 = 100;
/// How far, in milliseconds, a frame may be from where the one before it ends
/// and still count as following it. Beyond that something is missing between
/// them.
const JITTER: i64 = 40;

/// Samples that follow one another.
pub(super) struct Piece {
    /// The place of the first, counted in each channel from time 0.
    pub(super) start: i64,
    /// Interleaved.
    pub(super) samples: Vec<f32>,
}

impl Piece {
    /// Where the next one's first sample is.
    fn end(&self, channels: usize) -> i64 {
        self.start + (self.samples.len() / channels) as i64
    }

    /// Drops the samples before `place`.
    fn cut(&mut self, place: i64, channels: usize) {
        let Ok(before) = usize::try_from(place - self.start) else {
            return;
        };
        let before = before.saturating_mul(channels).min(self.samples.len());
        self.samples.drain(..before);
        self.start = place;
    }
}

/// How a container's timestamps map to places in the sound. Many keep them to
/// the millisecond, which is dozens of samples, so a frame's exact place comes
/// from counting. After a seek there is nothing to count from. Its place is
/// then the one nearest its timestamp of those a frame can start at, since
/// encoders cut sound into frames of one size.
#[derive(Clone, Copy)]
struct Places {
    /// The timestamp of a frame that starts at `place`.
    timestamp: i64,
    place: i64,
    /// Every frame starts a multiple of this from `place`.
    frame: i64,
    /// Samples in a tick of the time base.
    tick: Rational,
}

impl Places {
    /// Where the frame at `timestamp` starts, give or take the rounding.
    fn about(&self, timestamp: i64) -> i64 {
        let ticks = i128::from(timestamp) - i128::from(self.timestamp);
        let samples = nearest(ticks * i128::from(self.tick.num()), self.tick.den());
        self.place.saturating_add(samples)
    }

    /// Where the frame at `timestamp` starts.
    fn exactly(&self, timestamp: i64) -> i64 {
        let about = self.about(timestamp);
        let frames = nearest(
            i128::from(about) - i128::from(self.place),
            self.frame as u32,
        );
        let on_grid = self.place + frames * self.frame;
        // Further off than timestamps round, it is a frame of another size.
        if (on_grid - about).abs() <= self.rounding() {
            on_grid
        } else {
            about
        }
    }

    /// How many samples two timestamps may be off together.
    fn rounding(&self) -> i64 {
        2 * self.tick.num() / i64::from(self.tick.den()) + 1
    }

    /// The last timestamp that isn't after `place`.
    fn timestamp_of(&self, place: i64) -> i64 {
        let samples = i128::from(place) - i128::from(self.place);
        let ticks = samples * i128::from(self.tick.den());
        let ticks = ticks.div_euclid(i128::from(self.tick.num()));
        let ticks = i64::try_from(ticks).unwrap_or(i64::MAX);
        self.timestamp.saturating_add(ticks)
    }
}

/// `num / den` to the nearest whole number.
fn nearest(num: i128, den: u32) -> i64 {
    let den = i128::from(den);
    i64::try_from((num + den / 2).div_euclid(den)).unwrap_or(i64::MAX)
}

/// The decoded frames of an open input, one at a time.
struct Frames {
    input: Input,
    decoder: Decoder,
    packet: Packet,
    /// The last frame decoded.
    raw: RawFrame,
    /// Packets that end before this timestamp aren't decoded.
    skip_to: Option<i64>,
    /// Whether something didn't decode since the last frame that did.
    is_missing: bool,
    is_draining: bool,
}

impl Frames {
    fn new(input: Input, decoding: Decoding) -> Result<Frames, MediaError> {
        Ok(Frames {
            decoder: Decoder::open(&input, decoding)?,
            input,
            packet: Packet::new(),
            raw: RawFrame::new(),
            skip_to: None,
            is_missing: false,
            is_draining: false,
        })
    }

    /// Decodes the next frame that has any samples into `raw`. `false` at the
    /// end. A damaged packet is passed over.
    fn next(&mut self) -> Result<bool, MediaError> {
        loop {
            match self.decoder.receive(&mut self.raw) {
                Ok(Received::Frame) if self.raw.samples() > 0 => return Ok(true),
                Ok(Received::Frame) => {}
                Ok(Received::Ended) => return Ok(false),
                // Nothing more can come of a decoder that is already draining.
                Ok(Received::NeedsInput) | Err(_) if self.is_draining => return Ok(false),
                Ok(Received::NeedsInput) => self.feed()?,
                Err(_) => {
                    self.is_missing = true;
                    self.feed()?;
                }
            }
        }
    }

    /// Gives the decoder the next packet.
    fn feed(&mut self) -> Result<(), MediaError> {
        while self.input.read(&mut self.packet)? {
            if let (Some(to), Some(starts)) = (self.skip_to, self.packet.timestamp())
                && starts + self.packet.duration() < to
            {
                continue;
            }
            self.skip_to = None;
            self.is_missing |= self.decoder.send(Some(&self.packet)).is_err();
            return Ok(());
        }
        self.is_draining = true;
        self.decoder.send(None)
    }

    /// Has decoding go on in `input` from the first packet that ends at or
    /// after `timestamp`.
    fn skip(&mut self, input: Input, timestamp: i64) {
        self.input = input;
        self.restart();
        self.skip_to = Some(timestamp);
    }

    /// Has decoding go on from the last packet that starts at or before
    /// `timestamp`.
    fn seek(&mut self, timestamp: i64) -> Result<(), MediaError> {
        self.input.seek(timestamp)?;
        self.restart();
        Ok(())
    }

    fn restart(&mut self) {
        self.decoder.flush();
        self.skip_to = None;
        self.is_missing = false;
        self.is_draining = false;
    }
}

/// A file's sound as it decodes. Time 0 is its first sample, or if the file
/// has a picture, that one's first frame.
pub(super) struct Source {
    file: PathBuf,
    decoding: Decoding,
    frames: Frames,
    to_float: ToFloat,
    sample_rate: u32,
    speakers: Vec<Speaker>,
    /// Where the first sample is.
    first: i64,
    places: Places,
    /// Pieces decoded and not yet handed on.
    ready: VecDeque<Piece>,
    /// Where the next frame starts if it follows the last. `None` after a
    /// seek.
    next: Option<i64>,
}

impl Source {
    /// The sound of `file`, open as `input`, from its first sample.
    pub(super) fn new(file: &Path, input: Input, decoding: Decoding) -> Result<Source, MediaError> {
        let time_base = input.time_base();
        let picture = input.picture_starts();
        let is_opus = input.is_opus();
        let mut frames = Frames::new(input, decoding)?;
        if !frames.next()? {
            return Err(undecodable());
        }
        let sample_rate = frames.raw.sample_rate();
        let speakers = frames.raw.speakers();
        let tick = time_base
            .checked_mul(Rational::whole(i64::from(sample_rate)))
            .filter(|&tick| tick > Rational::ZERO && !speakers.is_empty())
            .ok_or_else(|| unsupported("its sound has no rate, channels or time base"))?;
        let to_float = ToFloat::like(&frames.raw)?;
        let mut source = Source {
            file: file.to_owned(),
            decoding,
            to_float,
            sample_rate,
            speakers,
            first: 0,
            places: Places {
                timestamp: frames.raw.timestamp().unwrap_or(0),
                place: 0,
                frame: i64::from(frames.raw.samples()),
                tick,
            },
            ready: VecDeque::new(),
            next: Some(0),
            frames,
        };
        // In ticks of the sound's own time base.
        let picture = picture.and_then(|starts| starts.checked_mul(time_base.recip()?));
        if let Some(picture) = picture {
            let starts = nearest(i128::from(picture.num()), picture.den());
            let first = -source.places.about(starts);
            // Within the rounding, they start together.
            if first.abs() > source.places.rounding() {
                source.first = first;
            }
        }
        source.places.place = source.first;
        source.next = Some(source.first);
        source.keep()?;
        // The first frame may lack what the encoder padded, so it is the
        // second that says how long they are.
        if source.frames.next()? {
            if let (Some(place), Some(timestamp)) = (source.next, source.frames.raw.timestamp()) {
                source.places.timestamp = timestamp;
                source.places.place = place;
            }
            source.places.frame = i64::from(source.frames.raw.samples());
            source.keep()?;
        }
        if is_opus {
            // It may mix frames of any size that is a multiple of 2.5 ms.
            source.places.frame = i64::from(sample_rate / 400).max(1);
        }
        Ok(source)
    }

    pub(super) fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub(super) fn speakers(&self) -> &[Speaker] {
        &self.speakers
    }

    /// Where the sound decoded so far ends.
    pub(super) fn end(&self) -> i64 {
        self.next.unwrap_or(self.first)
    }

    /// The next piece, which starts where the last ended or later, or `None`
    /// at the end.
    pub(super) fn piece(&mut self) -> Result<Option<Piece>, MediaError> {
        while self.ready.is_empty() {
            if !self.frames.next()? {
                return Ok(None);
            }
            self.keep()?;
        }
        Ok(self.ready.pop_front())
    }

    /// Goes to `place`: the next piece starts at it, or after it if there is
    /// no sound there.
    pub(super) fn seek(&mut self, place: i64) -> Result<(), MediaError> {
        let run_up = place - self.samples_in(RUN_UP);
        // Any earlier, a new start decodes it anyway. When jumping fails, a
        // new start is slow for long sound, and always right.
        if run_up > self.first + self.samples_in(RUN_UP)
            && self.jump(run_up).is_ok()
            && self.starts_by(place - self.samples_in(LEAST_RUN_UP))
        {
            return self.advance(place);
        }
        *self = Source::new(&self.file, self.reopen()?, self.decoding)?;
        self.advance(place)
    }

    /// Decodes all of it from its first sample, and says what it is. `None`
    /// if there is nothing from time 0 on, or once `cancelled`.
    pub(super) fn measure(
        mut self,
        cancelled: &AtomicBool,
    ) -> Result<Option<AudioSpec>, MediaError> {
        while self.piece()?.is_some() {
            if cancelled.load(Ordering::Relaxed) {
                return Ok(None);
            }
        }
        if self.end() <= 0 {
            return Ok(None);
        }
        let duration = Rational::new(self.end(), self.sample_rate)
            .map_err(|_| unsupported("its length can't be held in exact time"))?;
        Ok(Some(AudioSpec {
            codec: self.frames.input.codec_name(),
            sample_rate: self.sample_rate,
            channels: self.speakers.len() as u32,
            duration,
        }))
    }

    fn samples_in(&self, milliseconds: i64) -> i64 {
        i64::from(self.sample_rate) * milliseconds / 1000
    }

    fn reopen(&self) -> Result<Input, MediaError> {
        Input::open_sound(&self.file)?.ok_or(MediaError::NoSound)
    }

    /// Puts the frame just decoded where it belongs.
    fn keep(&mut self) -> Result<(), MediaError> {
        let samples = self.to_float.convert(&self.frames.raw)?;
        let is_missing = std::mem::take(&mut self.frames.is_missing);
        let start = match (self.next, self.frames.raw.timestamp()) {
            (Some(next), None) => next,
            (Some(next), Some(timestamp)) => {
                let about = self.places.about(timestamp);
                if (about - next).abs() > self.samples_in(JITTER) {
                    about
                } else if is_missing {
                    self.places.exactly(timestamp)
                } else {
                    next
                }
            }
            (None, Some(timestamp)) => self.places.exactly(timestamp),
            (None, None) => return Err(unsupported("its sound has no timestamps")),
        };
        let channels = self.speakers.len();
        let mut piece = Piece { start, samples };
        let end = piece.end(channels);
        if let Some(next) = self.next {
            piece.cut(next, channels);
        }
        self.next = Some(self.next.map_or(end, |next| next.max(end)));
        if !piece.samples.is_empty() {
            self.ready.push_back(piece);
        }
        Ok(())
    }

    /// Has decoding go on from about `place`.
    fn jump(&mut self, place: i64) -> Result<(), MediaError> {
        let timestamp = self.places.timestamp_of(place);
        if self.frames.input.seeks_by_guess() || self.frames.seek(timestamp).is_err() {
            // Packets of sound are small, and quickly read without decoding
            // them.
            self.frames.skip(self.reopen()?, timestamp);
        }
        self.ready.clear();
        self.next = None;
        Ok(())
    }

    /// Whether, after a jump, the sound goes on from `place` or before.
    fn starts_by(&mut self, place: i64) -> bool {
        while self.ready.is_empty() {
            if !matches!(self.frames.next(), Ok(true)) || self.keep().is_err() {
                return false;
            }
        }
        self.ready[0].start <= place
    }

    /// Drops everything before `place`.
    pub(super) fn advance(&mut self, place: i64) -> Result<(), MediaError> {
        let channels = self.speakers.len();
        while let Some(mut piece) = self.piece()? {
            if piece.end(channels) > place {
                piece.cut(place, channels);
                self.ready.push_front(piece);
                break;
            }
        }
        Ok(())
    }
}
