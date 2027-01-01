//! Packs a `.gltf` and the files that it needs into one `.glb`.
//!
//! Only where the bytes are changes in its description: everything else is
//! copied as it is written there, letter for letter.

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use percent_encoding::percent_decode_str;
use serde_json::value::{RawValue, to_raw_value};
use studio_core::MediaError;

use super::document::{Outline, shortened};
use super::{MAX_FILE, container, damaged, read, unsupported};

/// A part of a description, of which nothing is read but the names in it.
type Fields = BTreeMap<String, Box<RawValue>>;

/// The `.glb` that the glTF at `file` is together with the files it needs, all
/// of them below its own folder. `None` if it needs none, or is no glTF.
pub(crate) fn packed(file: &Path) -> Result<Option<Vec<u8>>, MediaError> {
    let Some(bytes) = read(file)? else {
        return Ok(None);
    };
    let container = container::open(&bytes)?;
    if Outline::of(container.json).is_none() {
        return Ok(None);
    }
    let whole = |error: serde_json::Error| damaged(format!("its description: {error}"));
    let mut fields: Fields = serde_json::from_slice(container.json).map_err(whole)?;
    let list = |fields: &Fields, name: &str| -> Result<Vec<Fields>, MediaError> {
        let list = fields
            .get(name)
            .map(|list| serde_json::from_str(list.get()));
        Ok(list.transpose().map_err(whole)?.unwrap_or_default())
    };
    let (buffers, mut images) = (list(&fields, "buffers")?, list(&fields, "images")?);
    let is_elsewhere = |part: &Fields| uri(part).is_some_and(|uri| !uri.starts_with("data:"));
    if !buffers.iter().chain(&images).any(is_elsewhere) {
        return Ok(None);
    }
    let mut views = list(&fields, "bufferViews")?;
    let folder = file.parent().unwrap_or(Path::new(""));
    let mut packing = Packing {
        folder: folder
            .canonicalize()
            .map_err(|error| unreadable(file, &error))?,
        bin: Vec::new(),
    };

    // What is brought in becomes the first buffer, after what that had.
    let mut first = Fields::new();
    let mut kept = Vec::new();
    let mut moved = Vec::new();
    for (index, mut buffer) in buffers.into_iter().enumerate() {
        let length = number(&buffer, "byteLength").unwrap_or(0);
        let uri = uri(&buffer);
        let own = match (&uri, container.bin) {
            (None, Some(bin)) if index == 0 => Some(bin.to_vec()),
            (Some(uri), _) if !uri.starts_with("data:") => Some(packing.load(uri)?),
            _ => None,
        };
        let Some(mut own) = own else {
            moved.push((kept.len() + 1, 0));
            kept.push(buffer);
            continue;
        };
        if (own.len() as u64) < length {
            let what = uri.unwrap_or_else(|| "its first buffer".to_owned());
            return Err(damaged(format!("{} is cut short", shortened(&what))));
        }
        own.truncate(length as usize);
        moved.push((0, packing.add(&own)?));
        if first.is_empty() {
            buffer.remove("uri");
            first = buffer;
        }
    }
    for view in &mut views {
        rebase(view, &moved)?;
        let Some(extensions) = view.get("extensions") else {
            continue;
        };
        let mut extensions: Fields = serde_json::from_str(extensions.get()).map_err(whole)?;
        for (name, extension) in &mut extensions {
            // Meshopt's has the packed bytes elsewhere than the view.
            if name.ends_with("_meshopt_compression") {
                let mut fields: Fields = serde_json::from_str(extension.get()).map_err(whole)?;
                rebase(&mut fields, &moved)?;
                *extension = raw(&fields);
            }
        }
        view.insert("extensions".to_owned(), raw(&extensions));
    }
    for image in &mut images {
        let Some(uri) = uri(image).filter(|uri| !uri.starts_with("data:")) else {
            continue;
        };
        let bytes = packing.load(&uri)?;
        let kind = picture_type(&bytes)
            .ok_or_else(|| unsupported(format!("{} is neither PNG nor JPEG", shortened(&uri))))?;
        let offset = packing.add(&bytes)?;
        let view = [("byteOffset", offset), ("byteLength", bytes.len() as u64)];
        let view = view.map(|(name, value)| (name.to_owned(), raw(&value)));
        let mut view = Fields::from(view);
        view.insert("buffer".to_owned(), raw(&0));
        image.remove("uri");
        image.insert("bufferView".to_owned(), raw(&views.len()));
        image.insert("mimeType".to_owned(), raw(&kind));
        views.push(view);
    }
    first.insert("byteLength".to_owned(), raw(&packing.bin.len()));
    let buffers: Vec<Fields> = std::iter::once(first).chain(kept).collect();
    fields.insert("buffers".to_owned(), raw(&buffers));
    for (name, list) in [("bufferViews", views), ("images", images)] {
        if !list.is_empty() {
            fields.insert(name.to_owned(), raw(&list));
        }
    }
    let json = raw(&fields).get().as_bytes().to_vec();
    container::close(json, packing.bin).map(Some)
}

/// What kind of picture `bytes` are, of the two that a glTF may have.
pub(super) fn picture_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        _ => None,
    }
}

struct Packing {
    /// With no link left in it.
    folder: PathBuf,
    bin: Vec<u8>,
}

impl Packing {
    /// The bytes of the file that `uri` names, which has to be below the folder.
    fn load(&self, uri: &str) -> Result<Vec<u8>, MediaError> {
        let name = shortened(uri);
        let outside = || {
            unsupported(format!(
                "it needs {name}, and only files below its own folder are read"
            ))
        };
        let decoded = percent_decode_str(uri)
            .decode_utf8()
            .map_err(|_| outside())?;
        // An address, a drive, or a stream of a file on Windows.
        if decoded.contains([':', '\0']) {
            return Err(outside());
        }
        // Some programs on Windows write them like this.
        let path = PathBuf::from(decoded.replace('\\', "/"));
        let mut depth = 0_usize;
        for part in path.components() {
            depth = match part {
                Component::Normal(_) => depth + 1,
                Component::CurDir => depth,
                Component::ParentDir => depth.checked_sub(1).ok_or_else(outside)?,
                Component::RootDir | Component::Prefix(_) => return Err(outside()),
            };
        }
        let path = match self.folder.join(path).canonicalize() {
            // A link may lead out too.
            Ok(path) if path.starts_with(&self.folder) => path,
            Ok(_) => return Err(outside()),
            Err(error) => {
                return Err(match error.kind() {
                    io::ErrorKind::NotFound => {
                        unsupported(format!("it needs {name}, which is missing"))
                    }
                    _ => unreadable(Path::new(&name), &error),
                });
            }
        };
        let cannot = |error: io::Error| unreadable(Path::new(&name), &error);
        let file = std::fs::File::open(path).map_err(cannot)?;
        let about = file.metadata().map_err(cannot)?;
        if !about.is_file() {
            return Err(outside());
        }
        self.room_for(about.len())?;
        let mut bytes = Vec::new();
        file.take(MAX_FILE)
            .read_to_end(&mut bytes)
            .map_err(cannot)?;
        Ok(bytes)
    }

    fn room_for(&self, more: u64) -> Result<(), MediaError> {
        match self.bin.len() as u64 + more <= MAX_FILE {
            true => Ok(()),
            false => Err(super::too_large()),
        }
    }

    /// Adds `bytes` behind the others, and says where that is.
    fn add(&mut self, bytes: &[u8]) -> Result<u64, MediaError> {
        self.room_for(bytes.len() as u64)?;
        // So that whatever lay at a multiple of 4 bytes still does.
        self.bin.resize(self.bin.len().next_multiple_of(4), 0);
        let offset = self.bin.len() as u64;
        self.bin.extend_from_slice(bytes);
        Ok(offset)
    }
}

/// Has `view` point at where its buffer was `moved` to.
fn rebase(view: &mut Fields, moved: &[(usize, u64)]) -> Result<(), MediaError> {
    let buffer = number(view, "buffer").and_then(|buffer| moved.get(buffer as usize));
    let (buffer, by) = buffer.ok_or_else(|| damaged("a buffer view points at no buffer"))?;
    let offset = number(view, "byteOffset").unwrap_or(0);
    let offset = offset.checked_add(*by);
    let offset = offset.ok_or_else(|| damaged("a buffer view points at no bytes"))?;
    view.insert("buffer".to_owned(), raw(buffer));
    view.insert("byteOffset".to_owned(), raw(&offset));
    Ok(())
}

fn uri(part: &Fields) -> Option<String> {
    serde_json::from_str(part.get("uri")?.get()).ok()
}

fn number(part: &Fields, name: &str) -> Option<u64> {
    serde_json::from_str(part.get(name)?.get()).ok()
}

fn raw(value: &impl serde::Serialize) -> Box<RawValue> {
    to_raw_value(value).expect("text and whole numbers are JSON")
}

fn unreadable(file: &Path, error: &io::Error) -> MediaError {
    MediaError::Unreadable {
        reason: format!("cannot read {}: {error}", file.display()),
    }
}
