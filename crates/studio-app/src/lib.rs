//! Composition root: builds Services, registers executors and serves the
//! Command/Event API. Nothing may depend on it (ADR-0003).
//!
//! This library holds all of the composition logic. The `studio-app` binary
//! uses it, and so do this crate's integration tests as the test composition
//! root, so the two can't drift apart. No other crate may depend on it, and
//! the tier gate enforces that.

mod config;
pub mod headless;
mod token;

pub use config::{AppConfig, DEFAULT_PORT, Launch, ServerConfig};

use studio_core::{Engine, Services};

/// Builds the engine's `Services` from engine implementations of the core traits.
pub fn build_services(config: &AppConfig) -> std::io::Result<Services> {
    std::fs::create_dir_all(&config.cache_dir)?;
    Ok(Services {
        cache_dir: config.cache_dir.clone(),
    })
}

/// The whole composition: `Services`, then the engine that serves the
/// Command/Event API over them.
pub fn compose(config: &AppConfig) -> std::io::Result<Engine> {
    Ok(Engine::new(build_services(config)?))
}
