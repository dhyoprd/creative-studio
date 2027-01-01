//! Decodes 3D Assets, which nothing else in the app does (ADR-0025).
//!
//! Anybody may have made what is read here, so nothing that it says of itself
//! is believed.

mod container;
mod document;
mod draco;
mod mesh;
mod meshopt;
mod pack;

use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::panic::catch_unwind;
use std::path::Path;

pub use mesh::{Mesh, Surface, Vertex};
use studio_core::MediaError;

use document::{Document, Outline};

/// The largest 3D Asset, in bytes.
const MAX_FILE: u64 = 1 << 30;
/// The most triangles, and the most vertices, that one is drawn with.
const MAX_TRIANGLES: u64 = 10_000_000;
const MAX_VERTICES: u64 = 10_000_000;
/// The furthest that anything in one is from its origin, in metres.
const REACH: f32 = 1e6;

/// A glTF Asset of one piece, `.glb` or `.gltf`.
pub struct Gltf(Vec<u8>);

impl Gltf {
    /// Reads `file`. `None` if it is no glTF.
    pub fn open(file: &Path) -> Result<Option<Gltf>, MediaError> {
        let Some(bytes) = read(file)? else {
            return Ok(None);
        };
        // A `.glb` says so itself. Other JSON may be anything.
        let is_gltf = bytes.starts_with(container::MAGIC)
            || Outline::of(container::open(&bytes)?.json)?.is_some();
        Ok(is_gltf.then_some(Gltf(bytes)))
    }

    /// The `.glb` that the glTF at `file` is together with the files that it
    /// needs. `None` if it is complete by itself, or is no glTF.
    pub fn packed(file: &Path) -> Result<Option<Vec<u8>>, MediaError> {
        pack::packed(file)
    }

    /// Everything that is drawn of it, checked to the last vertex.
    pub fn mesh(&self) -> Result<Mesh, MediaError> {
        let read = || {
            let document = Document::open(&self.0)?;
            document.check_pictures()?;
            Mesh::read(&document)
        };
        // The crates that this rests on give up on some of what anybody may
        // have written, and that must not stop the app.
        catch_unwind(read).unwrap_or_else(|_| Err(damaged("what it says makes no sense")))
    }
}

/// The bytes of `file`, or `None` if it begins like no glTF.
fn read(file: &Path) -> Result<Option<Vec<u8>>, MediaError> {
    let mut file = File::open(file).map_err(unreadable)?;
    let mut head = [0; 64];
    let mut bytes = Vec::new();
    while bytes.len() < head.len() {
        match file.read(&mut head[bytes.len()..]) {
            Ok(0) => break,
            Ok(more) => {
                let from = bytes.len();
                bytes.extend_from_slice(&head[from..from + more]);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(unreadable(error)),
        }
    }
    let is_json = (container::text(&bytes).trim_ascii_start()).starts_with(b"{");
    if !is_json && !bytes.starts_with(container::MAGIC) {
        return Ok(None);
    }
    if file.metadata().map_err(unreadable)?.len() > MAX_FILE {
        return Err(too_large());
    }
    file.take(MAX_FILE)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    Ok(Some(bytes))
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
