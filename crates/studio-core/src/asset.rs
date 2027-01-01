//! Assets: imported media kept byte-exact in the bundle (ADR-0007, ADR-0015).

use std::fmt;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::blobs::{BlobHash, BlobStore, StageError};
use crate::error::Error;
use crate::made_with::MadeWith;
use crate::media::{MediaError, MediaKind, MediaReader, MediaSpec};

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
    /// The imported file's name.
    pub name: String,
    /// The bytes, by hash. Assets holding the same bytes share one blob.
    pub blob: BlobHash,
    /// What the probe found, including the media kind.
    pub spec: MediaSpec,
    /// Whether it is the user's media: imported, or made by a Run from media
    /// that is. Only what Runs made from prompts alone isn't. Before a cloud
    /// Endpoint is first sent the user's media, they are asked. An Asset
    /// nobody recorded this of counts as theirs.
    #[serde(default = "of_the_user")]
    pub user_media: bool,
    /// The Endpoints it was made with, over however many Nodes and Takes, and
    /// what they allowed. Empty for what no Job had a part in, such as
    /// imported media.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub made_with: Vec<MadeWith>,
}

fn of_the_user() -> bool {
    true
}

impl Asset {
    /// The media kind its probe found.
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
    // The probe reads the staged copy: failing to read it is the bundle's
    // storage failing, not the source.
    let spec = reader.probe(staged.path()).map_err(|error| match error {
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
    })?;
    let blob = staged.place().map_err(Error::storage)?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| blob.to_hex());
    Ok(Ingested { name, blob, spec })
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
