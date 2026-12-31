//! What is heard of the Tracks of a plan, sample by sample. Playback gets its
//! sound from here.

use std::path::PathBuf;
use std::sync::Arc;

use studio_core::{
    MediaError, MediaReader, PlaybackClip, PlaybackTrack, Rational, SampleStream, SoundFormat,
    SoundLayout,
};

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
    /// How many of those are at the samples that are mixed now.
    used: usize,
    /// What was read last.
    read: Vec<f32>,
    /// What one Track sounds like, in its own layout.
    track: Vec<f32>,
}

struct Open {
    file: PathBuf,
    layout: SoundLayout,
    stream: Box<dyn SampleStream>,
    /// The sample it gives next, or would if the sound went on.
    at: u64,
}

impl Mixer {
    pub(crate) fn new(reader: Arc<dyn MediaReader>) -> Mixer {
        Mixer {
            reader,
            open: Vec::new(),
            used: 0,
            read: Vec::new(),
            track: Vec::new(),
        }
    }

    /// Puts into `out` what is heard of `tracks` from the `from`th sample on:
    /// the sum of the Clips that play then, however loud it gets.
    pub(crate) fn mix(
        &mut self,
        tracks: &[PlaybackTrack],
        from: u64,
        out: &mut [f32],
    ) -> Result<(), MediaError> {
        out.fill(0.0);
        self.used = 0;
        for track in tracks {
            if self.mix_track(track, from, out.len() / CHANNELS)? {
                for (heard, sample) in out
                    .chunks_exact_mut(CHANNELS)
                    .zip(self.track.chunks_exact(track.layout.channels()))
                {
                    let [left, right] = match track.layout {
                        SoundLayout::Mono => [sample[0]; 2],
                        SoundLayout::Stereo => [sample[0], sample[1]],
                    };
                    heard[0] += left;
                    heard[1] += right;
                }
            }
        }
        self.open.truncate(self.used + KEPT);
        Ok(())
    }

    /// Puts into `self.track` the sum of the Clips of `track` over `count`
    /// samples, in its layout. Returns whether any plays then.
    fn mix_track(
        &mut self,
        track: &PlaybackTrack,
        from: u64,
        count: usize,
    ) -> Result<bool, MediaError> {
        let channels = track.layout.channels();
        let to = from + count as u64;
        let mut sum = std::mem::take(&mut self.track);
        sum.clear();
        sum.resize(count * channels, 0.0);
        let mut is_heard = false;
        for clip in &track.clips {
            let (start, end) = (first_sample(clip.start), first_sample(clip.end));
            let (start, end) = (start.max(from), end.min(to));
            if start >= end {
                continue;
            }
            let Some(at) = media_sample(clip, start) else {
                continue;
            };
            let part = (start - from) as usize * channels..(end - from) as usize * channels;
            self.add(clip, track.layout, at, &mut sum[part])?;
            is_heard = true;
        }
        self.track = sum;
        Ok(is_heard)
    }

    /// Adds the samples of `clip`'s media from the `at`th on to `out`, which is
    /// in `layout`. Past its end it is silent.
    fn add(
        &mut self,
        clip: &PlaybackClip,
        layout: SoundLayout,
        at: u64,
        out: &mut [f32],
    ) -> Result<(), MediaError> {
        // What another Clip plays now isn't taken from it.
        let free = self.open.iter().enumerate().skip(self.used);
        let mut its = free.filter(|(_, open)| open.file == clip.file && open.layout == layout);
        let found = its
            .clone()
            .find(|(_, open)| open.at == at)
            .or_else(|| its.next());
        let mut open = match found.map(|(index, _)| index) {
            Some(index) => self.open.remove(index),
            None => {
                let format = SoundFormat {
                    layout,
                    ..SoundFormat::PROJECT
                };
                Open {
                    file: clip.file.clone(),
                    layout,
                    stream: self.reader.open_sound(&clip.file, format)?,
                    at: 0,
                }
            }
        };
        if open.at != at {
            open.stream.seek(at)?;
        }
        let channels = layout.channels();
        self.read.resize(out.len(), 0.0);
        let mut heard = 0;
        while heard < out.len() {
            let got = open.stream.read(&mut self.read[heard..])? * channels;
            if got == 0 {
                break;
            }
            heard += got;
        }
        for (sum, sample) in out.iter_mut().zip(&self.read[..heard]) {
            *sum += sample;
        }
        open.at = at + (out.len() / channels) as u64;
        self.open.insert(0, open);
        self.used += 1;
        Ok(())
    }
}

/// Which sample of its media `clip` plays at the `sample`th of all. The two
/// are the same way apart throughout, so none is played twice or left out. A
/// Clip that starts between two samples is heard from the next one on, so
/// that one plays its first.
fn media_sample(clip: &PlaybackClip, sample: u64) -> Option<u64> {
    let ahead = clip.in_point.checked_sub(clip.start)?;
    let (num, den) = (i128::from(ahead.num()), i128::from(ahead.den()));
    let ahead = (num * i128::from(RATE)).div_euclid(den);
    u64::try_from(i128::from(sample) + ahead).ok()
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use studio_core::{BlobHash, FrameRequest, FrameStream, MediaSpec, MediaWriter};
    use tempfile::TempDir;

    use super::*;
    use crate::{Decoding, Reader, Writer};

    /// Reads as usual, and counts how many sounds it opened.
    struct Counting(Reader, AtomicUsize);

    impl MediaReader for Counting {
        fn probe(&self, file: &Path) -> Result<MediaSpec, MediaError> {
            self.0.probe(file)
        }

        fn open(
            &self,
            file: &Path,
            request: FrameRequest,
        ) -> Result<Box<dyn FrameStream>, MediaError> {
            self.0.open(file, request)
        }

        fn open_sound(
            &self,
            file: &Path,
            format: SoundFormat,
        ) -> Result<Box<dyn SampleStream>, MediaError> {
            self.1.fetch_add(1, Ordering::Relaxed);
            self.0.open_sound(file, format)
        }
    }

    struct Bench {
        reader: Arc<Counting>,
        dir: TempDir,
    }

    impl Bench {
        fn new() -> Bench {
            let reader = Counting(Reader::new(Decoding::Software), AtomicUsize::new(0));
            Bench {
                reader: Arc::new(reader),
                dir: tempfile::tempdir().unwrap(),
            }
        }

        /// A file of `samples`, interleaved.
        fn file(&self, name: &str, layout: SoundLayout, samples: &[f32]) -> PathBuf {
            let file = self.dir.path().join(name);
            let format = SoundFormat {
                layout,
                ..SoundFormat::PROJECT
            };
            let mut sink = Writer::new().create_sound(&file, format).unwrap();
            sink.write(samples).unwrap();
            sink.finish().unwrap();
            file
        }

        /// The first `count` samples of `tracks`, mixed `block` at a time.
        fn mixed(&self, tracks: &[PlaybackTrack], count: usize, block: usize) -> Vec<[f32; 2]> {
            let mut mixer = Mixer::new(self.reader.clone());
            let mut out = vec![9.0; count * 2];
            let mut from = 0;
            for part in out.chunks_mut(block * 2) {
                mixer.mix(tracks, from, part).unwrap();
                from += part.len() as u64 / 2;
            }
            Vec::from_iter(out.chunks_exact(2).map(|pair| [pair[0], pair[1]]))
        }
    }

    /// The time `num / den` samples from the start.
    fn at(num: i64, den: u32) -> Rational {
        Rational::new(num, den * RATE).unwrap()
    }

    /// `file` from the `in_point`th sample on, heard between two times.
    fn clip(file: &Path, start: Rational, end: Rational, in_point: i64) -> PlaybackClip {
        PlaybackClip {
            blob: BlobHash::of(b"sound"),
            file: file.to_owned(),
            start,
            end,
            in_point: at(in_point, 1),
        }
    }

    fn track<const N: usize>(layout: SoundLayout, clips: [PlaybackClip; N]) -> PlaybackTrack {
        PlaybackTrack {
            layout,
            clips: clips.into(),
        }
    }

    const STEREO: SoundLayout = SoundLayout::Stereo;

    #[test]
    fn each_clip_is_heard_in_its_place_and_all_add_up() {
        let bench = Bench::new();
        // An impulse on the left, and four samples later one on the right.
        let mut clicks = [0.0; 16];
        (clicks[4], clicks[13]) = (0.5, -0.25);
        let clicks = bench.file("clicks.wav", STEREO, &clicks);
        let steady = bench.file("steady.wav", SoundLayout::Mono, &[0.75; 8]);
        let tracks = [
            track(
                STEREO,
                [
                    clip(&clicks, at(10, 1), at(18, 1), 0),
                    // It touches the first, and starts with its second sample.
                    clip(&clicks, at(18, 1), at(23, 1), 1),
                ],
            ),
            // Its file is over after 8 of these 20 samples.
            track(STEREO, [clip(&steady, at(12, 1), at(32, 1), 0)]),
        ];

        let whole = bench.mixed(&tracks, 40, 40);

        let mut expected = [[0.0; 2]; 40];
        expected[12..20].fill([0.75; 2]);
        // The first: 10 + 2, 10 + 6. The second: 18 + 2 - 1, and its other
        // impulse, at 18 + 6 - 1, is cut away.
        expected[12][0] += 0.5;
        expected[16][1] -= 0.25;
        expected[19][0] += 0.5;
        assert_eq!(whole, expected);
        // However it is asked for.
        assert_eq!(bench.mixed(&tracks, 40, 1), expected);
        assert_eq!(bench.mixed(&tracks, 40, 7), expected);
    }

    #[test]
    fn a_clip_between_two_samples_is_heard_from_the_next_one() {
        let bench = Bench::new();
        let rising = bench.file("rising.wav", SoundLayout::Mono, &[0.125, 0.25, 0.5]);
        // From 2 1/5 or 2 4/5, and for as long as the file.
        for start in [11, 14] {
            let whole = clip(&rising, at(start, 5), at(start + 15, 5), 0);
            let tracks = [track(STEREO, [whole])];

            let heard = bench.mixed(&tracks, 8, 8);
            let heard = Vec::from_iter(heard.iter().map(|pair| pair[0]));

            assert_eq!(heard, [0.0, 0.0, 0.0, 0.125, 0.25, 0.5, 0.0, 0.0]);
        }
    }

    #[test]
    fn a_mono_track_is_heard_on_both_sides_alike() {
        let bench = Bench::new();
        let wide = bench.file("wide.wav", STEREO, &[0.5, -0.25].repeat(4));
        let steady = bench.file("steady.wav", SoundLayout::Mono, &[0.25; 4]);
        let all = |file: &Path| clip(file, at(0, 1), at(4, 1), 0);

        for (layout, expected) in [(SoundLayout::Mono, [0.125; 2]), (STEREO, [0.5, -0.25])] {
            let heard = bench.mixed(&[track(layout, [all(&wide)])], 4, 4);
            assert_eq!(heard, [expected; 4]);
            let heard = bench.mixed(&[track(layout, [all(&steady)])], 4, 4);
            assert_eq!(heard, [[0.25; 2]; 4]);
        }
    }

    #[test]
    fn what_goes_over_full_scale_is_kept_as_it_is() {
        let bench = Bench::new();
        let loud = bench.file("loud.wav", STEREO, &[0.75, -0.75].repeat(4));
        let all = track(STEREO, [clip(&loud, at(0, 1), at(4, 1), 0)]);

        let heard = bench.mixed(&[all.clone(), all], 4, 4);

        assert_eq!(heard, [[1.5, -1.5]; 4]);
    }

    /// Each has a stream of its own, which reads on without a seek.
    #[test]
    fn one_file_in_two_clips_at_once_is_opened_twice_and_no_more() {
        let bench = Bench::new();
        let rising = Vec::from_iter((0..4000).map(|index| index as f32 / 8192.0));
        let rising = bench.file("rising.wav", SoundLayout::Mono, &rising);
        let own = track(STEREO, [clip(&rising, at(0, 1), at(4000, 1), 0)]);
        let later = track(STEREO, [clip(&rising, at(100, 1), at(4000, 1), 0)]);

        let heard = bench.mixed(&[own, later], 4000, 256);

        let of = |index: usize| index as f32 / 8192.0;
        for (index, sample) in heard.into_iter().enumerate() {
            let expected = of(index) + index.checked_sub(100).map_or(0.0, of);
            assert_eq!(sample, [expected; 2], "sample {index}");
        }
        assert_eq!(bench.reader.1.load(Ordering::Relaxed), 2);
    }
}
