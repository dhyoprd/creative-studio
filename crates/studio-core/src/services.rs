//! What the composition root injects into the engine (ADR-0018).

use std::path::PathBuf;

/// The engine's injected dependencies, built only by `studio-app`, whose
/// binary and test composition root share one builder. Later M1 tickets add
/// the core-trait implementations (`MediaReader`, `MediaWriter`, the
/// Provider registry and the rest) here.
#[derive(Debug, Clone)]
pub struct Services {
    /// The per-user Node output cache, shared across projects and safe to
    /// delete at any time (ADR-0007).
    pub cache_dir: PathBuf,
}
