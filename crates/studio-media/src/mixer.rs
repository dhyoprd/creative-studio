//! What is heard of the Tracks of a plan, sample by sample. Playback gets its
//! sound from here.

use std::path::PathBuf;
use std::sync::Arc;

use studio_core::{
    HeardClip, MediaError, MediaReader, PlaybackClip, PlaybackTrack, Rational, SampleStream,
    SoundFormat, SoundLayout,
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
    /// What one Track sounds like, in its own layout.
    track: Vec<f32>,
}

struct Open {
    file: PathBuf,
    layout: SoundLayout,
    stream: Box<dyn SampleStream>,
    /// The sample it gives next, or would if the sound went on.
    at: u64,
    /// The samples up to there that it gave last. So another plan can be mixed
    /// over the same time without a seek back, which can take long.
    last: Vec<f32>,
}

impl Open {
    /// Whether `last` is `len` samples of all channels from the `at`th on.
    fn has_read(&self, at: u64, len: usize) -> bool {
        let count = (len / self.layout.channels()) as u64;
        self.last.len() == len && at + count == self.at
    }

    /// Reads into `last` as many samples from the `at`th on. Past the end they
    /// are silent.
    fn read(&mut self, at: u64, len: usize) -> Result<(), MediaError> {
        if self.at != at {
            self.stream.seek(at)?;
        }
        let channels = self.layout.channels();
        self.last.clear();
        self.last.resize(len, 0.0);
        let mut done = 0;
        while done < len {
            let got = self.stream.read(&mut self.last[done..])? * channels;
            if got == 0 {
                break;
            }
            done += got;
        }
        self.at = at + (len / channels) as u64;
        Ok(())
    }
}

impl Mixer {
    pub(crate) fn new(reader: Arc<dyn MediaReader>) -> Mixer {
        Mixer {
            reader,
            open: Vec::new(),
            used: 0,
            track: Vec::new(),
        }
    }

    /// Puts into `out` what is heard of `tracks` from the `from`th sample on,
    /// however loud it gets: of each Track the sum of the Clips that play then,
    /// each with its gain and fades, then the Track's own gain, pan and mute, and then the
    /// sum of all.
    pub(crate) fn mix(
        &mut self,
        tracks: &[PlaybackTrack],
        from: u64,
        out: &mut [f32],
    ) -> Result<(), MediaError> {
        out.fill(0.0);
        self.used = 0;
        for track in tracks {
            // Nothing is read for a Track that is muted.
            let Some([left, right]) = track.sound.factors() else {
                continue;
            };
            if self.mix_track(track, from, out.len() / CHANNELS)? {
                for (heard, sample) in out
                    .chunks_exact_mut(CHANNELS)
                    .zip(self.track.chunks_exact(track.sound.layout.channels()))
                {
                    // A single channel is heard on both sides.
                    heard[0] += sample[0] * left;
                    heard[1] += sample[sample.len() - 1] * right;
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
        let layout = track.sound.layout;
        let channels = layout.channels();
        let to = from + count as u64;
        let mut sum = std::mem::take(&mut self.track);
        sum.clear();
        sum.resize(count * channels, 0.0);
        let mut is_heard = false;
        for heard in &track.clips {
            let clip = &heard.clip;
            let (start, end) = (first_sample(clip.start), first_sample(clip.end));
            let (start, end) = (start.max(from), end.min(to));
            if start >= end {
                continue;
            }
            let Some(at) = media_sample(clip, start) else {
                continue;
            };
            let part = (start - from) as usize * channels..(end - from) as usize * channels;
            self.add(heard, layout, start, at, &mut sum[part])?;
            is_heard = true;
        }
        self.track = sum;
        Ok(is_heard)
    }

    /// Adds to `out`, which is in `layout`, what is heard of `heard` from the
    /// `from`th sample of all on, which is the `at`th of its media. Past its end
    /// it is silent.
    fn add(
        &mut self,
        heard: &HeardClip,
        layout: SoundLayout,
        from: u64,
        at: u64,
        out: &mut [f32],
    ) -> Result<(), MediaError> {
        let clip = &heard.clip;
        // What another Clip plays now isn't taken from it.
        let free = self.open.iter().enumerate().skip(self.used);
        let mut its = free.filter(|(_, open)| open.file == clip.file && open.layout == layout);
        let is_there = |open: &Open| open.at == at || open.has_read(at, out.len());
        let found = (its.clone())
            .find(|(_, open)| is_there(open))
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
                    last: Vec::new(),
                }
            }
        };
        if !open.has_read(at, out.len()) {
            open.read(at, out.len())?;
        }
        let gain = heard.gain.factor();
        let channels = layout.channels();
        let played = open.last.chunks_exact(channels);
        for ((sum, played), sample) in out.chunks_exact_mut(channels).zip(played).zip(from..) {
            let level = gain * heard.fade(sample);
            for (sum, played) in sum.iter_mut().zip(played) {
                *sum += played * level;
            }
        }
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

    use studio_core::{
        BlobHash, FrameRequest, FrameStream, Gain, MediaSpec, MediaWriter, Pan, TrackSound,
    };
    use tempfile::TempDir;

    use super::*;
    use crate::{Decoding, Reader, Writer};

    /// Reads as usual, and counts how many sounds it opened, and how many
    /// seeks those made.
    struct Counting {
        reader: Reader,
        opened: AtomicUsize,
        seeks: Arc<AtomicUsize>,
    }

    struct CountingStream(Box<dyn SampleStream>, Arc<AtomicUsize>);

    impl SampleStream for CountingStream {
        fn format(&self) -> SoundFormat {
            self.0.format()
        }

        fn seek(&mut self, sample: u64) -> Result<(), MediaError> {
            self.1.fetch_add(1, Ordering::Relaxed);
            self.0.seek(sample)
        }

        fn read(&mut self, samples: &mut [f32]) -> Result<usize, MediaError> {
            self.0.read(samples)
        }
    }

    impl MediaReader for Counting {
        fn probe(&self, file: &Path) -> Result<MediaSpec, MediaError> {
            self.reader.probe(file)
        }

        fn open(
            &self,
            file: &Path,
            request: FrameRequest,
        ) -> Result<Box<dyn FrameStream>, MediaError> {
            self.reader.open(file, request)
        }

        fn open_sound(
            &self,
            file: &Path,
            format: SoundFormat,
        ) -> Result<Box<dyn SampleStream>, MediaError> {
            self.opened.fetch_add(1, Ordering::Relaxed);
            let stream = self.reader.open_sound(file, format)?;
            Ok(Box::new(CountingStream(stream, self.seeks.clone())))
        }
    }

    struct Bench {
        reader: Arc<Counting>,
        dir: TempDir,
    }

    impl Bench {
        fn new() -> Bench {
            let reader = Counting {
                reader: Reader::new(Decoding::Software),
                opened: AtomicUsize::new(0),
                seeks: Arc::default(),
            };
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

        /// How many sounds were opened, and how many seeks were made in them.
        fn counts(&self) -> (usize, usize) {
            let Counting { opened, seeks, .. } = &*self.reader;
            (
                opened.load(Ordering::Relaxed),
                seeks.load(Ordering::Relaxed),
            )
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
    fn clip(file: &Path, start: Rational, end: Rational, in_point: i64) -> HeardClip {
        let clip = PlaybackClip {
            blob: BlobHash::of(b"sound"),
            file: file.to_owned(),
            start,
            end,
            in_point: at(in_point, 1),
        };
        HeardClip::plain(clip)
    }

    fn track<const N: usize>(layout: SoundLayout, clips: [HeardClip; N]) -> PlaybackTrack {
        PlaybackTrack {
            sound: TrackSound::plain(layout),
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

    /// Worked out by hand, at gains that are exact factors: 20 dB is ten times.
    #[test]
    fn a_clips_gain_comes_before_the_sum_and_the_tracks_gain_pan_and_mute_after_it() {
        let bench = Bench::new();
        let steady = |name: &str, layout, samples: &[f32]| {
            let samples = samples.repeat(4);
            let file = bench.file(name, layout, &samples);
            move |hundredths: i32| {
                let mut placed = clip(&file, at(0, 1), at(4, 1), 0);
                placed.gain = Gain::new(hundredths).unwrap();
                placed
            }
        };
        let wide = steady("wide.wav", STEREO, &[0.5, -0.25]);
        let narrow = steady("narrow.wav", SoundLayout::Mono, &[0.125]);
        let sounds = |layout, gain, pan, muted| TrackSound {
            layout,
            gain: Gain::new(gain).unwrap(),
            pan: Pan::new(pan).unwrap(),
            muted,
        };
        let heard = |tracks: &[PlaybackTrack]| {
            let heard = bench.mixed(tracks, 4, 4);
            assert_eq!(heard, [heard[0]; 4]);
            heard[0]
        };
        // Two Clips at once, though the Timeline has none that overlap.
        let both = |sound| PlaybackTrack {
            sound,
            clips: vec![wide(0), narrow(2000)],
        };
        const MONO: SoundLayout = SoundLayout::Mono;

        // 0.5 + 1.25 and -0.25 + 1.25.
        assert_eq!(heard(&[both(sounds(STEREO, 0, 0, false))]), [1.75, 1.0]);
        // Ten times that.
        assert_eq!(heard(&[both(sounds(STEREO, 2000, 0, false))]), [17.5, 10.0]);
        // Then the pan: a half less on the left, and nothing on the right.
        let to_right = both(sounds(STEREO, 2000, 50, false));
        assert_eq!(heard(std::slice::from_ref(&to_right)), [8.75, 10.0]);
        let to_left = both(sounds(STEREO, 2000, -100, false));
        assert_eq!(heard(&[to_left]), [17.5, 0.0]);
        // A mono Track makes one channel first, (0.5 - 0.25) / 2 + 1.25, and
        // that is panned.
        let mono = both(sounds(MONO, 0, 0, false));
        assert_eq!(heard(&[mono]), [1.375; 2]);
        let mono = both(sounds(MONO, 0, -75, false));
        assert_eq!(heard(&[mono]), [1.375, 1.375 * 0.25]);
        // A muted Track adds nothing, whatever its gain, and the others stay.
        let muted = both(sounds(STEREO, 2000, 0, true));
        assert_eq!(heard(&[to_right.clone(), muted.clone()]), [8.75, 10.0]);
        assert_eq!(heard(&[muted]), [0.0; 2]);
        // What each Track is set to is no matter to the others.
        let plain = track(STEREO, [narrow(0)]);
        assert_eq!(heard(&[to_right, plain]), [8.875, 10.125]);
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
        assert_eq!(bench.counts(), (2, 0));
    }

    /// A seek back can take long, as some files are read from their start for
    /// it.
    #[test]
    fn another_plan_over_the_same_time_needs_no_seek() {
        let bench = Bench::new();
        let rising = Vec::from_iter((0..4000).map(|index| index as f32 / 8192.0));
        let rising = bench.file("rising.wav", SoundLayout::Mono, &rising);
        let own = track(STEREO, [clip(&rising, at(0, 1), at(4000, 1), 0)]);
        let later = track(STEREO, [clip(&rising, at(100, 1), at(4000, 1), 0)]);
        let mut louder = own.clone();
        louder.sound.gain = Gain::new(2000).unwrap();
        let (old, new) = ([own, later.clone()], [louder, later]);
        let mut mixer = Mixer::new(bench.reader.clone());

        for block in 0..10 {
            let from = block * 256;
            let mut heard = [[0.0; 512]; 2];
            mixer.mix(&old, from, &mut heard[0]).unwrap();
            mixer.mix(&new, from, &mut heard[1]).unwrap();
            let of = |sample: u64| sample as f32 / 8192.0;
            let last = from + 255;
            let other = of(last - 100);
            let expected = [of(last) + other, of(last) * 10.0 + other];
            assert_eq!(heard.map(|heard| heard[511]), expected);
        }

        assert_eq!(bench.counts(), (2, 0));
    }
}
