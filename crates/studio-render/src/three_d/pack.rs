//! Packs a `.gltf` and the files that it needs into one `.glb`.
//!
//! Only where the bytes are changes in its description: everything else is
//! copied as it is written there, letter for letter. So is what an extension
//! says of files of its own, which nothing here knows of.

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use percent_encoding::percent_decode_str;
use serde_json::value::{RawValue, to_raw_value};
use studio_core::MediaError;

use super::document::{Outline, shortened, unparsed};
use super::{MAX_FILE, container, damaged, gltf, opened, unsupported};

/// A part of a description, of which nothing is read but the names in it.
type Fields = BTreeMap<String, Box<RawValue>>;

/// The `.glb` that the glTF at `file` is together with the files it needs, all
/// of them below its own folder. `None` if it needs none, or is no glTF.
pub(crate) fn packed(file: &Path) -> Result<Option<Vec<u8>>, MediaError> {
    let (opened, head) = opened(file)?;
    let Some(bytes) = gltf(opened, &head)? else {
        return Ok(None);
    };
    let container = container::open(&bytes)?;
    let Some(outline) = Outline::of(container.json)? else {
        return Ok(None);
    };
    let mut fields: Fields = serde_json::from_slice(container.json).map_err(unparsed)?;
    let (buffers, mut images) = (list(&fields, "buffers")?, list(&fields, "images")?);
    if !buffers
        .iter()
        .chain(&images)
        .any(|part| elsewhere(part).is_some())
    {
        return Ok(None);
    }
    outline.check()?;
    let mut views = list(&fields, "bufferViews")?;
    let mut packing = Packing::beside(file)?;
    let (mut buffers, moved) = packing.bring_buffers(buffers, container.bin)?;
    for view in &mut views {
        rebase_view(view, &moved)?;
    }
    packing.bring_images(&mut images, &mut views)?;
    buffers[0].insert("byteLength".to_owned(), raw(&packing.bin.len()));
    for (name, list) in [
        ("buffers", buffers),
        ("bufferViews", views),
        ("images", images),
    ] {
        if !list.is_empty() {
            fields.insert(name.to_owned(), raw(&list));
        }
    }
    let json = raw(&fields).get().as_bytes().to_vec();
    container::write(json, packing.bin).map(Some)
}

/// What kind of picture `bytes` are, of the two that are read.
pub(super) fn picture_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        _ => None,
    }
}

/// What kind of picture `bytes` are, of those that an extension adds.
fn other_picture_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        [0xAB, b'K', b'T', b'X', b' ', b'2', b'0', 0xBB, ..] => Some("image/ktx2"),
        _ => None,
    }
}

/// Where a buffer went: which one it is now, and how far into it.
type Moved = (usize, u64);

struct Packing {
    /// Where the files are, with no link left in it.
    folder: PathBuf,
    /// The bytes of the `.glb`, which are its first buffer.
    bin: Vec<u8>,
}

impl Packing {
    fn beside(file: &Path) -> Result<Packing, MediaError> {
        let folder = match file.parent() {
            Some(folder) if folder != Path::new("") => folder,
            _ => Path::new("."),
        };
        let folder = folder.canonicalize();
        Ok(Packing {
            folder: folder.map_err(|error| unreadable(file, &error))?,
            bin: Vec::new(),
        })
    }

    /// Brings every one of `buffers` in that isn't embedded, `own` being what
    /// the first may have without a name. The buffers that there are then, and
    /// where each went.
    fn bring_buffers(
        &mut self,
        buffers: Vec<Fields>,
        own: Option<&[u8]>,
    ) -> Result<(Vec<Fields>, Vec<Moved>), MediaError> {
        let mut brought = Vec::new();
        let mut kept = Vec::new();
        let mut moved = Vec::new();
        for (index, mut buffer) in buffers.into_iter().enumerate() {
            let length = number(&buffer, "byteLength").unwrap_or(0);
            let bytes = match (elsewhere(&buffer), own) {
                (Some(uri), _) => Some(self.load(&uri)?),
                (None, Some(own)) if index == 0 && !buffer.contains_key("uri") => {
                    Some(own.to_vec())
                }
                _ => None,
            };
            let Some(mut bytes) = bytes else {
                kept.push(buffer);
                moved.push((kept.len(), 0));
                continue;
            };
            if (bytes.len() as u64) < length {
                let what = uri(&buffer).unwrap_or_else(|| "its first buffer".to_owned());
                return Err(damaged(format!("{} is cut short", shortened(&what))));
            }
            bytes.truncate(length as usize);
            moved.push((0, self.add(&bytes)?));
            buffer.remove("uri");
            buffer.remove("byteLength");
            brought.push(buffer);
        }
        let first = match brought.iter().skip(1).all(Fields::is_empty) {
            true => brought.into_iter().next().unwrap_or_default(),
            // What was said of each has no place of its own in one buffer.
            false => {
                let each = Fields::from([("buffers".to_owned(), raw(&brought))]);
                Fields::from([("extras".to_owned(), raw(&each))])
            }
        };
        kept.insert(0, first);
        Ok((kept, moved))
    }

    /// Brings every one of `images` in that is a file, each as another of
    /// `views`.
    fn bring_images(
        &mut self,
        images: &mut [Fields],
        views: &mut Vec<Fields>,
    ) -> Result<(), MediaError> {
        for image in images {
            let Some(uri) = elsewhere(image) else {
                continue;
            };
            let bytes = self.load(&uri)?;
            match picture_type(&bytes).or_else(|| other_picture_type(&bytes)) {
                Some(kind) => {
                    image.insert("mimeType".to_owned(), raw(&kind));
                }
                None if image.contains_key("mimeType") => {}
                None => {
                    let name = shortened(&uri);
                    return Err(unsupported(format!("{name} is neither PNG nor JPEG")));
                }
            }
            let (offset, length) = (self.add(&bytes)?, bytes.len() as u64);
            let view = [
                ("buffer", 0),
                ("byteOffset", offset),
                ("byteLength", length),
            ];
            image.remove("uri");
            image.insert("bufferView".to_owned(), raw(&views.len()));
            views.push(
                view.map(|(name, value)| (name.to_owned(), raw(&value)))
                    .into(),
            );
        }
        Ok(())
    }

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

/// Has `view`, and what meshopt packed of it, point at where its buffer was
/// `moved` to.
fn rebase_view(view: &mut Fields, moved: &[Moved]) -> Result<(), MediaError> {
    rebase(view, moved)?;
    let Some(extensions) = view.get("extensions") else {
        return Ok(());
    };
    let mut extensions: Fields = serde_json::from_str(extensions.get()).map_err(unparsed)?;
    for (name, extension) in &mut extensions {
        if name.ends_with("_meshopt_compression") {
            let mut fields: Fields = serde_json::from_str(extension.get()).map_err(unparsed)?;
            rebase(&mut fields, moved)?;
            *extension = raw(&fields);
        }
    }
    view.insert("extensions".to_owned(), raw(&extensions));
    Ok(())
}

fn rebase(view: &mut Fields, moved: &[Moved]) -> Result<(), MediaError> {
    let buffer = number(view, "buffer").and_then(|buffer| moved.get(buffer as usize));
    let (buffer, by) = buffer.ok_or_else(|| damaged("a buffer view points at no buffer"))?;
    let offset = number(view, "byteOffset").unwrap_or(0);
    let offset = offset.checked_add(*by);
    let offset = offset.ok_or_else(|| damaged("a buffer view points at no bytes"))?;
    view.insert("buffer".to_owned(), raw(buffer));
    view.insert("byteOffset".to_owned(), raw(&offset));
    Ok(())
}

/// The parts that `fields` list under `name`.
fn list(fields: &Fields, name: &str) -> Result<Vec<Fields>, MediaError> {
    let list = fields
        .get(name)
        .map(|list| serde_json::from_str(list.get()));
    Ok(list.transpose().map_err(unparsed)?.unwrap_or_default())
}

/// The file that `part` is in, unless its bytes are embedded.
fn elsewhere(part: &Fields) -> Option<String> {
    uri(part).filter(|uri| !uri.starts_with("data:"))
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
