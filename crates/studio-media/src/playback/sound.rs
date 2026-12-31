//! The sound of one playback: an open output, and a thread that mixes ahead of
//! it.

use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use studio_core::{MediaError, MediaReader, PlaybackPlan, Rational, SoundFormat, TimeRange};

use super::line::{Line, Loudness};
use super::lock;
use crate::device::{SoundDevice, SoundOutput};
use crate::libav::Resampler;
use crate::mixer::{Mixer, first_sample};

const RATE: u32 = SoundFormat::PROJECT.sample_rate;
const CHANNELS: usize = SoundFormat::PROJECT.layout.channels();
/// The samples of each channel that are mixed at a time.
const BLOCK: usize = 1024;

/// Why there is no more sound.
pub(super) enum Trouble {
    /// The output is gone, for this reason.
    Output(String),
    /// The media can't be read.
    Media(MediaError),
}

pub(super) struct Sound {
    /// Dropped first, so that nothing asks the line for more.
    output: Option<Box<dyn SoundOutput>>,
    line: Arc<Line>,
    score: Arc<Mutex<Score>>,
    mixing: Option<JoinHandle<()>>,
}

/// What the mixing thread is told, and what it tells.
#[derive(Default)]
struct Score {
    /// What to play, and the line's cue for it, until the thread takes it.
    next: Option<(u64, Passage)>,
    failure: Option<MediaError>,
}

impl Sound {
    /// Opens an output on `device`. It is silent until something is cued and
    /// played.
    pub(super) fn open(
        device: &dyn SoundDevice,
        reader: Arc<dyn MediaReader>,
        loudness: Arc<Loudness>,
    ) -> Result<Sound, String> {
        let line = Arc::new(Line::new(loudness));
        let output = device.open(line.clone())?;
        let sample_rate = output.sample_rate();
        line.set_sample_rate(sample_rate);
        let score = Arc::new(Mutex::new(Score::default()));
        let mixing = Mixing {
            mixer: Mixer::new(reader),
            line: line.clone(),
            score: score.clone(),
            sample_rate,
        };
        let mixing = std::thread::Builder::new()
            .name("studio-playback-sound".to_owned())
            .spawn(move || mixing.run())
            .map_err(|error| format!("cannot start mixing: {error}"))?;
        Ok(Sound {
            output: Some(output),
            line,
            score,
            mixing: Some(mixing),
        })
    }

    /// The time that goes on as it is heard.
    pub(super) fn line(&self) -> &Arc<Line> {
        &self.line
    }

    /// Makes `plan` from `from` on what is played next. Nothing that waited is
    /// heard any more.
    pub(super) fn cue(&self, plan: &PlaybackPlan, from: Rational) {
        let passage = Passage::new(plan, from);
        let mut score = lock(&self.score);
        score.next = Some((self.line.cue(), passage));
    }

    /// Why it plays no longer, once it doesn't.
    pub(super) fn trouble(&self) -> Option<Trouble> {
        if let Some(error) = lock(&self.score).failure.take() {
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
    score: Arc<Mutex<Score>>,
    sample_rate: u32,
}

impl Mixing {
    fn run(mut self) {
        if let Err(error) = self.mix() {
            lock(&self.score).failure = Some(error);
        }
    }

    /// Mixes what is cued until the line closes.
    fn mix(&mut self) -> Result<(), MediaError> {
        // A quarter of a second ahead.
        let ahead = self.sample_rate as usize / 4;
        let mut block = vec![0.0; BLOCK * CHANNELS];
        let mut resampled = Vec::new();
        let (mut cue, mut current) = (0, None);
        // Until the first cue there is nothing to mix.
        while self
            .line
            .wait_for_room(cue, if cue == 0 { 0 } else { ahead })
        {
            if let Some((next, passage)) = lock(&self.score).next.take() {
                let resampler = match self.sample_rate {
                    RATE => None,
                    other => Some(Resampler::new(CHANNELS, RATE, other)?),
                };
                (cue, current) = (next, Some((passage, resampler)));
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
            self.line.put(cue, samples);
        }
        Ok(())
    }
}

/// The samples of a plan in the order they are heard: up to the end of its
/// window and silence from then on, or over and over.
struct Passage {
    sounds: Vec<studio_core::PlaybackClip>,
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
        let length = length.unwrap_or(Rational::ZERO);
        let den = i128::from(length.den());
        let samples = i128::from(length.num()) * i128::from(RATE) * i128::from(pass);
        u64::try_from((samples + den - 1).div_euclid(den)).unwrap_or(u64::MAX)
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
