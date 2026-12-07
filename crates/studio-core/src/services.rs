//! What the composition root injects into the engine (ADR-0018).

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::media::{FrameRequest, FrameStream, MediaError, MediaReader, MediaSpec};
use crate::node_types::NodeRegistry;
use crate::providers::ProviderRegistry;

/// The engine's injected dependencies, built only by `studio-app`, whose
/// binary and test composition root share one builder. Later M1 tickets add
/// the other core-trait implementations (`MediaWriter` and the rest) here.
#[derive(Clone)]
pub struct Services {
    /// The per-user Node output cache, shared across projects and safe to
    /// delete at any time (ADR-0007).
    pub cache_dir: PathBuf,
    /// Every registered Node type. Compile reads this immutable snapshot.
    pub node_types: Arc<NodeRegistry>,
    /// Every Provider and its Endpoints, for Routing and Jobs (ADR-0004).
    pub providers: Arc<ProviderRegistry>,
    /// Probes and decodes media: `studio-media`'s reader (ADR-0015).
    pub media_reader: Arc<dyn MediaReader>,
}

impl Services {
    /// Services with no Node types, no Providers and a reader that supports
    /// no media, for tests of the engine's own rules.
    pub fn bare(cache_dir: PathBuf) -> Services {
        Services {
            cache_dir,
            node_types: Arc::default(),
            providers: Arc::default(),
            media_reader: Arc::new(NoMedia),
        }
    }
}

impl fmt::Debug for Services {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Services")
            .field("cache_dir", &self.cache_dir)
            .field("node_types", &self.node_types)
            .field("providers", &self.providers)
            .finish_non_exhaustive()
    }
}

/// The reader of [`Services::bare`]: every file is unsupported.
struct NoMedia;

impl MediaReader for NoMedia {
    fn probe(&self, _: &Path) -> Result<MediaSpec, MediaError> {
        Err(MediaError::Unsupported {
            reason: "this engine was built without a media reader".to_owned(),
        })
    }

    fn open(&self, file: &Path, _: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
        Err(self.probe(file).unwrap_err())
    }
}
