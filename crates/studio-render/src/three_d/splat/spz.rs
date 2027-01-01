//! Splats as `.spz`, Niantic's compressed format, of versions 2 to 4. Until 4
//! one gzip stream holds the whole, and since then there is a Zstandard frame
//! for each kind of number.

use std::fs::File;
use std::io::{self, BufReader, Read};

use flate2::read::GzDecoder;
use ruzstd::decoding::StreamingDecoder;
use studio_core::{Correction, MediaError, Millionths};

use super::{Gaussian, MAX_DEGREE, Splat, checked_count, color, harmonics, quaternion};
use crate::three_d::{MAX_FILE, damaged, too_large, unreadable, unsupported};

/// What one begins with, once it is unpacked if need be.
pub(in crate::three_d) const MAGIC: &[u8] = b"NGSP";
/// What one that has to be unpacked first begins with, as much else does.
pub(in crate::three_d) const GZIP: &[u8] = &[0x1F, 0x8B];

/// How long what both kinds of header have is, and the whole of the newer.
const HEADER: usize = 16;
const NEW_HEADER: usize = 32;
/// The most that is read of what follows the Gaussians, in bytes.
const MAX_EXTENSIONS: u64 = 1 << 24;
/// The highest degree that it can have. What is above ours isn't kept.
const HIGHEST_DEGREE: u8 = 4;
/// What the constant harmonic is multiplied by to fit a byte.
const COLOR: f32 = 0.15;

/// Reads `file`. `None` if it is no `.spz`, which only what is unpacked shows.
pub(in crate::three_d) fn read(mut file: File) -> Result<Option<Splat>, MediaError> {
    if file.metadata().map_err(unreadable)?.len() > MAX_FILE {
        return Err(too_large());
    }
    let mut head = [0; HEADER];
    file.read_exact(&mut head[..2]).map_err(unreadable)?;
    let unpacked = match head.starts_with(GZIP) {
        true => {
            let whole = io::Cursor::new([head[0], head[1]]).chain(file);
            let mut unpacked = GzDecoder::new(BufReader::new(whole));
            let found = unpacked.by_ref().take(HEADER as u64);
            let length = fill(found, &mut head)?;
            if !head.starts_with(MAGIC) {
                return Ok(None);
            }
            if length < HEADER {
                return Err(cut_short());
            }
            let header = Header::read(&head)?;
            let columns = header.columns(|length| filled(&mut unpacked, length))?;
            // To the end, where it says whether all was right.
            let rest = taken(&mut unpacked, MAX_EXTENSIONS)?;
            let axes = match header.has_extensions {
                true => axes(&rest)?,
                false => Axes::usual(),
            };
            header.splat(&columns, axes)
        }
        false => {
            let mut bytes = head[..2].to_vec();
            file.read_to_end(&mut bytes).map_err(unreadable)?;
            new(&bytes)
        }
    };
    unpacked?.checked().map(Some)
}

/// Reads one of version 4 or later, which is `bytes`.
fn new(bytes: &[u8]) -> Result<Splat, MediaError> {
    let head = bytes.first_chunk::<NEW_HEADER>().ok_or_else(cut_short)?;
    let header = Header::read(head)?;
    let (streams, places) = (usize::from(head[15]), word(&head[16..]) as usize);
    let extensions = bytes.get(NEW_HEADER..places).ok_or_else(cut_short)?;
    // How long each is before and after it is unpacked, and then all of them.
    let mut lengths = bytes.get(places..).ok_or_else(cut_short)?;
    let mut streamed = lengths.get(streams * 16..).ok_or_else(cut_short)?;
    let columns = header.columns(|length| {
        let wrong = || damaged("its parts are as long as no Gaussians are");
        let (packed, more) = lengths.split_first_chunk::<8>().ok_or_else(wrong)?;
        let (unpacked, more) = more.split_first_chunk::<8>().ok_or_else(wrong)?;
        lengths = more;
        if u64::from_le_bytes(*unpacked) != length as u64 {
            return Err(wrong());
        }
        let packed = usize::try_from(u64::from_le_bytes(*packed)).ok();
        let (stream, after) = packed
            .and_then(|packed| streamed.split_at_checked(packed))
            .ok_or_else(cut_short)?;
        streamed = after;
        let mut stream = StreamingDecoder::new(stream).map_err(|why| wrongly_packed(&why))?;
        let found = filled(&mut stream, length)?;
        // One that goes on holds something else than it says.
        match taken(&mut stream, 0)?.is_empty() {
            true => Ok(found),
            false => Err(wrong()),
        }
    })?;
    let axes = match header.has_extensions {
        true => axes(extensions)?,
        false => Axes::usual(),
    };
    header.splat(&columns, axes)
}

struct Header {
    version: u32,
    count: usize,
    degree: u8,
    /// How many of a position's 24 bits are behind the point.
    fraction: u8,
    has_extensions: bool,
}

/// The numbers of all Gaussians, kind by kind.
struct Columns {
    positions: Vec<u8>,
    opacities: Vec<u8>,
    colors: Vec<u8>,
    scales: Vec<u8>,
    rotations: Vec<u8>,
    harmonics: Vec<u8>,
}

impl Header {
    fn read(bytes: &[u8]) -> Result<Header, MediaError> {
        let version = word(&bytes[4..]);
        if !(2..=4).contains(&version) {
            return Err(unsupported(format!(
                "it is .spz of version {version}, and only 2 to 4 are read"
            )));
        }
        let (degree, fraction) = (bytes[12], bytes[13]);
        if degree > HIGHEST_DEGREE || fraction > 24 {
            return Err(damaged("its header makes no sense"));
        }
        Ok(Header {
            version,
            count: checked_count(word(&bytes[8..]).into())?,
            degree,
            fraction,
            has_extensions: bytes[14] & 2 != 0,
        })
    }

    /// How many bytes a rotation takes.
    fn rotation(&self) -> usize {
        match self.version {
            2 => 3,
            _ => 4,
        }
    }

    /// Takes the columns out of `next`, which gives as many bytes as it is asked
    /// for, in the order that they are written in.
    fn columns(
        &self,
        mut next: impl FnMut(usize) -> Result<Vec<u8>, MediaError>,
    ) -> Result<Columns, MediaError> {
        Ok(Columns {
            positions: next(self.count * 9)?,
            opacities: next(self.count)?,
            colors: next(self.count * 3)?,
            scales: next(self.count * 3)?,
            rotations: next(self.count * self.rotation())?,
            harmonics: match self.degree {
                0 => Vec::new(),
                degree => next(self.count * harmonics(degree) * 3)?,
            },
        })
    }

    fn splat(&self, columns: &Columns, axes: Axes) -> Result<Splat, MediaError> {
        let degree = self.degree.min(MAX_DEGREE);
        let mut splat = Splat::new(degree, axes.upright);
        splat.reserve(self.count);
        let fraction = (-f32::from(self.fraction)).exp2();
        let kept = harmonics(degree);
        for nth in 0..self.count {
            let three = |column: &[u8]| [0, 1, 2].map(|i| f32::from(column[nth * 3 + i]));
            let position = &columns.positions[nth * 9..][..9];
            let rotation = &columns.rotations[nth * self.rotation()..][..self.rotation()];
            let mut gaussian = Gaussian {
                position: [0, 1, 2].map(|i| fixed(&position[i * 3..]) as f32 * fraction),
                scale: three(&columns.scales).map(|x| (x / 16.0 - 10.0).exp()),
                rotation: match *rotation {
                    [x, y, z] => first_three([x, y, z]),
                    _ => smallest_three(word(rotation)),
                },
                color: three(&columns.colors).map(|x| color((x / 255.0 - 0.5) / COLOR)),
                opacity: f32::from(columns.opacities[nth]) / 255.0,
            };
            let each = harmonics(self.degree) * 3;
            let mut harmonics = [0.0; 45];
            let found = &columns.harmonics[nth * each..][..kept * 3];
            for (harmonic, byte) in harmonics.iter_mut().zip(found) {
                *harmonic = (f32::from(*byte) - 128.0) / 128.0;
            }
            if axes.is_mirrored {
                mirror(&mut gaussian, &mut harmonics);
            }
            splat.push(gaussian, harmonics.into_iter().take(kept * 3));
        }
        Ok(splat)
    }
}

// Where x, y or z may point to, in glTF's axes.
const LEFT: [f64; 3] = [1.0, 0.0, 0.0];
const RIGHT: [f64; 3] = [-1.0, 0.0, 0.0];
const UP: [f64; 3] = [0.0, 1.0, 0.0];
const DOWN: [f64; 3] = [0.0, -1.0, 0.0];
const FRONT: [f64; 3] = [0.0, 0.0, 1.0];
const BACK: [f64; 3] = [0.0, 0.0, -1.0];

/// How the axes that it is in lie.
struct Axes {
    /// Whether they are left-handed. Then it is mirrored along x as it is read.
    is_mirrored: bool,
    upright: Correction,
}

impl Axes {
    /// Those of a file that names none: right, up and back.
    fn usual() -> Axes {
        Axes::new([RIGHT, UP, BACK])
    }

    /// By where x, y and z point to.
    fn new([mut x, y, z]: [[f64; 3]; 3]) -> Axes {
        let across = [
            y[1] * z[2] - y[2] * z[1],
            y[2] * z[0] - y[0] * z[2],
            y[0] * z[1] - y[1] * z[0],
        ];
        let is_mirrored = (0..3).map(|i| x[i] * across[i]).sum::<f64>() < 0.0;
        if is_mirrored {
            x = x.map(|side| -side);
        }
        let exact = |part| Millionths::new(part).unwrap_or_default();
        Axes {
            is_mirrored,
            upright: Correction {
                rotation: quaternion([x, y, z]).map(exact),
                scale: Millionths::ONE,
            },
        }
    }
}

/// The axes that `extensions` name, if one of them does: Adobe's `coordinate
/// system`, a number from 1 to 16.
fn axes(mut extensions: &[u8]) -> Result<Axes, MediaError> {
    const COORDINATE_SYSTEM: u32 = 0xADBE_0003;
    while let Some((head, more)) = extensions.split_first_chunk::<8>() {
        let length = word(&head[4..]) as usize;
        let (payload, after) = more.split_at_checked(length).ok_or_else(cut_short)?;
        extensions = after;
        if word(head) != COORDINATE_SYSTEM {
            continue;
        }
        let named = payload.first_chunk::<4>().ok_or_else(cut_short)?;
        // From 1 on x is left and right by turns, and y and z change with the rest.
        let (nth, others) = match word(named) {
            0 => return Ok(Axes::usual()),
            named => (named - 1, (named - 1) / 2),
        };
        let (y, z) = match others {
            0 => (DOWN, BACK),
            1 => (UP, BACK),
            2 => (DOWN, FRONT),
            3 => (UP, FRONT),
            4 => (FRONT, DOWN),
            5 => (FRONT, UP),
            6 => (BACK, DOWN),
            7 => (BACK, UP),
            _ => return Err(unsupported("its axes are none that are known")),
        };
        let x = if nth % 2 == 0 { LEFT } else { RIGHT };
        return Ok(Axes::new([x, y, z]));
    }
    Ok(Axes::usual())
}

/// Turns `gaussian` and its harmonics into what is seen of them in a mirror that
/// x goes through.
fn mirror(gaussian: &mut Gaussian, harmonics: &mut [f32; 45]) {
    gaussian.position[0] *= -1.0;
    gaussian.rotation[1] *= -1.0;
    gaussian.rotation[2] *= -1.0;
    // Those that change their sign with x, by degree: m 1; m -2 and 1; m -2, 1
    // and 3.
    for nth in [2, 3, 6, 9, 12, 14] {
        for channel in &mut harmonics[nth * 3..][..3] {
            *channel *= -1.0;
        }
    }
}

/// A whole number of 24 bits that may be below 0.
fn fixed(bytes: &[u8]) -> i32 {
    i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]) >> 8
}

/// A rotation of which x, y and z are there, and w is what is left.
fn first_three(bytes: [u8; 3]) -> [f32; 4] {
    let [x, y, z] = bytes.map(|byte| f32::from(byte) / 127.5 - 1.0);
    let w = (1.0 - x * x - y * y - z * z).max(0.0).sqrt();
    [x, y, z, w]
}

/// A rotation of which all but the largest are there, as ten bits each from the
/// last on, with the sign as the highest of them. Above them is which is the
/// largest.
fn smallest_three(mut bits: u32) -> [f32; 4] {
    let largest = (bits >> 30) as usize;
    let mut rotation = [0.0; 4];
    let mut left = 1.0;
    for part in (0..4).rev().filter(|part| *part != largest) {
        let share = (bits & 0x1FF) as f32 / 511.0 * std::f32::consts::FRAC_1_SQRT_2;
        rotation[part] = if bits & 0x200 == 0 { share } else { -share };
        left -= share * share;
        bits >>= 10;
    }
    rotation[largest] = left.max(0.0).sqrt();
    rotation
}

/// The first four bytes of `bytes`, as a number.
fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.first_chunk().copied().unwrap_or_default())
}

/// As many bytes as `length`, or what there is of them.
fn fill(mut from: impl Read, bytes: &mut [u8]) -> Result<usize, MediaError> {
    let mut length = 0;
    while length < bytes.len() {
        match from.read(&mut bytes[length..]) {
            Ok(0) => break,
            Ok(more) => length += more,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(wrongly_packed(&error)),
        }
    }
    Ok(length)
}

/// Exactly `length` bytes. Memory is taken only as they come.
fn filled(from: &mut impl Read, length: usize) -> Result<Vec<u8>, MediaError> {
    let mut bytes = Vec::new();
    let found = from.by_ref().take(length as u64).read_to_end(&mut bytes);
    found.map_err(|error| wrongly_packed(&error))?;
    match bytes.len() == length {
        true => Ok(bytes),
        false => Err(cut_short()),
    }
}

/// All that is left, which may be `most` bytes.
fn taken(from: &mut impl Read, most: u64) -> Result<Vec<u8>, MediaError> {
    let mut bytes = Vec::new();
    let found = from.by_ref().take(most + 1).read_to_end(&mut bytes);
    found.map_err(|error| wrongly_packed(&error))?;
    match bytes.len() as u64 > most {
        true => Err(damaged("it unpacks to far more than it says that it holds")),
        false => Ok(bytes),
    }
}

fn cut_short() -> MediaError {
    damaged("it is cut short")
}

fn wrongly_packed(why: &impl ToString) -> MediaError {
    damaged(format!("it can't be unpacked: {}", why.to_string()))
}
