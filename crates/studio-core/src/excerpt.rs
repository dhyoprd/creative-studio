//! Cutting a part out of a sound: what an Endpoint is sent of a reference that
//! has a range.

use crate::blobs::BlobHash;
use crate::compile::CacheKey;
use crate::exec::{ExecError, MediaRef, Supervisor};
use crate::map_frames::failed;
use crate::media::{SampleDepth, SoundFormat, SoundLayout};
use crate::sound_io::SoundIo;
use crate::time::TimeRange;

/// What the cache knows the `range` of the sound `of` by.
pub(crate) fn key(of: &BlobHash, range: TimeRange) -> CacheKey {
    let keyed = ("excerpt", 1, of, range);
    let bytes = serde_json::to_vec(&keyed).expect("the keyed fields always serialise");
    CacheKey(BlobHash::of(&bytes))
}

/// Cuts `range` out of `sound` and ingests it as 16-bit WAV, which every
/// Provider reads. It keeps its sample rate, and one channel stays one.
pub(crate) fn cut_out(
    io: &SoundIo<'_>,
    supervisor: &dyn Supervisor,
    sound: &MediaRef,
    range: TimeRange,
) -> Result<MediaRef, ExecError> {
    let spec = sound.spec.sound();
    let spec = spec.ok_or_else(|| ExecError::silent(&sound.spec))?;
    let format = SoundFormat {
        sample_rate: spec.sample_rate,
        layout: match spec.channels {
            1 => SoundLayout::Mono,
            _ => SoundLayout::Stereo,
        },
    };
    let [start, end] = [range.start, range.end].map(|time| format.first_sample(time));
    let mut samples = io.open(sound, format)?;
    samples.seek(start).map_err(failed("find the range"))?;
    let mut left = usize::try_from(end.saturating_sub(start)).unwrap_or(usize::MAX);
    let channels = format.layout.channels();
    io.make(supervisor, format, SampleDepth::Int16, |room| {
        let count = left.min(room.len() / channels);
        let read = samples.read(&mut room[..count * channels]);
        let read = read.map_err(failed("read the sound"))?;
        left -= read;
        Ok(read)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::Rational;

    #[test]
    fn a_key_tells_sounds_and_ranges_apart() {
        let (one, other) = (BlobHash::of(b"one"), BlobHash::of(b"other"));
        let from_1_to = |end| TimeRange {
            start: Rational::whole(1),
            end: Rational::whole(end),
        };
        let first = key(&one, from_1_to(2));

        assert_eq!(first, key(&one, from_1_to(2)));
        assert_ne!(first, key(&other, from_1_to(2)));
        assert_ne!(first, key(&one, from_1_to(3)));
    }
}
