//! One waveform on disk: the lowest and highest value of each channel in every
//! few samples, at a few levels of detail, so that any stretch of a sound of
//! any length is read with a few thousand of them.
//!
//! The file is a header, then the levels from the finest to the coarsest. The
//! header is the magic bytes, how many channels and samples there are, and how
//! many samples a bucket of the finest level is of. A level is its buckets in
//! order, each a pair of floats for each channel. All of it is little-endian.

use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::mem;
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;

use crate::media::SoundFormat;
use crate::time::{Rational, TimeRange};

const MAGIC: &[u8; 8] = b"studwav1";
const HEADER: u64 = 8 * 4;
/// Every sound is read at this rate, so that a bucket is as long in any.
pub(super) const RATE: u32 = SoundFormat::PROJECT.sample_rate;
/// How many buckets of one level make up one of the next.
const PER_NEXT: u64 = 8;
/// The finest level has no more buckets than this, if its sound is as long as
/// it is said to be. So one of up to twenty seconds is kept by the sample, and
/// of one of three minutes every sixth of a thousandth of a second.
const MOST_BUCKETS: u64 = 1 << 20;
/// The coarsest level has buckets of at least this many samples.
const COARSEST: u64 = 1 << 15;
/// A point is made of at least this many buckets, if a level is that fine.
const PER_POINT: u64 = 4;

/// The lowest and the highest value.
type Extremes = [f32; 2];

const NOTHING: Extremes = [f32::INFINITY, f32::NEG_INFINITY];
const SILENCE: Extremes = [0.0; 2];

fn widen(of: &mut Extremes, by: Extremes) {
    *of = [of[0].min(by[0]), of[1].max(by[1])];
}

/// How many samples a bucket of each level is of, if one of the `finest` is of
/// so many.
fn levels(finest: u64) -> Vec<u64> {
    let mut levels = vec![finest];
    let mut size = finest;
    while size < COARSEST {
        size *= PER_NEXT;
        levels.push(size);
    }
    levels
}

/// How many samples a bucket of the finest level is of, for a sound this long.
fn finest(samples: u64) -> u64 {
    let mut finest = 1;
    while samples.div_ceil(finest) > MOST_BUCKETS && finest < COARSEST {
        finest *= PER_NEXT;
    }
    finest
}

/// The bucket that a level is at while it is written.
#[derive(Clone)]
struct Unfinished {
    /// Of each channel.
    extremes: Vec<Extremes>,
    /// How many samples, or buckets of the level before, are in it.
    made_of: u64,
}

impl Unfinished {
    fn new(channels: usize) -> Unfinished {
        Unfinished {
            extremes: vec![NOTHING; channels],
            made_of: 0,
        }
    }

    fn add(&mut self, extremes: impl IntoIterator<Item = Extremes>) {
        for (own, by) in self.extremes.iter_mut().zip(extremes) {
            widen(own, by);
        }
        self.made_of += 1;
    }
}

/// Writes one from a sound as it is read. The file appears whole or not at
/// all.
pub(super) struct WaveformWriter {
    path: PathBuf,
    file: BufWriter<NamedTempFile>,
    channels: usize,
    samples: u64,
    /// How many samples a bucket of the finest level is of.
    finest: u64,
    /// What each level is at.
    unfinished: Vec<Unfinished>,
    /// The levels after the finest, which go into the file after it.
    coarser: Vec<Vec<Extremes>>,
}

impl WaveformWriter {
    /// For a sound of about this many samples.
    pub(super) fn new(path: &Path, channels: usize, samples: u64) -> io::Result<WaveformWriter> {
        let dir = path.parent().unwrap_or(Path::new(""));
        std::fs::create_dir_all(dir)?;
        let mut file = BufWriter::new(NamedTempFile::new_in(dir)?);
        file.write_all(&[0; HEADER as usize])?;
        let finest = finest(samples);
        let levels = levels(finest).len();
        Ok(WaveformWriter {
            path: path.to_owned(),
            file,
            channels,
            samples: 0,
            finest,
            unfinished: vec![Unfinished::new(channels); levels],
            coarser: vec![Vec::new(); levels - 1],
        })
    }

    /// Takes the next samples, interleaved.
    pub(super) fn add(&mut self, samples: &[f32]) -> io::Result<()> {
        for sample in samples.chunks_exact(self.channels) {
            let bucket = &mut self.unfinished[0];
            bucket.add(sample.iter().map(|&value| [drawable(value); 2]));
            self.samples += 1;
            if bucket.made_of == self.finest {
                self.end_bucket(0)?;
            }
        }
        Ok(())
    }

    /// Ends the bucket that `level` is at, and with it those of the coarser
    /// levels that are full by that.
    fn end_bucket(&mut self, level: usize) -> io::Result<()> {
        let next = Unfinished::new(self.channels);
        let ended = mem::replace(&mut self.unfinished[level], next).extremes;
        match level.checked_sub(1) {
            None => write_extremes(&mut self.file, &ended)?,
            Some(coarser) => self.coarser[coarser].extend_from_slice(&ended),
        }
        if let Some(coarser) = self.unfinished.get_mut(level + 1) {
            coarser.add(ended);
            if coarser.made_of == PER_NEXT {
                self.end_bucket(level + 1)?;
            }
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> io::Result<()> {
        for level in 0..self.unfinished.len() {
            if self.unfinished[level].made_of > 0 {
                self.end_bucket(level)?;
            }
        }
        for level in &self.coarser {
            write_extremes(&mut self.file, level)?;
        }
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(MAGIC)?;
        for number in [self.channels as u64, self.samples, self.finest] {
            self.file.write_all(&number.to_le_bytes())?;
        }
        let file = self.file.into_inner().map_err(|error| error.into_error())?;
        file.as_file().sync_all()?;
        file.persist(&self.path).map_err(|error| error.error)?;
        Ok(())
    }
}

/// A damaged file may hold what is no number, or is endless.
fn drawable(value: f32) -> f32 {
    match value.is_nan() {
        true => 0.0,
        false => value.clamp(f32::MIN, f32::MAX),
    }
}

fn write_extremes(file: &mut impl Write, extremes: &[Extremes]) -> io::Result<()> {
    for value in extremes.as_flattened() {
        file.write_all(&value.to_le_bytes())?;
    }
    Ok(())
}

/// One to read.
#[derive(Debug)]
pub(super) struct WaveformFile {
    file: File,
    channels: usize,
    levels: Vec<Level>,
}

/// Where a level of detail is in the file.
#[derive(Debug, Clone, Copy)]
struct Level {
    /// How many samples a bucket of it is of.
    size: u64,
    /// How many buckets it has.
    count: u64,
    /// Where it starts, in bytes.
    start: u64,
}

impl WaveformFile {
    /// `None` if there is none at `path`, or not a whole one.
    pub(super) fn open(path: &Path) -> io::Result<Option<WaveformFile>> {
        let mut file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let file_size = file.metadata()?.len();
        if file_size < HEADER {
            return Ok(None);
        }
        let mut header = [[0; 8]; 4];
        file.read_exact(header.as_flattened_mut())?;
        let [magic, numbers @ ..] = header;
        let [channels, samples, finest] = numbers.map(u64::from_le_bytes);
        let is_known = magic == *MAGIC && (1..=2).contains(&channels);
        if !is_known || !(1..=COARSEST).contains(&finest) {
            return Ok(None);
        }
        let mut opened = WaveformFile {
            file,
            channels: channels as usize,
            levels: Vec::new(),
        };
        let mut start = HEADER;
        for size in levels(finest) {
            let count = samples.div_ceil(size);
            opened.levels.push(Level { size, count, start });
            let bytes = count.checked_mul(opened.bucket_size());
            let Some(end) = bytes.and_then(|bytes| bytes.checked_add(start)) else {
                return Ok(None);
            };
            start = end;
        }
        // After the last level.
        Ok((start == file_size).then_some(opened))
    }

    fn bucket_size(&self) -> u64 {
        (self.channels * size_of::<Extremes>()) as u64
    }

    /// The extremes of each channel in each of `points` parts of `range`,
    /// which is of some time. What is heard at some time is in the point of
    /// that time or in the one after it, or if the points are closer together
    /// than the finest level goes, in one no further off than that.
    pub(super) fn read(&mut self, range: TimeRange, points: u32) -> io::Result<Vec<Vec<Extremes>>> {
        let edges = Edges::new(range, points);
        let fine_enough = |level: &&Level| edges.width_is_at_least(PER_POINT * level.size);
        let level = self.levels.iter().rev().find(fine_enough);
        let level = *level.unwrap_or(&self.levels[0]);
        // Every bucket is in one point. One that an edge is in belongs to the
        // point after that edge, except at the end of the last point.
        let of_point = |point: u32| {
            let start = edges.sample(point) / level.size;
            let end = match point + 1 == points {
                true => edges.sample_after(point + 1).div_ceil(level.size),
                false => edges.sample(point + 1) / level.size,
            };
            (
                start.min(level.count),
                end.max(start.saturating_add(1)).min(level.count),
            )
        };
        let first = of_point(0).0;
        let last = of_point(points - 1).1;
        let read = self.buckets(level, first, last)?;
        let channel = |channel: usize| {
            let extremes = |point: u32| {
                let (start, end) = of_point(point);
                let mut extremes = NOTHING;
                for bucket in start..end {
                    let at = (bucket - first) as usize * self.channels + channel;
                    widen(&mut extremes, read[at]);
                }
                if start < end { extremes } else { SILENCE }
            };
            (0..points).map(extremes).collect()
        };
        Ok((0..self.channels).map(channel).collect())
    }

    /// The buckets of `level` from `first` up to `last`, each channel's in
    /// turn.
    fn buckets(&mut self, level: Level, first: u64, last: u64) -> io::Result<Vec<Extremes>> {
        let start = level.start + first * self.bucket_size();
        let mut bytes = vec![0; ((last - first) * self.bucket_size()) as usize];
        self.file.seek(SeekFrom::Start(start))?;
        self.file.read_exact(&mut bytes)?;
        let floats = bytes.as_chunks::<4>().0.iter().copied();
        let floats: Vec<f32> = floats.map(f32::from_le_bytes).collect();
        Ok(floats.as_chunks::<2>().0.to_vec())
    }
}

/// Where the points of a stretch of time start and end, exactly.
struct Edges {
    /// The samples from 0 to the start and to the end, over `den`.
    from: i128,
    to: i128,
    den: i128,
    points: u32,
}

impl Edges {
    fn new(TimeRange { start, end }: TimeRange, points: u32) -> Edges {
        let over = |time: Rational, other: Rational| {
            i128::from(time.num()) * i128::from(other.den()) * i128::from(RATE)
        };
        Edges {
            from: over(start, end),
            to: over(end, start),
            den: i128::from(start.den()) * i128::from(end.den()),
            points,
        }
    }

    /// The edge before `point`, in samples over `den * points`.
    fn edge(&self, point: u32) -> i128 {
        self.from * i128::from(self.points - point) + self.to * i128::from(point)
    }

    /// The sample that is heard at the edge before `point`.
    fn sample(&self, point: u32) -> u64 {
        let den = self.den * i128::from(self.points);
        u64::try_from(self.edge(point).div_euclid(den)).unwrap_or(u64::MAX)
    }

    /// The first sample that starts at or after that edge.
    fn sample_after(&self, point: u32) -> u64 {
        let den = self.den * i128::from(self.points);
        u64::try_from(-(-self.edge(point)).div_euclid(den)).unwrap_or(u64::MAX)
    }

    /// Whether a point is of at least this many samples.
    fn width_is_at_least(&self, samples: u64) -> bool {
        let of_all = i128::from(samples) * i128::from(self.points);
        self.to - self.from >= of_all * self.den
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From one sample up to another.
    fn range(start: u64, end: u64) -> TimeRange {
        let time = |sample: u64| Rational::new(sample as i64, RATE).unwrap();
        TimeRange {
            start: time(start),
            end: time(end),
        }
    }

    /// The waveform of `samples`, written in blocks out of step with it.
    fn waveform(dir: &Path, channels: usize, samples: &[f32]) -> WaveformFile {
        let path = dir.join("ab").join("a.wave");
        let writer = WaveformWriter::new(&path, channels, (samples.len() / channels) as u64);
        let mut writer = writer.unwrap();
        for block in samples.chunks(1000 * channels) {
            writer.add(block).unwrap();
        }
        writer.finish().unwrap();
        WaveformFile::open(&path).unwrap().unwrap()
    }

    /// Where a file that is silent but for one sample shows it.
    fn seen(file: &mut WaveformFile, from: u64, to: u64, points: u32) -> Vec<usize> {
        let read = file.read(range(from, to), points).unwrap();
        let [channel] = &read[..] else {
            panic!("expected one channel");
        };
        assert_eq!(channel.len(), points as usize);
        let is_seen = |(at, extremes): (usize, &Extremes)| {
            (*extremes != SILENCE).then(|| assert_eq!(extremes[1], 0.9))?;
            Some(at)
        };
        channel.iter().enumerate().filter_map(is_seen).collect()
    }

    #[test]
    fn an_impulse_is_seen_at_its_place_at_every_level_of_detail() {
        let dir = tempfile::tempdir().unwrap();
        // Ninety seconds.
        let (length, at) = (90 * 48_000, 2_345_678);
        let mut samples = vec![0.0; length];
        samples[at] = 0.9;
        let mut file = waveform(dir.path(), 1, &samples);
        let length = length as u64;

        for points in [1, 7, 100, 999, 5000, 10_000] {
            let expected = at as u64 * u64::from(points) / length;
            let seen = seen(&mut file, 0, length, points);
            let [seen] = seen[..] else {
                panic!("seen in {} of {points} points", seen.len());
            };
            let off = expected - seen as u64;
            assert!(off <= 1, "{off} off with {points} points");
        }
    }

    #[test]
    fn a_stretch_shows_what_is_in_it_and_no_more() {
        let dir = tempfile::tempdir().unwrap();
        let mut samples = vec![0.0; 480_000];
        samples[100_000] = 0.9;
        let mut file = waveform(dir.path(), 1, &samples);

        assert_eq!(seen(&mut file, 90_000, 110_000, 10), [5]);
        assert_eq!(seen(&mut file, 0, 99_000, 10), [0; 0]);
        // A quarter of a point further on, as near as it can be told.
        assert_eq!(seen(&mut file, 110_000, 480_000, 10), [0; 0]);
        // By the sample, if a point is no more than one.
        assert_eq!(seen(&mut file, 99_990, 100_010, 20), [10]);
        assert_eq!(seen(&mut file, 100_001, 100_010, 9), [0; 0]);
        // It is the last thing in one that ends right after it.
        assert_eq!(seen(&mut file, 60_001, 100_001, 5), [4]);
    }

    #[test]
    fn more_points_than_samples_show_each_of_them_for_longer() {
        let dir = tempfile::tempdir().unwrap();
        let mut samples = vec![0.0; 300];
        samples[299] = 0.9;
        let mut file = waveform(dir.path(), 1, &samples);

        let seen = seen(&mut file, 0, 300, 3000);

        assert_eq!(seen, (2990..3000).collect::<Vec<_>>());
    }

    #[test]
    fn there_is_silence_past_the_end_and_each_channel_has_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = waveform(dir.path(), 2, &[0.5, -1.5].repeat(65_536));

        let read = file.read(range(0, 131_072), 4).unwrap();

        let left = [[0.5, 0.5], [0.5, 0.5], SILENCE, SILENCE];
        let right = [[-1.5, -1.5], [-1.5, -1.5], SILENCE, SILENCE];
        assert_eq!(read, [left, right]);
        let past = file.read(range(500_000, 600_000), 2).unwrap();
        assert_eq!(past, [[SILENCE; 2]; 2]);
    }

    #[test]
    fn what_is_no_number_is_silent_and_what_is_endless_ends() {
        let dir = tempfile::tempdir().unwrap();
        let samples = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY];
        let mut file = waveform(dir.path(), 1, &samples);

        let read = file.read(range(0, 3), 3).unwrap();

        assert_eq!(read, [[SILENCE, [f32::MAX; 2], [f32::MIN; 2]]]);
    }

    /// An hour takes no more than a few minutes do.
    #[test]
    fn a_long_sound_is_kept_in_less_detail() {
        let second = u64::from(RATE);
        for (seconds, expected) in [(20, 1), (170, 8), (1300, 64), (3600, 512)] {
            assert_eq!(finest(seconds * second), expected, "{seconds} s");
            assert!(*levels(expected).last().unwrap() >= COARSEST);
        }
    }

    #[test]
    fn what_is_cut_short_or_something_else_is_no_waveform() {
        let dir = tempfile::tempdir().unwrap();
        waveform(dir.path(), 1, &[0.5; 9999]);
        let path = dir.path().join("ab").join("a.wave");
        let whole = std::fs::read(&path).unwrap();
        for bytes in [&whole[..whole.len() - 1], &whole[..10], &[7; 5000], &[]] {
            std::fs::write(&path, bytes).unwrap();
            assert!(WaveformFile::open(&path).unwrap().is_none());
        }
    }

    #[test]
    fn a_sound_of_nothing_is_silent() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = waveform(dir.path(), 1, &[]);

        assert_eq!(file.read(range(0, 9), 2).unwrap(), [[SILENCE; 2]]);
    }
}
