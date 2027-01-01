//! Splats as `.ply`, as the training of 3D Gaussian Splatting writes them.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};

use studio_core::{Correction, MediaError, Millionths};

use super::{Gaussian, MAX_DEGREE, Splat, checked_count, color, harmonics};
use crate::three_d::{damaged, unreadable, unsupported};

/// What every `.ply` begins with.
pub(in crate::three_d) const MAGIC: &[u8] = b"ply";

/// The longest header, in bytes.
const MAX_HEADER: u64 = 1 << 16;
/// How many Gaussians are read at a time.
const AT_A_TIME: usize = 4096;

/// Half a turn about z, as they are trained with x to the right, y down and z to
/// the front.
const UPRIGHT: Correction = Correction {
    rotation: [
        Millionths::ZERO,
        Millionths::ZERO,
        Millionths::ONE,
        Millionths::ZERO,
    ],
    scale: Millionths::ONE,
};

pub(in crate::three_d) fn read(file: File) -> Result<Splat, MediaError> {
    let size = file.metadata().map_err(unreadable)?.len();
    let mut file = BufReader::new(file);
    let header = Header::read(&mut file)?;
    let layout = header.layout()?;
    let mut left = checked_count(header.count)?;
    let needed = header.count * header.stride as u64;
    if size.saturating_sub(header.length) < needed {
        return Err(damaged(format!(
            "it says that it has {} Gaussians, and there are fewer",
            header.count
        )));
    }
    let mut splat = Splat::new(layout.degree, UPRIGHT);
    splat.reserve(left);
    let mut bytes = vec![0; header.stride * AT_A_TIME];
    while left > 0 {
        let count = left.min(AT_A_TIME);
        let bytes = &mut bytes[..count * header.stride];
        file.read_exact(bytes).map_err(unreadable)?;
        for vertex in bytes.chunks_exact(header.stride) {
            layout.add(vertex, &mut splat);
        }
        left -= count;
    }
    splat.checked()
}

/// What a `.ply` says that it holds.
struct Header {
    /// How long it is itself, in bytes.
    length: u64,
    count: u64,
    /// How many bytes one vertex takes.
    stride: usize,
    /// Where each number of a vertex is in it, and of what type.
    properties: BTreeMap<String, (usize, String)>,
    /// The other things it has, such as faces.
    others: Vec<String>,
}

impl Header {
    fn read(file: &mut impl BufRead) -> Result<Header, MediaError> {
        let mut header = Header {
            length: 0,
            count: 0,
            stride: 0,
            properties: BTreeMap::new(),
            others: Vec::new(),
        };
        let mut file = file.take(MAX_HEADER);
        // Whether what comes next is of the vertices.
        let mut is_vertex = false;
        let mut line = Vec::new();
        loop {
            line.clear();
            header.length += file.read_until(b'\n', &mut line).map_err(unreadable)? as u64;
            if !line.ends_with(b"\n") {
                return Err(damaged("its header has no end"));
            }
            let line = str::from_utf8(&line).map_err(|_| damaged("its header is no text"))?;
            let words: Vec<&str> = line.split_whitespace().collect();
            match words[..] {
                ["end_header"] => return Ok(header),
                ["format", "binary_little_endian", _] => {}
                ["format", format, ..] => {
                    return Err(unsupported(format!(
                        "its numbers are {format}, and only binary_little_endian is read"
                    )));
                }
                ["element", name, count] => {
                    is_vertex = name == "vertex" && header.others.is_empty();
                    match is_vertex {
                        true => {
                            let count = count.parse().ok();
                            header.count = count
                                .ok_or_else(|| damaged("its header has no count of vertices"))?;
                        }
                        false => header.others.push(name.to_owned()),
                    }
                }
                ["property", kind, .., name] if is_vertex => header.property(kind, name)?,
                // Its first line, comments, and what belongs to something else.
                _ => {}
            }
        }
    }

    /// Takes in one number of every vertex.
    fn property(&mut self, kind: &str, name: &str) -> Result<(), MediaError> {
        let size = match kind {
            "char" | "int8" | "uchar" | "uint8" => 1,
            "short" | "int16" | "ushort" | "uint16" => 2,
            "int" | "int32" | "uint" | "uint32" | "float" | "float32" => 4,
            "double" | "float64" => 8,
            _ => {
                return Err(unsupported(format!(
                    "its vertices have a {kind}, which no splat has"
                )));
            }
        };
        let place = (self.stride, kind.to_owned());
        if self.properties.insert(name.to_owned(), place).is_some() {
            return Err(damaged(format!("its vertices have two {name}")));
        }
        self.stride += size;
        Ok(())
    }

    /// Where the numbers of a Gaussian are, or why there is none.
    fn layout(&self) -> Result<Layout, MediaError> {
        let has = |name: &str| self.properties.contains_key(name);
        let has_other = |what: &str| self.others.iter().any(|name| name == what);
        if has("packed_position") || has_other("chunk") {
            return Err(unsupported(
                "it is a compressed .ply, and splats are read from .ply only as training writes \
                 them",
            ));
        }
        if !has("scale_0") || !has("f_dc_0") {
            let what = match has_other("face") {
                true => "a mesh",
                false => "a cloud of points",
            };
            return Err(unsupported(format!(
                "it is {what}, and only splats are read from .ply"
            )));
        }
        let rest = self.properties.keys();
        let rest = rest.filter(|name| name.starts_with("f_rest_")).count();
        let degree = (0..=MAX_DEGREE).find(|degree| harmonics(*degree) * 3 == rest);
        let degree = degree.ok_or_else(|| {
            unsupported(format!(
                "its Gaussians have {rest} numbers of harmonics each, which is no degree from 0 \
                 to 3"
            ))
        })?;
        let place = |name: String| match self.properties.get(&name) {
            Some((at, kind)) if matches!(&**kind, "float" | "float32") => Ok(*at),
            Some((_, kind)) => Err(unsupported(format!("its {name} is a {kind}, not a float"))),
            None => Err(damaged(format!("its Gaussians have no {name}"))),
        };
        let three = |name: &str| -> Result<[usize; 3], MediaError> {
            let [a, b, c] = [0, 1, 2].map(|nth| place(format!("{name}_{nth}")));
            Ok([a?, b?, c?])
        };
        let [x, y, z] = ["x", "y", "z"].map(|name| place(name.to_owned()));
        let [w, i, j, k] = [0, 1, 2, 3].map(|nth| place(format!("rot_{nth}")));
        // All that are red come first, then all that are green.
        let each = harmonics(degree);
        let rest = (0..each).flat_map(|nth| [nth, each + nth, 2 * each + nth]);
        let rest = rest.map(|nth| place(format!("f_rest_{nth}")));
        Ok(Layout {
            position: [x?, y?, z?],
            scale: three("scale")?,
            rotation: [i?, j?, k?, w?],
            color: three("f_dc")?,
            opacity: place("opacity".to_owned())?,
            degree,
            harmonics: rest.collect::<Result<_, _>>()?,
        })
    }
}

/// Where in a vertex each number of its Gaussian is.
struct Layout {
    position: [usize; 3],
    /// Logarithms.
    scale: [usize; 3],
    rotation: [usize; 4],
    /// Of the constant harmonic.
    color: [usize; 3],
    /// Before the sigmoid that training puts it through.
    opacity: usize,
    degree: u8,
    /// In the order of [`Splat::harmonics`].
    harmonics: Vec<usize>,
}

impl Layout {
    fn add(&self, vertex: &[u8], splat: &mut Splat) {
        let number = |at: usize| {
            let bytes = vertex[at..].first_chunk().copied().unwrap_or_default();
            f32::from_le_bytes(bytes)
        };
        let gaussian = Gaussian {
            position: self.position.map(number),
            scale: self.scale.map(|at| number(at).exp()),
            rotation: self.rotation.map(number),
            color: self.color.map(|at| color(number(at))),
            opacity: 1.0 / (1.0 + (-number(self.opacity)).exp()),
        };
        splat.push(gaussian, self.harmonics.iter().map(|at| number(*at)));
    }
}
