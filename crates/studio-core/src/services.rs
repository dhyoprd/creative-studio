//! What the composition root injects into the engine (ADR-0018).

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use crate::media::MediaReader;

/// The engine's injected dependencies, built only by `studio-app`, whose
/// binary and test composition root share one builder. Later M1 tickets add
/// the other core-trait implementations (`MediaWriter`, the Provider
/// registry and the rest) here.
#[derive(Clone)]
pub struct Services {
    /// The per-user Node output cache, shared across projects and safe to
    /// delete at any time (ADR-0007).
    pub cache_dir: PathBuf,
    /// Probes and decodes media: `studio-media`'s reader (ADR-0015).
    pub media_reader: Arc<dyn MediaReader>,
}

impl fmt::Debug for Services {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Services")
            .field("cache_dir", &self.cache_dir)
            .finish_non_exhaustive()
    }
}
