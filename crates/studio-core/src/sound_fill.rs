//! A sound that goes with a video: it is filled up with silence to the end of the
//! video, and may not go on after that.

use crate::blobs::BlobHash;
use crate::compile::CacheKey;
use crate::control::is_short;
use crate::exec::{ExecError, MediaRef, Supervisor};
use crate::fitting::seconds;
use crate::map_frames::failed;
use crate::media::{SampleDepth, SoundFormat};
use crate::sound_io::SoundIo;
use crate::time::Rational;

/// Whether `sound` seconds go on after `video` seconds have ended, by more than
/// containers round their times.
pub(crate) fn outlasts(sound: Rational, video: Rational) -> bool {
    is_short(video, sound)
}

/// What is said of one that does.
pub(crate) fn outlasts_message(sound: Rational, video: Rational) -> String {
    format!(
        "the sound is {}, and the video it is to go with is {}: shorten the sound, or use a \
         longer video",
        seconds(sound),
        seconds(video)
    )
}

/// What the cache knows the sound `of` by, filled up to `length`.
pub(crate) fn key(of: &BlobHash, length: Rational) -> CacheKey {
    let keyed = ("sound_fill", 1, of, length);
    let bytes = serde_json::to_vec(&keyed).expect("the keyed fields always serialise");
    CacheKey(BlobHash::of(&bytes))
}

/// Makes `sound` exactly `length` seconds long and ingests it as 16-bit WAV,
/// which every Provider reads: silence follows it, and the little that a
/// container may have rounded it up by is cut. It keeps its sample rate, and
/// one channel stays one.
pub(crate) fn fill_up(
    io: &SoundIo<'_>,
    supervisor: &dyn Supervisor,
    sound: &MediaRef,
    length: Rational,
) -> Result<MediaRef, ExecError> {
    let spec = sound.spec.sound();
    let spec = spec.ok_or_else(|| ExecError::silent(&sound.spec))?;
    let format = SoundFormat::of(spec);
    let mut samples = io.open(sound, format)?;
    let mut left = usize::try_from(format.first_sample(length)).unwrap_or(usize::MAX);
    let channels = format.layout.channels();
    io.make(supervisor, format, SampleDepth::Int16, |room| {
        let count = left.min(room.len() / channels);
        let room = &mut room[..count * channels];
        let read = samples.read(room);
        let read = read.map_err(failed("read the sound"))?;
        room[read * channels..].fill(0.0);
        left -= count;
        Ok(count)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn millis(millis: i64) -> Rational {
        Rational::new(millis, 1000).unwrap()
    }

    #[test]
    fn a_sound_may_end_with_its_video_or_before_and_be_rounded_past_it() {
        for within in [1, 1999, 2000, 2050] {
            assert!(!outlasts(millis(within), millis(2000)), "{within}");
        }
        assert!(outlasts(millis(2051), millis(2000)));
    }

    #[test]
    fn both_lengths_are_said() {
        let said = outlasts_message(millis(2500), millis(2000));

        assert!(said.contains("5/2 s") && said.contains("2 s"), "{said}");
    }

    #[test]
    fn a_key_tells_sounds_and_lengths_apart() {
        let (one, other) = (BlobHash::of(b"one"), BlobHash::of(b"other"));
        let first = key(&one, millis(2000));

        assert_eq!(first, key(&one, Rational::whole(2)));
        assert_ne!(first, key(&other, millis(2000)));
        assert_ne!(first, key(&one, millis(2001)));
    }
}
