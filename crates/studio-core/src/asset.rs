//! Assets: imported media kept byte-exact in the bundle (ADR-0007, ADR-0015).

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::blobs::{BlobHash, BlobStore, StageError, Staged};
use crate::error::Error;
use crate::exec::MediaRef;
use crate::lights::shows_all_directions;
use crate::made_with::MadeWith;
use crate::media::{Correction, MediaError, MediaKind, MediaReader, MediaSpec, ThreeDReader};
use crate::simple_shape::SimpleShape;

/// An Asset's id within its project. Like Scene and Shot ids, never reused.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct AssetId(pub u64);

impl AssetId {
    /// No Asset: ids start at 1. An Asset param that isn't set holds it.
    pub const UNSET: AssetId = AssetId(0);
}

impl fmt::Display for AssetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A durable, content-addressed, user-visible media item in a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Asset {
    pub id: AssetId,
    /// What it is called: the imported file's name, or what it was given.
    pub name: String,
    /// The bytes, by hash. Assets holding the same bytes share one blob.
    pub blob: BlobHash,
    /// What the probe found, including the media kind.
    pub spec: MediaSpec,
    /// Whether it is the user's media: imported, or made by a Run from media
    /// that is. Only what Runs made from prompts alone and the shapes that ship
    /// with the app aren't. Before a cloud
    /// Endpoint is first sent the user's media, they are asked. An Asset
    /// nobody recorded this of counts as theirs.
    #[serde(default = "of_the_user")]
    pub user_media: bool,
    /// The Endpoints it was made with, over however many Nodes and Takes, and
    /// what they allowed. Empty for what no Job had a part in, such as
    /// imported media.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub made_with: Vec<MadeWith>,
    /// What makes 3D media upright and as large as it is. It changes nothing
    /// for any other.
    #[serde(default, skip_serializing_if = "Correction::is_none")]
    pub correction: Correction,
}

fn of_the_user() -> bool {
    true
}

impl Asset {
    /// The media kind its probe found.
    pub fn kind(&self) -> MediaKind {
        self.spec.kind()
    }

    /// Whether it is a picture of all directions, which an environment can have.
    pub fn shows_all_directions(&self) -> bool {
        shows_all_directions(&self.spec)
    }

    /// Its media, by reference.
    pub fn media(&self) -> MediaRef {
        MediaRef {
            blob: self.blob,
            spec: self.spec.clone(),
        }
    }
}

/// Media ingested into a bundle's blobs, ready to become an Asset.
#[derive(Debug, Clone)]
pub(crate) struct Ingested {
    pub(crate) name: String,
    pub(crate) blob: BlobHash,
    pub(crate) spec: MediaSpec,
}

impl From<Ingested> for MediaRef {
    fn from(ingested: Ingested) -> MediaRef {
        MediaRef {
            blob: ingested.blob,
            spec: ingested.spec,
        }
    }
}

/// What reads the media that comes from outside, which may be of any kind, and
/// what ships with the app.
#[derive(Clone)]
pub(crate) struct Readers {
    pub(crate) media: Arc<dyn MediaReader>,
    pub(crate) three_d: Arc<dyn ThreeDReader>,
    pub(crate) simple_shapes: fn(SimpleShape) -> &'static [u8],
}

/// [`ingest`] of a file that may hold 3D media too. What lies in several files
/// is packed into one, and that is kept.
pub(crate) fn ingest_any(
    blobs: &BlobStore,
    readers: &Readers,
    path: &Path,
) -> Result<Ingested, Error> {
    let staged = match path.is_dir() {
        true => None,
        false => (readers.three_d.packed(path)).map_err(|error| match error {
            MediaError::Unreadable { reason } => unreadable(path, reason),
            error => refused(path, error),
        })?,
    };
    let staged = match staged {
        Some(packed) => blobs.stage_from(&packed[..]).map_err(not_staged(path))?,
        None => stage(blobs, path)?,
    };
    let found = (readers.three_d.inspect(staged.path())).map_err(|error| refused(path, error))?;
    match found {
        Some(spec) => keep(staged, path, spec),
        None => probe(staged, &*readers.media, path),
    }
}

/// Keeps `bytes` in `blobs` as the 3D media that `reader` says they are.
pub(crate) fn ingest_three_d(
    blobs: &BlobStore,
    reader: &dyn ThreeDReader,
    bytes: &[u8],
) -> Result<Ingested, Error> {
    let path = Path::new("made.glb");
    let staged = blobs.stage_from(bytes).map_err(not_staged(path))?;
    let spec = reader.inspect(staged.path());
    let spec = spec.map_err(|error| refused(path, error))?;
    let spec = spec.ok_or_else(|| Error::Internal {
        message: "what was made in 3D is of no 3D format".to_owned(),
    })?;
    keep(staged, path, spec)
}

/// Copies the file at `path` byte-exact into `blobs` and probes the copy, so
/// the spec describes exactly the bytes kept. A file that can't be read or
/// isn't supported media fails with a typed error and leaves no blob. On
/// success the blob is durable before this returns.
pub(crate) fn ingest(
    blobs: &BlobStore,
    reader: &dyn MediaReader,
    path: &Path,
) -> Result<Ingested, Error> {
    prepare(blobs, reader, path)?.place()
}

/// What [`ingest`] does, up to the blob: nothing stays of it unless it is
/// [placed](Prepared::place).
pub(crate) fn prepare<'a>(
    blobs: &'a BlobStore,
    reader: &dyn MediaReader,
    path: &'a Path,
) -> Result<Prepared<'a>, Error> {
    let staged = stage(blobs, path)?;
    let spec = reader.probe(staged.path());
    let spec = spec.map_err(|error| refused(path, error))?;
    Ok(Prepared { staged, path, spec })
}

/// The copy of a file, and what it holds.
pub(crate) struct Prepared<'a> {
    staged: Staged<'a>,
    path: &'a Path,
    spec: MediaSpec,
}

impl Prepared<'_> {
    pub(crate) fn place(self) -> Result<Ingested, Error> {
        keep(self.staged, self.path, self.spec)
    }
}

fn stage<'a>(blobs: &'a BlobStore, path: &Path) -> Result<Staged<'a>, Error> {
    if path.is_dir() {
        return Err(unreadable(path, "it is a folder".to_owned()));
    }
    blobs.stage(path).map_err(not_staged(path))
}

/// Keeps what was `staged` from `path` as what `reader` says it is.
fn probe(staged: Staged<'_>, reader: &dyn MediaReader, path: &Path) -> Result<Ingested, Error> {
    let spec = reader.probe(staged.path());
    let spec = spec.map_err(|error| refused(path, error))?;
    keep(staged, path, spec)
}

fn keep(staged: Staged<'_>, path: &Path, spec: MediaSpec) -> Result<Ingested, Error> {
    let blob = staged.place().map_err(Error::storage)?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| blob.to_hex());
    Ok(Ingested { name, blob, spec })
}

fn unreadable(path: &Path, reason: String) -> Error {
    Error::MediaUnreadable {
        path: path.to_owned(),
        reason,
    }
}

fn not_staged(path: &Path) -> impl Fn(StageError) -> Error {
    move |error| match error {
        StageError::Source(error) => unreadable(path, error.to_string()),
        StageError::Store(error) => Error::storage(error),
    }
}

/// Why the staged copy of the file at `path` isn't kept. Failing to read that
/// is the bundle's storage failing, not the source.
fn refused(path: &Path, error: MediaError) -> Error {
    match error {
        MediaError::Unreadable { reason } => Error::Storage {
            message: format!(
                "cannot read the staged copy of {}: {reason}",
                path.display()
            ),
        },
        error @ MediaError::NoSound => Error::Internal {
            message: format!("a probe reported that {error}"),
        },
        MediaError::Unsupported { reason } | MediaError::Decode { reason } => {
            Error::MediaUnsupported {
                path: path.to_owned(),
                reason,
            }
        }
        MediaError::InvalidRequest { reason } => Error::Internal {
            message: format!("a probe made an invalid request: {reason}"),
        },
        MediaError::Encode { reason } => Error::Internal {
            message: format!("a probe reported an encoding failure: {reason}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::media::{FrameRequest, FrameStream};

    /// A reader whose probe always fails with the given error.
    struct Failing(MediaError);

    impl MediaReader for Failing {
        fn probe(&self, _: &Path) -> Result<MediaSpec, MediaError> {
            Err(self.0.clone())
        }

        fn open(&self, _: &Path, _: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
            Err(self.0.clone())
        }
    }

    fn ingest_with(error: MediaError) -> (Error, Vec<PathBuf>) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("blobs");
        std::fs::create_dir(&root).unwrap();
        let source = dir.path().join("clip.mov");
        std::fs::write(&source, b"bytes").unwrap();

        let failed = ingest(&BlobStore::new(root.clone()), &Failing(error), &source).unwrap_err();

        let left: Vec<_> = walk(&root);
        (failed, left)
    }

    fn walk(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .flat_map(|entry| {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path)
                } else {
                    vec![path]
                }
            })
            .collect()
    }

    fn reason() -> String {
        "why".to_owned()
    }

    #[test]
    fn a_probe_failure_names_its_cause_and_leaves_no_blob() {
        let unsupported = ingest_with(MediaError::Unsupported { reason: reason() });
        let undecodable = ingest_with(MediaError::Decode { reason: reason() });
        // The probe reads the bundle's staged copy, so failing to read it is
        // a storage failure, not the source's.
        let unreadable = ingest_with(MediaError::Unreadable { reason: reason() });

        assert!(
            matches!(unsupported.0, Error::MediaUnsupported { .. }),
            "{unsupported:?}"
        );
        assert!(
            matches!(undecodable.0, Error::MediaUnsupported { .. }),
            "{undecodable:?}"
        );
        assert!(
            matches!(unreadable.0, Error::Storage { .. }),
            "{unreadable:?}"
        );
        for (_, left) in [unsupported, undecodable, unreadable] {
            assert_eq!(left, Vec::<PathBuf>::new());
        }
    }
}
