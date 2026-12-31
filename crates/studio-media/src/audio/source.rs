//! A file's sound in its own rate and channels, each sample at its exact
//! place.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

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
/// How far, in milliseconds, a block may be from where the one before it ends
/// and still count as following it, unless a whole block fits between them.
/// Some recorders' timestamps are that uneven.
const JITTER: i64 = 40;
/// The longest silence, in seconds, that a timestamp is believed about.
const LONGEST_GAP: i64 = 24 * 60 * 60;
/// Places and timestamps are kept within this, so that adding a few of them
/// can't overflow however damaged a file is.
const FURTHEST: i64 = 1 << 60;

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
/// the millisecond, which is dozens of samples, so a block's exact place comes
/// from counting. After a seek there is nothing to count from. Its place is
/// then the one nearest its timestamp of those a block can start at, since
/// most encoders cut sound into blocks of one size. (libav calls them frames.)
#[derive(Clone, Copy)]
struct Places {
    /// The timestamp of a block that starts at `place`.
    timestamp: i64,
    place: i64,
    /// Every block starts a multiple of `block` from `grid`.
    grid: i64,
    block: i64,
    /// Samples in a tick of the time base.
    tick: Rational,
}

impl Places {
    /// Where the block at `timestamp` starts, give or take the rounding.
    fn about(&self, timestamp: i64) -> i64 {
        let ticks = i128::from(timestamp) - i128::from(self.timestamp);
        let samples = nearest(ticks * i128::from(self.tick.num()), self.tick.den());
        self.place + samples
    }

    /// Where the block at `timestamp` starts, or `None` if its timestamp is
    /// too coarse to say.
    fn exactly(&self, timestamp: i64) -> Option<i64> {
        let about = self.about(timestamp);
        if self.tick <= Rational::whole(1) {
            return Some(about);
        }
        let blocks = nearest(i128::from(about - self.grid), self.block as u32);
        let on_grid = self.grid + blocks * self.block;
        // Further off than timestamps round, it is a block of another size.
        ((on_grid - about).abs() <= self.rounding()).then_some(on_grid)
    }

    /// How many samples two timestamps may be off together.
    fn rounding(&self) -> i64 {
        2 * self.tick.num() / i64::from(self.tick.den()) + 1
    }

    /// The last timestamp that isn't after `place`.
    fn timestamp_of(&self, place: i64) -> i64 {
        let samples = i128::from(place) - i128::from(self.place);
        let ticks = samples * i128::from(self.tick.den());
        self.timestamp + within(ticks.div_euclid(i128::from(self.tick.num())))
    }
}

/// `num / den` to the nearest whole number, or the furthest there is.
fn nearest(num: i128, den: u32) -> i64 {
    let den = i128::from(den);
    within((num + den / 2).div_euclid(den))
}

fn within(value: i128) -> i64 {
    value.clamp(i128::from(-FURTHEST), i128::from(FURTHEST)) as i64
}

/// The decoded blocks of an open input, one at a time.
struct Blocks {
    input: Input,
    decoder: Decoder,
    packet: Packet,
    /// The last block decoded.
    raw: RawFrame,
    /// Packets that end before this timestamp aren't decoded.
    skip_to: Option<i64>,
    /// Whether something didn't decode since the last block that did.
    is_missing: bool,
    is_draining: bool,
}

impl Blocks {
    fn new(input: Input, decoding: Decoding) -> Result<Blocks, MediaError> {
        Ok(Blocks {
            decoder: Decoder::open(&input, decoding)?,
            input,
            packet: Packet::new(),
            raw: RawFrame::new(),
            skip_to: None,
            is_missing: false,
            is_draining: false,
        })
    }

    /// The timestamp of the last block decoded.
    fn timestamp(&self) -> Option<i64> {
        let timestamp = self.raw.timestamp()?;
        Some(within(i128::from(timestamp)))
    }

    /// Decodes the next block that has any samples into `raw`. `false` at the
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
                && starts.saturating_add(self.packet.duration()) < to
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
/// has a picture, that one's first Frame.
pub(super) struct Source {
    file: PathBuf,
    decoding: Decoding,
    blocks: Blocks,
    to_float: ToFloat,
    sample_rate: u32,
    speakers: Vec<Speaker>,
    /// Where the first sample is.
    first: i64,
    places: Places,
    /// Pieces decoded and not yet handed on.
    ready: VecDeque<Piece>,
    /// Where the next block starts if it follows the last. `None` after a
    /// seek.
    next: Option<i64>,
}

impl Source {
    /// The sound of `file`, open as `input`, from its first sample.
    pub(super) fn new(file: &Path, input: Input, decoding: Decoding) -> Result<Source, MediaError> {
        let time_base = input.time_base();
        let picture = input.picture_starts();
        let is_opus = input.is_opus();
        let mut blocks = Blocks::new(input, decoding)?;
        if !blocks.next()? {
            return Err(undecodable());
        }
        let sample_rate = blocks.raw.sample_rate();
        let speakers = blocks.raw.speakers();
        let tick = time_base
            .checked_mul(Rational::whole(i64::from(sample_rate)))
            .filter(|&tick| tick > Rational::ZERO && !speakers.is_empty())
            .ok_or_else(|| unsupported("its sound has no rate, channels or time base"))?;
        let to_float = ToFloat::like(&blocks.raw)?;
        let mut source = Source {
            file: file.to_owned(),
            decoding,
            to_float,
            sample_rate,
            speakers,
            first: 0,
            places: Places {
                timestamp: blocks.timestamp().unwrap_or(0),
                place: 0,
                grid: 0,
                block: i64::from(blocks.raw.samples()),
                tick,
            },
            ready: VecDeque::new(),
            next: None,
            blocks,
        };
        // In ticks of the sound's own time base.
        let picture = picture.and_then(|starts| starts.checked_mul(time_base.recip()?));
        if let Some(picture) = picture {
            let starts = nearest(i128::from(picture.num()), picture.den());
            let first = -source.places.about(starts);
            // Within the rounding, they start together.
            if first.abs() > source.places.rounding() && first.abs() <= source.longest_gap() {
                source.first = first;
            }
        }
        source.places.place = source.first;
        source.next = Some(source.first);
        source.keep()?;
        // The first block may lack what the encoder padded, so it is where it
        // ends, and how long the second is, that say where others start.
        source.places.grid = source.end();
        if source.blocks.next()? {
            source.places.block = i64::from(source.blocks.raw.samples());
            if is_opus {
                // It may mix blocks of any multiple of 2.5 ms.
                source.places.block = i64::from(sample_rate / 400).max(1);
            }
            let start = source.keep()?;
            if let Some(timestamp) = source.blocks.timestamp() {
                source.places.timestamp = timestamp;
                source.places.place = start;
                source.places.grid = start;
            }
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
            if !self.blocks.next()? {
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
            && !self.counts_only()
            && self.jump(run_up).is_ok()
            && self.starts_by(place - self.samples_in(LEAST_RUN_UP))
        {
            return self.advance(place);
        }
        *self = Source::new(&self.file, self.reopen()?, self.decoding)?;
        self.advance(place)
    }

    /// Decodes all of it from its first sample, and says what it is, or gives
    /// `None` once `cancelled` says so.
    pub(super) fn measure(
        mut self,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<AudioSpec>, MediaError> {
        while self.piece()?.is_some() {
            if cancelled() {
                return Ok(None);
            }
        }
        if self.end() <= 0 {
            return Err(unsupported("its sound ends before its picture starts"));
        }
        let duration = Rational::new(self.end(), self.sample_rate)
            .map_err(|_| unsupported("its length can't be held in exact time"))?;
        Ok(Some(AudioSpec {
            codec: self.blocks.input.codec_name(),
            sample_rate: self.sample_rate,
            channels: self.speakers.len() as u32,
            duration,
        }))
    }

    /// Whether there is nothing more.
    pub(super) fn has_ended(&mut self) -> Result<bool, MediaError> {
        let Some(piece) = self.piece()? else {
            return Ok(true);
        };
        self.ready.push_front(piece);
        Ok(false)
    }

    /// Whether only counting from the start says where a block is, because its
    /// timestamps are coarse and Vorbis mixes blocks of two sizes.
    fn counts_only(&self) -> bool {
        self.blocks.input.is_vorbis() && self.places.tick > Rational::whole(1)
    }

    fn samples_in(&self, milliseconds: i64) -> i64 {
        i64::from(self.sample_rate) * milliseconds / 1000
    }

    fn longest_gap(&self) -> i64 {
        i64::from(self.sample_rate) * LONGEST_GAP
    }

    fn reopen(&self) -> Result<Input, MediaError> {
        Input::open_sound(&self.file)?.ok_or(MediaError::NoSound)
    }

    /// Puts the block just decoded where it belongs, and says where that is.
    fn keep(&mut self) -> Result<i64, MediaError> {
        let samples = self.to_float.convert(&self.blocks.raw)?;
        let channels = self.speakers.len();
        let is_missing = std::mem::take(&mut self.blocks.is_missing);
        let start = match (self.next, self.blocks.timestamp()) {
            (Some(next), Some(timestamp)) => {
                let apart = self.places.about(timestamp) - next;
                let rounding = self.places.rounding();
                let length = (samples.len() / channels) as i64;
                let fits_a_block = apart > rounding && apart + rounding >= length;
                let is_off = apart.abs() > self.samples_in(JITTER) || fits_a_block || is_missing;
                if is_off && apart.abs() <= self.longest_gap() {
                    let exactly = self.places.exactly(timestamp);
                    exactly.unwrap_or(next + apart)
                } else {
                    next
                }
            }
            (Some(next), None) => next,
            (None, Some(timestamp)) => {
                let exactly = self.places.exactly(timestamp);
                exactly.ok_or_else(|| unsupported("its timestamps are too coarse to seek by"))?
            }
            (None, None) => return Err(unsupported("its sound has no timestamps")),
        };
        let mut piece = Piece { start, samples };
        let end = piece.end(channels);
        if let Some(next) = self.next {
            piece.cut(next, channels);
        }
        self.next = Some(self.next.map_or(end, |next| next.max(end)));
        if !piece.samples.is_empty() {
            self.ready.push_back(piece);
        }
        Ok(start)
    }

    /// Has decoding go on from about `place`.
    fn jump(&mut self, place: i64) -> Result<(), MediaError> {
        let timestamp = self.places.timestamp_of(place);
        if self.blocks.input.seeks_by_guess() || self.blocks.seek(timestamp).is_err() {
            // Packets of sound are small, and quickly read without decoding
            // them.
            self.blocks.skip(self.reopen()?, timestamp);
        }
        self.ready.clear();
        self.next = None;
        Ok(())
    }

    /// Whether, after a jump, the sound goes on from `place` or before.
    fn starts_by(&mut self, place: i64) -> bool {
        while self.ready.is_empty() {
            if !matches!(self.blocks.next(), Ok(true)) || self.keep().is_err() {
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
