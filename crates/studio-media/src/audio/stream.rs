//! A file's sound at the rate and in the layout a consumer asks for.

use std::f32::consts::FRAC_1_SQRT_2;

use studio_core::{MediaError, SampleStream, SoundLayout, SoundRequest};

use super::source::{Piece, Source};
use crate::libav::{Resampler, Speaker};

/// The most silence made at once, in samples of each channel.
const SILENCE: i64 = 8192;
/// How many samples of the lower of two rates a resampler needs before those
/// it gives are what they would be from the start. Its filter reaches over 16.
const FILTER: u128 = 32;

/// An open file's samples.
pub(crate) struct SoundStream {
    source: Source,
    request: SoundRequest,
    mix: Mix,
    /// `None` if the source has the rate asked for.
    resampler: Option<Resampler>,
    /// Decoded, and to be taken in once `taken` gets there.
    piece: Option<Piece>,
    /// How far into the source samples have been taken in.
    taken: i64,
    /// Samples made and not yet given out, from `given` on.
    made: Vec<f32>,
    given: usize,
    /// How far samples have been made, at the rate asked for.
    made_to: u64,
    /// Samples before this place aren't given out.
    give_from: u64,
    has_ended: bool,
}

impl SoundStream {
    pub(super) fn new(source: Source, request: SoundRequest) -> Result<SoundStream, MediaError> {
        let mut stream = SoundStream {
            mix: Mix::new(source.speakers(), request.layout),
            source,
            request,
            resampler: None,
            piece: None,
            taken: 0,
            made: Vec::new(),
            given: 0,
            made_to: 0,
            give_from: 0,
            has_ended: false,
        };
        stream.resampler = stream.new_resampler()?;
        // A video's sound may start before its picture.
        stream.source.advance(0)?;
        if stream.source.has_ended()? {
            return Err(MediaError::NoSound);
        }
        Ok(stream)
    }

    fn channels(&self) -> usize {
        self.request.layout.channels()
    }

    fn new_resampler(&self) -> Result<Option<Resampler>, MediaError> {
        let (from, to) = (self.source.sample_rate(), self.request.sample_rate);
        let resampler = (from != to).then(|| Resampler::new(self.channels(), from, to));
        resampler.transpose()
    }

    /// Makes some more samples, or ends.
    fn make(&mut self) -> Result<(), MediaError> {
        self.made.clear();
        self.given = 0;
        if self.piece.is_none() {
            self.piece = self.source.piece()?;
        }
        let samples = match self.piece.take() {
            Some(piece) if piece.start > self.taken => {
                let silence = (piece.start - self.taken).min(SILENCE);
                self.piece = Some(piece);
                vec![0.0; silence as usize * self.channels()]
            }
            Some(piece) => self.mix.down(piece.samples),
            None => return self.end(),
        };
        self.taken += (samples.len() / self.channels()) as i64;
        match &mut self.resampler {
            Some(resampler) => resampler.push(&samples, &mut self.made)?,
            None => self.made = samples,
        }
        self.made_to += (self.made.len() / self.channels()) as u64;
        self.hold_back();
        Ok(())
    }

    /// Makes the last samples, so that the sound is as long as the source.
    fn end(&mut self) -> Result<(), MediaError> {
        self.has_ended = true;
        if let Some(resampler) = &mut self.resampler {
            resampler.finish(&mut self.made)?;
        }
        let (from, to) = (self.source.sample_rate(), self.request.sample_rate);
        let ends = u128::from(self.source.end().max(0).unsigned_abs()) * u128::from(to);
        let ends = (ends + u128::from(from / 2)) / u128::from(from);
        let ends = u64::try_from(ends).unwrap_or(u64::MAX);
        let missing = ends.saturating_sub(self.made_to) as usize;
        self.made.resize(missing * self.channels(), 0.0);
        self.made_to += missing as u64;
        self.hold_back();
        Ok(())
    }

    /// Passes over what was made from before `give_from`.
    fn hold_back(&mut self) {
        let made = self.made.len() / self.channels();
        let starts = self.made_to - made as u64;
        let before = self.give_from.saturating_sub(starts).min(made as u64);
        self.given = before as usize * self.channels();
    }
}

impl SampleStream for SoundStream {
    fn request(&self) -> SoundRequest {
        self.request
    }

    /// The resampler starts anew at a sample that falls on one of the source,
    /// so that it gives what it would have given from the start.
    fn seek(&mut self, sample: u64) -> Result<(), MediaError> {
        let (from, to) = (self.source.sample_rate(), self.request.sample_rate);
        let shared = gcd(from, to);
        let (from, to) = (u128::from(from / shared), u128::from(to / shared));
        let run_up = if self.resampler.is_some() {
            FILTER * from.div_ceil(to)
        } else {
            0
        };
        let place = u128::from(sample) * from / to;
        let periods = place.saturating_sub(run_up) / from;
        let taken = i64::try_from(periods * from).ok();
        let taken = taken.filter(|&taken| taken < i64::MAX / 2);
        let taken = taken.ok_or_else(|| MediaError::InvalidRequest {
            reason: format!("a seek to sample {sample}, which no sound has"),
        })?;
        self.resampler = self.new_resampler()?;
        self.source.seek(taken)?;
        self.piece = None;
        self.taken = taken;
        self.made.clear();
        self.given = 0;
        self.made_to = (periods * to) as u64;
        self.give_from = sample;
        self.has_ended = false;
        Ok(())
    }

    fn read(&mut self, samples: &mut [f32]) -> Result<usize, MediaError> {
        let channels = self.channels();
        if !samples.len().is_multiple_of(channels) {
            return Err(MediaError::InvalidRequest {
                reason: format!("room for {} samples in {channels} channels", samples.len()),
            });
        }
        let mut filled = 0;
        while filled < samples.len() {
            let ready = &self.made[self.given..];
            if ready.is_empty() {
                if self.has_ended {
                    break;
                }
                self.make()?;
                continue;
            }
            let count = ready.len().min(samples.len() - filled);
            samples[filled..filled + count].copy_from_slice(&ready[..count]);
            self.given += count;
            filled += count;
        }
        Ok(filled / channels)
    }
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// How a source's channels become those asked for.
struct Mix {
    /// The part each channel has in each of those asked for, by that one, or
    /// `None` to leave them as they are.
    parts: Option<Vec<Vec<f32>>>,
    from: usize,
}

impl Mix {
    fn new(speakers: &[Speaker], layout: SoundLayout) -> Mix {
        let parts = match (speakers.len(), layout) {
            (1, SoundLayout::Mono) | (2, SoundLayout::Stereo) => None,
            (1, SoundLayout::Stereo) => Some(vec![vec![1.0], vec![1.0]]),
            (2, SoundLayout::Mono) => Some(vec![vec![0.5, 0.5]]),
            (_, SoundLayout::Stereo) => Some(surround(speakers).to_vec()),
            (_, SoundLayout::Mono) => {
                let [left, right] = surround(speakers);
                let both = left.iter().zip(&right);
                Some(vec![both.map(|(l, r)| (l + r) / 2.0).collect()])
            }
        };
        Mix {
            parts,
            from: speakers.len(),
        }
    }

    fn down(&self, samples: Vec<f32>) -> Vec<f32> {
        let Some(parts) = &self.parts else {
            return samples;
        };
        let heard =
            |sample: &[f32], part: &[f32]| sample.iter().zip(part).map(|(s, p)| s * p).sum();
        let sample = |sample| parts.iter().map(move |part| heard(sample, part));
        samples.chunks_exact(self.from).flat_map(sample).collect()
    }
}

/// The part each of more than two channels has in the left and in the right:
/// the centre and the surrounds 3 dB down, as is usual, and no subwoofer. All
/// of it is lowered so that loud channels together can't clip.
fn surround(speakers: &[Speaker]) -> [Vec<f32>; 2] {
    let part = |(index, speaker): (usize, &Speaker)| match speaker {
        Speaker::Left => [1.0, 0.0],
        Speaker::Right => [0.0, 1.0],
        Speaker::Centre => [FRAC_1_SQRT_2; 2],
        Speaker::SurroundLeft => [FRAC_1_SQRT_2, 0.0],
        Speaker::SurroundRight => [0.0, FRAC_1_SQRT_2],
        Speaker::SurroundCentre => [0.5; 2],
        Speaker::LowFrequency => [0.0; 2],
        Speaker::Elsewhere if index % 2 == 0 => [1.0, 0.0],
        Speaker::Elsewhere => [0.0, 1.0],
    };
    let parts: Vec<[f32; 2]> = speakers.iter().enumerate().map(part).collect();
    let sides = [0, 1].map(|side| parts.iter().map(|part| part[side]).collect::<Vec<f32>>());
    let loudest = sides
        .iter()
        .map(|side| side.iter().sum())
        .fold(1.0, f32::max);
    sides.map(|side| side.iter().map(|part| part / loudest).collect())
}
