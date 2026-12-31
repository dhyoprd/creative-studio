//! The test Provider's procedural sound: a tone whose pitch is a pure function
//! of the request, so a test can tell which Take it hears.

use std::path::Path;

use studio_core::{
    JobRequest, MediaError, MediaWriter, ProviderError, Rational, SoundFormat, SoundLayout,
};

use super::frames::{FOLD_START, fold};

/// How far its samples are from silence.
pub const LEVEL: f32 = 0.25;

/// A square wave on both channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tone {
    /// How many samples it stays on one side of silence.
    pub half_period: u64,
    samples: u64,
}

impl Tone {
    /// The tone that a Job makes for `request`.
    pub fn new(request: &JobRequest) -> Result<Tone, ProviderError> {
        let JobRequest::TextToSoundEffect {
            prompt,
            duration,
            seed,
        } = request
        else {
            return Err(ProviderError::Unsupported {
                reason: format!("{} makes no sound", request.capability()),
            });
        };
        // A second, if nobody said.
        let duration = duration.unwrap_or(Rational::whole(1));
        let hash = fold(fold(FOLD_START, prompt.as_bytes()), &seed.to_le_bytes());
        Ok(Tone {
            half_period: 24 + hash % 200,
            samples: SoundFormat::PROJECT.first_sample(duration),
        })
    }

    /// The `index`th sample of either channel.
    pub fn sample(&self, index: u64) -> f32 {
        match (index / self.half_period).is_multiple_of(2) {
            true => LEVEL,
            false => -LEVEL,
        }
    }

    /// Writes all of it to `file`.
    pub(super) fn write(&self, file: &Path, writer: &dyn MediaWriter) -> Result<(), MediaError> {
        let format = SoundFormat {
            layout: SoundLayout::Stereo,
            ..SoundFormat::PROJECT
        };
        let samples = (0..self.samples).flat_map(|index| [self.sample(index); 2]);
        let mut sink = writer.create_sound(file, format)?;
        sink.write(&Vec::from_iter(samples))?;
        sink.finish()?;
        Ok(())
    }
}
