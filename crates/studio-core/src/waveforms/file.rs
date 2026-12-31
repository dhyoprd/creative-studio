//! One waveform on disk: the lowest and highest value of each channel in every
//! few samples, at a few levels of detail, so that any stretch of a sound of
//! any length is read with a few thousand of them.
//!
//! The file is a header, the magic bytes and how many channels and samples
//! there are, then the levels from the finest to the coarsest. A level is its
//! buckets in order, each a pair of floats for each channel. All of it is
//! little-endian.

use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::mem;
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;

use crate::media::SoundFormat;
use crate::time::Rational;

const MAGIC: &[u8; 8] = b"studwav1";
const HEADER: u64 = 8 + 8 + 8;
/// The rate they are of, whatever the sound's own.
pub(super) const RATE: u32 = SoundFormat::PROJECT.sample_rate;
/// How many samples a bucket of each level is of. The finest is under three
/// thousandths of a second.
const LEVELS: [u64; 4] = [128, 128 * 8, 128 * 64, 128 * 512];
/// How many buckets of one level make up one of the next.
const PER_NEXT: usize = 8;
/// A point is made of at least this many buckets, if a level is that fine.
const PER_POINT: u64 = 4;

/// The lowest and the highest value.
type Extremes = [f32; 2];

const NOTHING: Extremes = [f32::INFINITY, f32::NEG_INFINITY];
const SILENCE: Extremes = [0.0; 2];

fn widen(of: &mut Extremes, by: Extremes) {
    *of = [of[0].min(by[0]), of[1].max(by[1])];
}

/// How many buckets of `level` cover this many samples.
fn buckets(level: usize, samples: u64) -> u64 {
    samples.div_ceil(LEVELS[level])
}

/// Writes one from a sound as it is read. The file appears whole or not at
/// all.
pub(super) struct WaveformWriter {
    path: PathBuf,
    file: BufWriter<NamedTempFile>,
    channels: usize,
    samples: u64,
    /// The bucket that each level is at, for each channel, and how many it is
    /// made of so far: samples in the finest, and buckets of the level before
    /// in the others.
    open: Vec<(Vec<Extremes>, usize)>,
    /// The levels after the finest, which go into the file after it.
    coarser: Vec<Vec<Extremes>>,
}

impl WaveformWriter {
    pub(super) fn new(path: &Path, channels: usize) -> io::Result<WaveformWriter> {
        let dir = path.parent().unwrap_or(Path::new(""));
        std::fs::create_dir_all(dir)?;
        let mut file = BufWriter::new(NamedTempFile::new_in(dir)?);
        file.write_all(&[0; HEADER as usize])?;
        Ok(WaveformWriter {
            path: path.to_owned(),
            file,
            channels,
            samples: 0,
            open: vec![(vec![NOTHING; channels], 0); LEVELS.len()],
            coarser: vec![Vec::new(); LEVELS.len() - 1],
        })
    }

    /// Takes the next samples, interleaved.
    pub(super) fn add(&mut self, samples: &[f32]) -> io::Result<()> {
        for sample in samples.chunks_exact(self.channels) {
            let (bucket, count) = &mut self.open[0];
            for (extremes, &value) in bucket.iter_mut().zip(sample) {
                widen(extremes, [value; 2]);
            }
            *count += 1;
            self.samples += 1;
            if *count as u64 == LEVELS[0] {
                self.end_bucket(0)?;
            }
        }
        Ok(())
    }

    /// Ends the bucket that `level` is at, and with it those of the coarser
    /// levels that are full by that.
    fn end_bucket(&mut self, level: usize) -> io::Result<()> {
        let nothing = vec![NOTHING; self.channels];
        let bucket = mem::replace(&mut self.open[level], (nothing, 0)).0;
        match level.checked_sub(1) {
            None => write_extremes(&mut self.file, &bucket)?,
            Some(coarser) => self.coarser[coarser].extend_from_slice(&bucket),
        }
        if let Some((next, count)) = self.open.get_mut(level + 1) {
            for (extremes, &by) in next.iter_mut().zip(&bucket) {
                widen(extremes, by);
            }
            *count += 1;
            if *count == PER_NEXT {
                self.end_bucket(level + 1)?;
            }
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> io::Result<()> {
        for level in 0..LEVELS.len() {
            if self.open[level].1 > 0 {
                self.end_bucket(level)?;
            }
        }
        for level in &self.coarser {
            write_extremes(&mut self.file, level)?;
        }
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(MAGIC)?;
        self.file.write_all(&(self.channels as u64).to_le_bytes())?;
        self.file.write_all(&self.samples.to_le_bytes())?;
        let file = self.file.into_inner().map_err(|error| error.into_error())?;
        file.as_file().sync_all()?;
        file.persist(&self.path).map_err(|error| error.error)?;
        Ok(())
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
    samples: u64,
}

impl WaveformFile {
    /// `None` if there is none at `path`, or not a whole one.
    pub(super) fn open(path: &Path) -> io::Result<Option<WaveformFile>> {
        let mut file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let size = file.metadata()?.len();
        if size < HEADER {
            return Ok(None);
        }
        let mut header = [[0; 8]; 3];
        file.read_exact(header.as_flattened_mut())?;
        let [magic, channels, samples] = header;
        let (channels, samples) = (u64::from_le_bytes(channels), u64::from_le_bytes(samples));
        if magic != *MAGIC || !(1..=2).contains(&channels) {
            return Ok(None);
        }
        let opened = WaveformFile {
            file,
            channels: channels as usize,
            samples,
        };
        // After the last level.
        let whole = opened.start_of(LEVELS.len());
        Ok((whole == Some(size)).then_some(opened))
    }

    /// Where `level` starts in the file, if that is anywhere.
    fn start_of(&self, level: usize) -> Option<u64> {
        let before: u64 = (0..level).map(|level| buckets(level, self.samples)).sum();
        let bytes = before.checked_mul(self.bucket_size())?;
        bytes.checked_add(HEADER)
    }

    fn bucket_size(&self) -> u64 {
        (self.channels * size_of::<Extremes>()) as u64
    }

    /// The extremes of each channel in each of `points` parts of the stretch
    /// from `from` to `to` seconds, which is later. What is heard at some time
    /// is in the point of that time, or if the points are closer together than
    /// the finest level goes, in one no further than that.
    pub(super) fn read(
        &mut self,
        from: Rational,
        to: Rational,
        points: u32,
    ) -> io::Result<Vec<Vec<Extremes>>> {
        let edges = Edges::new(from, to, points);
        let level = (0..LEVELS.len())
            .rev()
            .find(|&level| edges.width_is_at_least(PER_POINT * LEVELS[level]))
            .unwrap_or(0);
        let (size, count) = (LEVELS[level], buckets(level, self.samples));
        // Every bucket is in one point, that which its start is in, except
        // that the last point also has the one that the end is in.
        let of_point = |point: u32| {
            let start = edges.sample(point) / size;
            let end = match point + 1 == points {
                true => edges.sample_after(point + 1).div_ceil(size),
                false => edges.sample(point + 1) / size,
            };
            (start.min(count), end.max(start + 1).min(count))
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
    fn buckets(&mut self, level: usize, first: u64, last: u64) -> io::Result<Vec<Extremes>> {
        let start = self.start_of(level).unwrap_or(HEADER) + first * self.bucket_size();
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
    fn new(from: Rational, to: Rational, points: u32) -> Edges {
        let over = |time: Rational, other: Rational| {
            i128::from(time.num()) * i128::from(other.den()) * i128::from(RATE)
        };
        Edges {
            from: over(from, to),
            to: over(to, from),
            den: i128::from(from.den()) * i128::from(to.den()),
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

    fn time(sample: u64) -> Rational {
        Rational::new(sample as i64, RATE).unwrap()
    }

    /// The waveform of `samples`, written in blocks out of step with it.
    fn waveform(dir: &Path, channels: usize, samples: &[f32]) -> WaveformFile {
        let path = dir.join("ab").join("a.wave");
        let mut writer = WaveformWriter::new(&path, channels).unwrap();
        for block in samples.chunks(1000 * channels) {
            writer.add(block).unwrap();
        }
        writer.finish().unwrap();
        WaveformFile::open(&path).unwrap().unwrap()
    }

    /// Where a file that is silent but for one sample shows it.
    fn seen(file: &mut WaveformFile, from: u64, to: u64, points: u32) -> Vec<usize> {
        let read = file.read(time(from), time(to), points).unwrap();
        let [channel] = &read[..] else {
            panic!("expected one channel");
        };
        assert_eq!(channel.len(), points as usize);
        let is_seen = |(at, extremes): (usize, &Extremes)| {
            (*extremes != SILENCE).then(|| assert_eq!(*extremes, [0.0, 0.9]))?;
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

        // The last level goes to 44 samples, of ten points each.
        assert_eq!(seen, (2560..3000).collect::<Vec<_>>());
    }

    #[test]
    fn there_is_silence_past_the_end_and_each_channel_has_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = waveform(dir.path(), 2, &[0.5, -1.5].repeat(65_536));

        let read = file.read(time(0), time(131_072), 4).unwrap();

        let left = [[0.5, 0.5], [0.5, 0.5], SILENCE, SILENCE];
        let right = [[-1.5, -1.5], [-1.5, -1.5], SILENCE, SILENCE];
        assert_eq!(read, [left, right]);
        let past = file.read(time(500_000), time(600_000), 2).unwrap();
        assert_eq!(past, [[SILENCE; 2]; 2]);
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

        assert_eq!(file.read(time(0), time(9), 2).unwrap(), [[SILENCE; 2]]);
    }
}
