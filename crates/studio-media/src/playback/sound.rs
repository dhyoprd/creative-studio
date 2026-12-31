//! The sound of one playback: an open output, and a thread that mixes ahead of
//! it.

use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use studio_core::{MediaError, MediaReader, PlaybackPlan, PlaybackTrack, Rational, TimeRange};

use super::line::{Line, Loudness};
use super::near_add;
use crate::device::{DeviceError, SoundDevice, SoundOutput};
use crate::libav::Resampler;
use crate::lock;
use crate::mixer::{CHANNELS, Mixer, RATE, first_sample, first_sample_of};

/// The samples of each channel that are mixed at a time.
const BLOCK: usize = 1024;

/// Why there is no more sound.
pub(super) enum Trouble {
    /// The output is gone, for this reason.
    Output(DeviceError),
    /// The media can't be read.
    Media(MediaError),
}

pub(super) struct Sound {
    /// Dropped first, so that nothing asks the line for more.
    output: Option<Box<dyn SoundOutput>>,
    line: Arc<Line>,
    sample_rate: u32,
    orders: Arc<Mutex<Orders>>,
    mixing: Option<JoinHandle<()>>,
    /// Where in the source the passage that is played starts, and how many
    /// samples the output had taken before it.
    start: Option<(Rational, u64)>,
}

/// What the mixing thread is told, and what it tells.
#[derive(Default)]
struct Orders {
    /// What to play, and the line's number for it, until the thread takes it.
    next: Option<(u64, Passage)>,
    failure: Option<MediaError>,
}

impl Sound {
    /// Opens an output on `device`. It is silent until it is given something to
    /// play.
    pub(super) fn open(
        device: &dyn SoundDevice,
        reader: Arc<dyn MediaReader>,
        loudness: Arc<Loudness>,
    ) -> Result<Sound, DeviceError> {
        let line = Arc::new(Line::new(loudness));
        let output = device.open(line.clone())?;
        let sample_rate = output.sample_rate();
        line.set_sample_rate(sample_rate);
        let orders = Arc::new(Mutex::new(Orders::default()));
        let mixing = Mixing {
            mixer: Mixer::new(reader),
            line: line.clone(),
            orders: orders.clone(),
            sample_rate,
        };
        let mixing = std::thread::Builder::new()
            .name("studio-playback-sound".to_owned())
            .spawn(move || mixing.run())
            .map_err(|error| DeviceError::Refused {
                reason: format!("cannot start mixing: {error}"),
            })?;
        Ok(Sound {
            output: Some(output),
            line,
            sample_rate,
            orders,
            mixing: Some(mixing),
            start: None,
        })
    }

    /// The time that goes on as it is heard.
    pub(super) fn line(&self) -> &Arc<Line> {
        &self.line
    }

    /// Gets `plan` ready to be heard from `from` on, once the line plays. It is
    /// held now. Nothing that waited is heard any more.
    pub(super) fn play_from(&mut self, plan: &PlaybackPlan, from: Rational) {
        self.start = Some((from, self.line.hold()));
        let passage = Passage::new(plan, from);
        let mut orders = lock(&self.orders);
        orders.next = Some((self.line.start_passage(), passage));
    }

    /// Holds the line, and returns the time that is heard next. It goes on past
    /// the end of a loop.
    pub(super) fn hold(&self) -> Option<Rational> {
        let taken = self.line.hold();
        let (from, before) = self.start?;
        let since = i64::try_from(taken - before).ok()?;
        let since = Rational::new(since, self.sample_rate).ok()?;
        near_add(from, since).ok()
    }

    /// Why it plays no longer, once it doesn't.
    pub(super) fn trouble(&self) -> Option<Trouble> {
        if let Some(error) = lock(&self.orders).failure.take() {
            return Some(Trouble::Media(error));
        }
        let failure = self.output.as_ref().and_then(|output| output.failure());
        failure.map(Trouble::Output)
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        self.output = None;
        self.line.close();
        // Its files are closed once this returns.
        if let Some(mixing) = self.mixing.take() {
            let _ = mixing.join();
        }
    }
}

struct Mixing {
    mixer: Mixer,
    line: Arc<Line>,
    orders: Arc<Mutex<Orders>>,
    sample_rate: u32,
}

impl Mixing {
    fn run(mut self) {
        if let Err(error) = self.mix() {
            lock(&self.orders).failure = Some(error);
        }
    }

    /// Mixes what it is told to until the line closes.
    fn mix(&mut self) -> Result<(), MediaError> {
        // A quarter of a second ahead.
        let ahead = self.sample_rate as usize / 4;
        let mut block = vec![0.0; BLOCK * CHANNELS];
        let mut resampled = Vec::new();
        let (mut number, mut current) = (0, None);
        // Before the first passage there is nothing to mix.
        while self
            .line
            .wait_for_room(number, if number == 0 { 0 } else { ahead })
        {
            if let Some((next, passage)) = lock(&self.orders).next.take() {
                let resampler = match self.sample_rate {
                    RATE => None,
                    other => Some(Resampler::new(CHANNELS, RATE, other)?),
                };
                (number, current) = (next, Some((passage, resampler)));
            }
            let Some((passage, resampler)) = &mut current else {
                continue;
            };
            passage.mix(&mut self.mixer, &mut block)?;
            let samples = match resampler {
                None => &block,
                Some(resampler) => {
                    resampled.clear();
                    resampler.push(&block, &mut resampled)?;
                    &resampled
                }
            };
            self.line.put(number, samples);
        }
        Ok(())
    }
}

/// The samples of a plan in the order they are heard: up to the end of its
/// window and silence from then on, or over and over.
struct Passage {
    sounds: Vec<PlaybackTrack>,
    window: TimeRange,
    looping: bool,
    /// How many times it has started over.
    pass: u64,
    /// The next sample, counted from the window's start over all passes.
    next: u64,
}

impl Passage {
    fn new(plan: &PlaybackPlan, from: Rational) -> Passage {
        let window = plan.window();
        Passage {
            sounds: plan.sounds.clone(),
            window,
            looping: plan.looping,
            pass: 0,
            next: first_sample(from).saturating_sub(first_sample(window.start)),
        }
    }

    /// The first sample of `pass`. A window that isn't a whole number of
    /// samples long has one more in some passes, so that sound and picture
    /// don't drift apart.
    fn start_of(&self, pass: u64) -> u64 {
        let length = self.window.end.checked_sub(self.window.start);
        length.map_or(u64::MAX, |length| first_sample_of(length, pass))
    }

    fn mix(&mut self, mixer: &mut Mixer, mut out: &mut [f32]) -> Result<(), MediaError> {
        while !out.is_empty() {
            let end = self.start_of(self.pass + 1);
            if self.next >= end {
                if !self.looping {
                    out.fill(0.0);
                    return Ok(());
                }
                self.pass += 1;
                continue;
            }
            let count = (end - self.next).min((out.len() / CHANNELS) as u64);
            let (part, rest) = out.split_at_mut(count as usize * CHANNELS);
            let from = first_sample(self.window.start) + self.next - self.start_of(self.pass);
            mixer.mix(&self.sounds, from, part)?;
            self.next += count;
            out = rest;
        }
        Ok(())
    }
}
