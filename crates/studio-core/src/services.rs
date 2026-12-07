//! What the composition root injects into the engine (ADR-0018).

use std::path::PathBuf;
use std::sync::Arc;

use crate::node_types::NodeRegistry;
use crate::providers::ProviderRegistry;

/// The engine's injected dependencies, built only by `studio-app`, whose
/// binary and test composition root share one builder. Later M1 tickets add
/// the core-trait implementations (`MediaReader`, `MediaWriter` and the
/// rest) here.
#[derive(Debug, Clone)]
pub struct Services {
    /// The per-user Node output cache, shared across projects and safe to
    /// delete at any time (ADR-0007).
    pub cache_dir: PathBuf,
    /// Every registered Node type. Compile reads this immutable snapshot.
    pub node_types: Arc<NodeRegistry>,
    /// Every Provider and its Endpoints, for Routing and Jobs (ADR-0004).
    pub providers: Arc<ProviderRegistry>,
}

impl Services {
    /// Services with no Node types and no Providers, for tests of the
    /// engine's own rules.
    pub fn bare(cache_dir: PathBuf) -> Services {
        Services {
            cache_dir,
            node_types: Arc::default(),
            providers: Arc::default(),
        }
    }
}
