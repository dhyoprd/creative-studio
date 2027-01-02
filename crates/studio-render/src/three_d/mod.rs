//! Decodes 3D Assets, which nothing else in the app does (ADR-0025).
//!
//! Anybody may have made what is read here, so nothing that it says of itself
//! is believed.

mod container;
mod document;
mod draco;
mod looks;
mod mesh;
mod meshopt;
mod nodes;
mod pack;
mod splat;
mod write;

use std::collections::BTreeSet;
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use gltf::Node;
pub(crate) use looks::{Covers, Looks, Material, Picture, Sampling, SeeThrough, Wrap};
pub use mesh::{Mesh, Surface, Vertex};
pub use splat::{Gaussian, Splat};
use studio_core::MediaError;
pub use write::PictureMesh;

use document::{Document, Outline};

/// How much of a file shows what format it is of, in bytes.
const HEAD: u64 = 64;
/// The largest 3D Asset that is read as a whole, in bytes.
const MAX_FILE: u64 = 1 << 30;
/// The most triangles, and the most vertices, that one is drawn with.
const MAX_TRIANGLES: u64 = 10_000_000;
const MAX_VERTICES: u64 = 10_000_000;
/// The furthest that anything in one is from its origin, in metres.
const REACH: f32 = 1e6;

/// Everything that is drawn of a 3D Asset.
#[derive(Debug, Clone, PartialEq)]
pub enum ThreeD {
    Mesh(Mesh),
    Splat(Splat),
}

impl ThreeD {
    /// Reads `file`, whatever its name is, and checks it to its last number.
    /// `None` if it is of no 3D format that is read.
    pub fn read(file: &Path) -> Result<Option<ThreeD>, MediaError> {
        Ok(read(file, None)?.map(|(read, _)| read))
    }

    /// The same with how its surfaces look, for whoever draws it. Their pictures
    /// are no wider or higher than `max_side`. A splat says so itself.
    pub(crate) fn to_draw(file: &Path, max_side: u32) -> Result<(ThreeD, Looks), MediaError> {
        read(file, Some(max_side))?.ok_or_else(|| unsupported("it is of no 3D format"))
    }

    /// The `.glb` that the glTF at `file` is together with the files that it
    /// needs. `None` if it is complete by itself, or is no glTF.
    pub fn packed(file: &Path) -> Result<Option<Vec<u8>>, MediaError> {
        pack::packed(file)
    }
}

/// Reads `file`, and its looks if they are to be no larger than `max_side`.
fn read(file: &Path, max_side: Option<u32>) -> Result<Option<(ThreeD, Looks)>, MediaError> {
    let (file, head) = opened(file)?;
    let splat = |splat| (ThreeD::Splat(splat), Looks::default());
    let read = || {
        let is_line = |rest: &[u8]| rest.starts_with(b"\n") || rest.starts_with(b"\r\n");
        if head.strip_prefix(splat::PLY).is_some_and(is_line) {
            return splat::of_ply(file).map(|read| Some(splat(read)));
        }
        if head.starts_with(splat::GZIP) || head.starts_with(splat::SPZ) {
            return splat::of_spz(file).map(|read| read.map(splat));
        }
        match gltf(file, &head)? {
            // A `.glb` says so itself. Other JSON may be anything.
            Some(bytes)
                if head.starts_with(container::MAGIC)
                    || Outline::of(container::open(&bytes)?.json)?.is_some() =>
            {
                of_gltf(&bytes, max_side).map(Some)
            }
            _ => Ok(None),
        }
    };
    // The crates that this rests on give up on some of what anybody may have
    // written, and that must not stop the app.
    catch_unwind(AssertUnwindSafe(read))
        .unwrap_or_else(|_| Err(damaged("what it says makes no sense")))
}

fn of_gltf(bytes: &[u8], max_side: Option<u32>) -> Result<(ThreeD, Looks), MediaError> {
    let document = Document::open(bytes)?;
    let (nodes, places) = (nodes::drawn(&document), nodes::places(&document)?);
    let splats: BTreeSet<usize> = document.splattings.keys().map(|(mesh, _)| *mesh).collect();
    let mut meshes = nodes.iter().filter_map(Node::mesh);
    let is_splat = meshes.any(|mesh| splats.contains(&mesh.index()));
    if is_splat {
        let splat = splat::of_gltf(&document, &nodes, &places)?;
        return Ok((ThreeD::Splat(splat), Looks::default()));
    }
    document.check_pictures()?;
    let mesh = Mesh::read(&document, &nodes, &places)?;
    let looks = max_side.map(|side| Looks::read(&document, side));
    Ok((ThreeD::Mesh(mesh), looks.transpose()?.unwrap_or_default()))
}

/// `file`, and what it begins with.
fn opened(file: &Path) -> Result<(File, Vec<u8>), MediaError> {
    let mut file = File::open(file).map_err(unreadable)?;
    let mut head = Vec::new();
    let begins = file.by_ref().take(HEAD).read_to_end(&mut head);
    begins.and_then(|_| file.rewind()).map_err(unreadable)?;
    Ok((file, head))
}

/// The bytes of `file`, or `None` if its `head` is of no glTF.
fn gltf(file: File, head: &[u8]) -> Result<Option<Vec<u8>>, MediaError> {
    let is_json = (container::text(head).trim_ascii_start()).starts_with(b"{");
    if !is_json && !head.starts_with(container::MAGIC) {
        return Ok(None);
    }
    if file.metadata().map_err(unreadable)?.len() > MAX_FILE {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    let read = file.take(MAX_FILE).read_to_end(&mut bytes);
    read.map_err(unreadable)?;
    Ok(Some(bytes))
}

/// The corners with the least and the most x, y and z of `positions`. `None` if
/// there are none.
pub(crate) fn bounds(positions: impl Iterator<Item = [f32; 3]>) -> Option<[[f32; 3]; 2]> {
    let corners = positions.map(|position| [position; 2]);
    corners.reduce(|[from, to], [position, _]| {
        [
            [0, 1, 2].map(|i| from[i].min(position[i])),
            [0, 1, 2].map(|i| to[i].max(position[i])),
        ]
    })
}

fn too_large() -> MediaError {
    unsupported(format!(
        "it is larger than {} GB, which is the most that is read",
        MAX_FILE >> 30
    ))
}

fn unreadable(error: io::Error) -> MediaError {
    MediaError::Unreadable {
        reason: error.to_string(),
    }
}

fn of_version(version: impl fmt::Display) -> MediaError {
    unsupported(format!("it is glTF {version}, and only glTF 2 is read"))
}

fn damaged(reason: impl Into<String>) -> MediaError {
    MediaError::Decode {
        reason: reason.into(),
    }
}

fn unsupported(reason: impl Into<String>) -> MediaError {
    MediaError::Unsupported {
        reason: reason.into(),
    }
}
