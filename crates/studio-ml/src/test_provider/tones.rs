//! The test Provider's procedural sound: tones whose pitches are a pure
//! function of the request, so a test can tell which Take it hears.

use std::path::Path;

use studio_core::{
    BlobHash, JobRequest, MediaError, MediaSpec, MediaWriter, ProviderError, Rational, SampleDepth,
    SoundFormat, SoundLayout, VoiceSource, Word, text_length,
};

use super::frames::{FOLD_START, fold};

/// How far its samples are from silence.
pub const LEVEL: f32 = 0.25;

/// How many samples it says one character of a text for: a twentieth of a
/// second.
const SAMPLES_PER_CHARACTER: u64 = 2400;
/// The shortest text counts as one of this many characters, so that each tone
/// is long enough to tell.
const SHORTEST: u32 = 6;

/// A square wave on every channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tone {
    /// How many samples it stays on one side of silence.
    pub half_period: u64,
    samples: u64,
}

impl Tone {
    /// The `index`th sample of any channel.
    pub fn sample(&self, index: u64) -> f32 {
        match (index / self.half_period).is_multiple_of(2) {
            true => LEVEL,
            false => -LEVEL,
        }
    }
}

/// The half period of the tone that stands for what hashes to `hash`.
fn pitch(hash: u64) -> u64 {
    24 + hash % 200
}

/// What a test hears in speech: three tones of the same length, one after
/// another, by their half periods. The first stands for the text, the second
/// for the voice and the third for the seed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpokenStamp {
    pub text: u64,
    pub voice: u64,
    pub seed: u64,
}

impl SpokenStamp {
    /// That of `text` in the voice with this id.
    pub fn by_id(text: &str, voice_id: &str, seed: u64) -> SpokenStamp {
        SpokenStamp::new(text, fold(FOLD_START, voice_id.as_bytes()), seed)
    }

    /// That of `text` in the voice heard in `sounds`, each the bytes of a file.
    pub fn by_sounds(text: &str, sounds: &[Vec<u8>], seed: u64) -> SpokenStamp {
        let heard = sounds
            .iter()
            .fold(FOLD_START, |hash, file| fold(hash, file));
        SpokenStamp::new(text, heard, seed)
    }

    fn new(text: &str, voice: u64, seed: u64) -> SpokenStamp {
        SpokenStamp {
            text: pitch(fold(FOLD_START, text.as_bytes())),
            voice: pitch(voice),
            seed: pitch(fold(FOLD_START, &seed.to_le_bytes())),
        }
    }

    /// Reads it from the `samples` of one channel of all of the speech, or
    /// `None` if they are no such tones.
    pub fn read(samples: &[f32]) -> Option<SpokenStamp> {
        let [text, voice, seed] = read_three(samples)?;
        Some(SpokenStamp { text, voice, seed })
    }
}

/// What a test hears in music and foley: three tones of about the same length,
/// one after another, by their half periods. The first stands for the prompt
/// and the third for the seed. The second stands for the rest it was made by:
/// of foley the video, and of music whether it is instrumental.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundStamp {
    pub prompt: u64,
    pub rest: u64,
    pub seed: u64,
}

impl SoundStamp {
    /// That of music.
    pub fn music(prompt: &str, instrumental: bool, seed: u64) -> SoundStamp {
        SoundStamp::new(prompt, &[u8::from(instrumental)], seed)
    }

    /// That of the foley of `video`, without words if `prompt` is blank.
    pub fn foley(prompt: &str, video: BlobHash, seed: u64) -> SoundStamp {
        SoundStamp::new(prompt, video.to_hex().as_bytes(), seed)
    }

    fn new(prompt: &str, rest: &[u8], seed: u64) -> SoundStamp {
        SoundStamp {
            prompt: pitch(fold(FOLD_START, prompt.as_bytes())),
            rest: pitch(fold(FOLD_START, rest)),
            seed: pitch(fold(FOLD_START, &seed.to_le_bytes())),
        }
    }

    /// Reads it from the `samples` of one channel of all of the sound, or
    /// `None` if they are no such tones.
    pub fn read(samples: &[f32]) -> Option<SoundStamp> {
        let [prompt, rest, seed] = read_three(samples)?;
        Some(SoundStamp { prompt, rest, seed })
    }

    /// Its tones, over `duration` seconds in all.
    fn tones(self, duration: Rational) -> Tones {
        let samples = SoundFormat::PROJECT.first_sample(duration);
        let stamp = [self.prompt, self.rest, self.seed];
        Tones::in_thirds(stamp, samples, SoundLayout::Stereo)
    }
}

/// The half periods of three tones of the same length, one after another, or
/// `None` if `samples` are no such tones.
fn read_three(samples: &[f32]) -> Option<[u64; 3]> {
    let mut tones = samples
        .chunks_exact((samples.len() / 3).max(1))
        .map(|tone| {
            let turns = tone.iter().position(|sample| *sample < 0.0)?;
            u64::try_from(turns).ok().filter(|turns| *turns > 0)
        });
    let mut next = || tones.next().flatten();
    Some([next()?, next()?, next()?])
}

/// When each word of `text` is said if every character of it takes as long, over
/// `length` seconds.
pub(super) fn words(text: &str, length: Rational) -> Vec<Word> {
    let share = |characters: u32| {
        let share = Rational::new(i64::from(characters), text_length(text).max(1)).ok()?;
        length.checked_mul(share)
    };
    let mut from = 0;
    let parts = text.split(char::is_whitespace).map(|word| {
        let (start, end) = (from, from + text_length(word));
        from = end + 1;
        (word, start, end)
    });
    let words = parts.filter(|(word, ..)| !word.is_empty());
    let word = |(word, start, end): (&str, u32, u32)| {
        Some(Word {
            text: word.to_owned(),
            start: share(start)?,
            end: share(end)?,
        })
    };
    words.filter_map(word).collect()
}

/// The sound a Job makes: one tone after another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Tones {
    tones: Vec<Tone>,
    layout: SoundLayout,
}

impl Tones {
    /// Tones of three `half_periods` that share `samples` alike, as far as
    /// those go into three.
    fn in_thirds(half_periods: [u64; 3], samples: u64, layout: SoundLayout) -> Tones {
        let mut tones = half_periods.map(|half_period| Tone {
            half_period,
            samples: samples / 3,
        });
        tones[2].samples += samples % 3;
        Tones {
            tones: tones.into(),
            layout,
        }
    }

    /// The sound of `request`, whose inputs, if it has any, have this `digest`.
    pub(super) fn new(request: &JobRequest, digest: Option<u64>) -> Result<Tones, ProviderError> {
        match request {
            JobRequest::TextToSoundEffect {
                prompt,
                duration,
                seed,
            } => {
                // A second, if nobody said.
                let duration = duration.unwrap_or(Rational::whole(1));
                let hash = fold(fold(FOLD_START, prompt.as_bytes()), &seed.to_le_bytes());
                let tone = Tone {
                    half_period: pitch(hash),
                    samples: SoundFormat::PROJECT.first_sample(duration),
                };
                Ok(Tones {
                    tones: vec![tone],
                    layout: SoundLayout::Stereo,
                })
            }
            JobRequest::TextToMusic {
                prompt,
                duration,
                instrumental,
                seed,
            } => {
                let duration = duration.unwrap_or(Rational::whole(1));
                Ok(SoundStamp::music(prompt, *instrumental, *seed).tones(duration))
            }
            JobRequest::VideoToAudio {
                video,
                prompt,
                seed,
            } => {
                let MediaSpec::Video(spec) = &video.spec else {
                    return Err(ProviderError::Unsupported {
                        reason: "only a video has foley".to_owned(),
                    });
                };
                let prompt = prompt.as_deref().unwrap_or_default();
                Ok(SoundStamp::foley(prompt, video.blob, *seed).tones(spec.duration))
            }
            JobRequest::TextToSpeech {
                text, voice, seed, ..
            } => {
                let stamp = match voice {
                    VoiceSource::Id(id) => SpokenStamp::by_id(text, id, *seed),
                    VoiceSource::References(_) => {
                        SpokenStamp::new(text, digest.unwrap_or(FOLD_START), *seed)
                    }
                };
                let characters = u64::from(text_length(text).max(SHORTEST));
                let samples = characters * SAMPLES_PER_CHARACTER;
                let stamp = [stamp.text, stamp.voice, stamp.seed];
                Ok(Tones::in_thirds(stamp, samples, SoundLayout::Mono))
            }
            other => Err(ProviderError::Unsupported {
                reason: format!("{} makes no sound", other.capability()),
            }),
        }
    }

    /// How long all of it is, in seconds.
    pub(super) fn length(&self) -> Rational {
        let samples = self.tones.iter().map(|tone| tone.samples).sum::<u64>();
        let samples = i64::try_from(samples).unwrap_or(i64::MAX);
        Rational::new(samples, SoundFormat::PROJECT.sample_rate).expect("the rate isn't 0")
    }

    /// Writes all of it to `file`.
    pub(super) fn write(&self, file: &Path, writer: &dyn MediaWriter) -> Result<(), MediaError> {
        let format = SoundFormat {
            layout: self.layout,
            ..SoundFormat::PROJECT
        };
        let samples = self.tones.iter().flat_map(|tone| {
            let sample = |index| std::iter::repeat_n(tone.sample(index), self.layout.channels());
            (0..tone.samples).flat_map(sample)
        });
        let mut sink = writer.create_sound(file, format, SampleDepth::Float32)?;
        sink.write(&Vec::from_iter(samples))?;
        sink.finish()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_says_its_text_its_voice_and_its_seed() {
        let request = |text: &str, id: &str, seed| JobRequest::TextToSpeech {
            text: text.to_owned(),
            voice: VoiceSource::Id(id.to_owned()),
            language: None,
            seed,
        };
        let heard = |request| {
            let tones = Tones::new(&request, None).unwrap().tones;
            let samples = tones
                .iter()
                .flat_map(|t| (0..t.samples).map(|i| t.sample(i)));
            SpokenStamp::read(&Vec::from_iter(samples)).unwrap()
        };

        let first = heard(request("Hello there", "mara", 1));
        assert_eq!(first, SpokenStamp::by_id("Hello there", "mara", 1));
        let other_voice = heard(request("Hello there", "bo", 1));
        assert_ne!(other_voice.voice, first.voice);
        assert_eq!(
            (other_voice.text, other_voice.seed),
            (first.text, first.seed)
        );
        assert_ne!(heard(request("Hi", "mara", 1)).text, first.text);
        assert_ne!(heard(request("Hi", "mara", 2)).seed, first.seed);
        assert_eq!(SpokenStamp::read(&[0.0; 90]), None);
    }
}
