//! Composition root: builds Services, registers executors and serves the
//! Command/Event API. Nothing may depend on it (ADR-0003).
//!
//! This library holds all of the composition logic. The `studio-app` binary
//! uses it, and so do this crate's integration tests as the test composition
//! root, so the two can't drift apart. No other crate may depend on it, and
//! the tier gate enforces that.

mod config;
pub mod desktop;
pub mod headless;
pub mod nodes;
mod session;
mod token;

pub use config::{AppConfig, DEFAULT_PORT, Launch, Mode, ServerConfig};

use std::sync::Arc;

use studio_media::{Decoding, Reader, Writer};
use studio_render::{HeadlessPreviews, Renderer};

use studio_core::{Engine, MediaReader, MediaWriter, ProviderRegistry, Services, Workers};

/// Builds the engine's `Services` from engine implementations of the core
/// traits: the M1 Node types, every Provider `studio-ml` offers,
/// `studio-media`'s reader and writer, and the session host that Exports
/// through them and `studio-render`'s compositor.
pub fn build_services(config: &AppConfig) -> std::io::Result<Services> {
    std::fs::create_dir_all(&config.cache_dir)?;
    // M1 decodes in software only (ADR-0013).
    let media_reader: Arc<dyn MediaReader> = Arc::new(Reader::new(Decoding::Software));
    let media_writer: Arc<dyn MediaWriter> = Arc::new(Writer::new());
    let session_host = Arc::new(session::Session::new(
        media_reader.clone(),
        media_writer.clone(),
        Arc::new(Renderer::new()),
    ));
    Ok(Services {
        cache_dir: config.cache_dir.clone(),
        node_types: Arc::new(nodes::node_types()),
        providers: Arc::new(ProviderRegistry::new(studio_ml::providers(
            &config.providers,
        ))),
        media_reader,
        media_writer,
        session_host,
        previews: Arc::new(HeadlessPreviews::new()),
        workers: Workers::default(),
    })
}

/// The whole composition: `Services`, then the engine that serves the
/// Command/Event API over them.
pub fn compose(config: &AppConfig) -> std::io::Result<Engine> {
    Ok(Engine::new(build_services(config)?))
}
