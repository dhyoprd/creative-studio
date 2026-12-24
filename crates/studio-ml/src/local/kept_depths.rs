//! The depths of a video's Frames, on disk from when the Model says them until
//! the whole video's range is known. A minute at 24 Frames a second is over a
//! gigabyte, more than memory should be asked for.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::path::Path;

/// How many bytes the depths of `frames` Frames take, of `depths` each.
pub(super) fn size(frames: u64, depths: usize) -> u64 {
    frames.saturating_mul(2 * depths as u64)
}

/// Depths being kept, Frame by Frame. Each one takes 16 bits, which divide
/// the range of its own Frame: 256 steps for each grey the map can show if
/// that is as wide as the video's, and more if it is narrower.
///
/// The file has no name, or on Windows is deleted with its last handle, so
/// nothing of it is left however the Job ends, even with the process.
pub(super) struct KeptDepths {
    file: BufWriter<File>,
    /// Of each Frame, how many depths it has, the least of them and by how
    /// much each step adds to it.
    scales: Vec<(usize, f32, f32)>,
}

impl KeptDepths {
    pub fn in_dir(dir: &Path) -> io::Result<KeptDepths> {
        Ok(KeptDepths {
            file: BufWriter::new(tempfile::tempfile_in(dir)?),
            scales: Vec::new(),
        })
    }

    /// Keeps the depths of the next Frame, which are finite.
    pub fn push(&mut self, depths: &[f32]) -> io::Result<()> {
        let least = depths.iter().copied().fold(f32::INFINITY, f32::min);
        let most = depths.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let step = (most - least) / f32::from(u16::MAX);
        let steps = |depth: f32| match step > 0.0 {
            true => ((depth - least) / step).round() as u16,
            false => 0,
        };
        let bytes: Vec<u8> = depths
            .iter()
            .flat_map(|&depth| steps(depth).to_le_bytes())
            .collect();
        self.file.write_all(&bytes)?;
        self.scales.push((depths.len(), least, step));
        Ok(())
    }

    /// Gives them back from the first Frame on.
    pub fn read(self) -> io::Result<Kept> {
        let mut file = self.file.into_inner().map_err(|error| error.into_error())?;
        file.rewind()?;
        Ok(Kept {
            file: BufReader::new(file),
            scales: self.scales.into_iter(),
        })
    }
}

/// Depths that were kept, read back in order.
pub(super) struct Kept {
    file: BufReader<File>,
    scales: std::vec::IntoIter<(usize, f32, f32)>,
}

impl Kept {
    /// Those of the next Frame. Fails past the last one.
    pub fn next(&mut self) -> io::Result<Vec<f32>> {
        let (count, least, step) = self.scales.next().ok_or(io::ErrorKind::UnexpectedEof)?;
        let mut bytes = vec![0; 2 * count];
        self.file.read_exact(&mut bytes)?;
        let steps = bytes.chunks_exact(2);
        Ok(steps
            .map(|pair| least + f32::from(u16::from_le_bytes([pair[0], pair[1]])) * step)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depths_come_back_in_order_and_far_closer_than_a_grey() {
        let dir = tempfile::tempdir().unwrap();
        let frames: [&[f32]; 3] = [&[0.0, 7.25, 1000.0, 3.0], &[5.0; 4], &[-2.0, 2.0]];
        let mut kept = KeptDepths::in_dir(dir.path()).unwrap();
        for frame in frames {
            kept.push(frame).unwrap();
        }

        let mut kept = kept.read().unwrap();

        for (frame, range) in frames.into_iter().zip([1000.0, 0.0, 4.0]) {
            let back = kept.next().unwrap();
            assert_eq!(back.len(), frame.len());
            for (back, depth) in back.iter().zip(frame) {
                assert!((back - depth).abs() <= range / 65_000.0, "{back}, {depth}");
            }
        }
        assert!(kept.next().is_err());
        assert_eq!(size(3, 4), 24);
    }

    /// A crash runs no code of ours, so it has to be gone from the start.
    #[cfg(unix)]
    #[test]
    fn the_file_has_no_name_while_it_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let mut kept = KeptDepths::in_dir(dir.path()).unwrap();
        kept.push(&[1.0, 2.0]).unwrap();

        assert!(dir.path().read_dir().unwrap().next().is_none());
    }
}
