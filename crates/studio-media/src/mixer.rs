//! What is heard of the Clips of a plan, sample by sample. Playback gets its
//! sound from here.

use std::path::PathBuf;
use std::sync::Arc;

use studio_core::{MediaError, MediaReader, PlaybackClip, Rational, SampleStream, SoundFormat};

/// The samples of a second in each channel, and how many channels there are.
pub(crate) const RATE: u32 = SoundFormat::PROJECT.sample_rate;
pub(crate) const CHANNELS: usize = SoundFormat::PROJECT.layout.channels();
/// How many streams stay open that the last samples weren't made of, so that a
/// loop or a seek back opens nothing.
const KEPT: usize = 2;

/// The first sample that starts at or after `time`, in the project's rate.
pub(crate) fn first_sample(time: Rational) -> u64 {
    first_sample_of(time, 1)
}

/// The first sample that starts at or after `times` times `time`.
pub(crate) fn first_sample_of(time: Rational, times: u64) -> u64 {
    let den = i128::from(time.den());
    let samples = i128::from(time.num().max(0)) * i128::from(RATE);
    let samples = samples.saturating_mul(i128::from(times));
    u64::try_from(samples.saturating_add(den - 1) / den).unwrap_or(u64::MAX)
}

/// Mixes the sounds of a plan, and keeps those open that it is at.
pub(crate) struct Mixer {
    reader: Arc<dyn MediaReader>,
    /// The latest used first.
    open: Vec<Open>,
    /// What was read last.
    read: Vec<f32>,
}

struct Open {
    file: PathBuf,
    stream: Box<dyn SampleStream>,
    /// The sample it gives next, or would if the sound went on.
    at: u64,
}

impl Mixer {
    pub(crate) fn new(reader: Arc<dyn MediaReader>) -> Mixer {
        Mixer {
            reader,
            open: Vec::new(),
            read: Vec::new(),
        }
    }

    /// Puts into `out` what is heard of `sounds` from the `from`th sample on:
    /// the sum of those that play then, however loud it gets.
    pub(crate) fn mix(
        &mut self,
        sounds: &[PlaybackClip],
        from: u64,
        out: &mut [f32],
    ) -> Result<(), MediaError> {
        out.fill(0.0);
        let to = from + (out.len() / CHANNELS) as u64;
        let mut used = 0;
        for sound in sounds {
            let (start, end) = (first_sample(sound.start), first_sample(sound.end));
            let (start, end) = (start.max(from), end.min(to));
            if start >= end {
                continue;
            }
            let Some(at) = media_sample(sound, start) else {
                continue;
            };
            let part = (start - from) as usize * CHANNELS..(end - from) as usize * CHANNELS;
            self.add(sound, at, &mut out[part])?;
            used += 1;
        }
        self.open.truncate(used + KEPT);
        Ok(())
    }

    /// Adds the samples of `sound`'s media from the `at`th on to `out`. Past
    /// its end it is silent.
    fn add(&mut self, sound: &PlaybackClip, at: u64, out: &mut [f32]) -> Result<(), MediaError> {
        let is_its = |open: &Open| open.file == sound.file;
        let ready = |open: &Open| is_its(open) && open.at == at;
        let found = self.open.iter().position(ready);
        let found = found.or_else(|| self.open.iter().position(is_its));
        let mut open = match found {
            Some(found) => self.open.remove(found),
            None => Open {
                file: sound.file.clone(),
                stream: self.reader.open_sound(&sound.file, SoundFormat::PROJECT)?,
                at: 0,
            },
        };
        if open.at != at {
            open.stream.seek(at)?;
        }
        self.read.resize(out.len(), 0.0);
        let mut heard = 0;
        while heard < out.len() {
            let got = open.stream.read(&mut self.read[heard..])? * CHANNELS;
            if got == 0 {
                break;
            }
            heard += got;
        }
        for (sum, sample) in out.iter_mut().zip(&self.read[..heard]) {
            *sum += sample;
        }
        open.at = at + (out.len() / CHANNELS) as u64;
        self.open.insert(0, open);
        Ok(())
    }
}

/// Which sample of its media `sound` plays at the `sample`th of all. The two
/// are the same way apart throughout, so none is played twice or left out.
fn media_sample(sound: &PlaybackClip, sample: u64) -> Option<u64> {
    let ahead = sound.in_point.checked_sub(sound.start)?;
    let (num, den) = (i128::from(ahead.num()), i128::from(ahead.den()));
    // The nearest whole number of samples.
    let ahead = (2 * num * i128::from(RATE) + den).div_euclid(2 * den);
    u64::try_from(i128::from(sample) + ahead).ok()
}
