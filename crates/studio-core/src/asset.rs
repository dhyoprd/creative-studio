//! Assets: imported media kept byte-exact in the bundle (ADR-0007, ADR-0015).

use std::fmt;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::blobs::{BlobHash, BlobStore, StageError};
use crate::error::Error;
use crate::media::{MediaError, MediaKind, MediaReader, MediaSpec};

/// An Asset's id within its project. Like Scene and Shot ids, never reused.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct AssetId(pub u64);

impl fmt::Display for AssetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A durable, content-addressed, user-visible media item in a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Asset {
    pub id: AssetId,
    /// The imported file's name.
    pub name: String,
    /// The bytes, by hash. Assets holding the same bytes share one blob.
    pub blob: BlobHash,
    /// What the probe found, including the media kind.
    pub spec: MediaSpec,
}

impl Asset {
    pub fn kind(&self) -> MediaKind {
        self.spec.kind()
    }
}

/// Media ingested into a bundle's blobs, ready to become an Asset.
#[derive(Debug, Clone)]
pub(crate) struct Ingested {
    pub(crate) name: String,
    pub(crate) blob: BlobHash,
    pub(crate) spec: MediaSpec,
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
    let unreadable = |reason: String| Error::MediaUnreadable {
        path: path.to_owned(),
        reason,
    };
    if path.is_dir() {
        return Err(unreadable("it is a folder".to_owned()));
    }
    let staged = blobs.stage(path).map_err(|error| match error {
        StageError::Source(error) => unreadable(error.to_string()),
        StageError::Store(error) => Error::storage(error),
    })?;
    let spec = reader.probe(staged.path()).map_err(|error| match error {
        MediaError::Unreadable { reason } => unreadable(reason),
        MediaError::Unsupported { reason }
        | MediaError::Decode { reason }
        | MediaError::InvalidRequest { reason } => Error::MediaUnsupported {
            path: path.to_owned(),
            reason,
        },
    })?;
    let blob = staged.place().map_err(Error::storage)?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| blob.to_hex());
    Ok(Ingested { name, blob, spec })
}
