//! Composition root: builds Services, registers executors and serves the
//! Command/Event API. Nothing may depend on it (ADR-0003).
//!
//! This library holds all of the composition logic. The `studio-app` binary
//! uses it, and so do this crate's integration tests as the test composition
//! root, so the two can't drift apart. No other crate may depend on it, and
//! the tier gate enforces that.

mod config;
pub mod desktop;
mod frames;
pub mod headless;
pub mod models_cli;
pub mod nodes;
mod private_file;
pub mod secrets;
mod session;
mod token;

pub use config::{AppConfig, DEFAULT_PORT, KeyStorage, Launch, Mode, ServerConfig};

use std::sync::Arc;

use studio_media::{Decoding, PlaybackClock, Player, Reader, SoundDevice, SystemClock, Writer};
use studio_ml::ProvidersConfig;
use studio_ml::local::Devices;
use studio_ml::weights::{self, Store};
use studio_render::{Renderer, TextureRegistry};

use studio_core::{
    Engine, FrameSubscriptionHost, MediaReader, MediaWriter, ProviderRegistry, Services, Workers,
};

/// The name of the file in the cache folder that has what fal's adapter
/// remembers of the user's media at fal.
const FAL_LINKS_FILE: &str = "fal-links.json";

/// Builds the engine's `Services` from engine implementations of the core
/// traits: the M1 Node types, every Provider `studio-ml` offers,
/// `studio-media`'s reader and writer, the session host that Exports
/// through them and `studio-render`'s compositor, the store of the user's
/// Provider Keys, which only `studio-ml` can read, and that of the weights
/// of local Models, which run on the devices it finds here. Previews go to a
/// texture registry of its own; a window that shows them needs the registry,
/// so it builds the `Services` with [`build_services_with`].
pub fn build_services(config: &AppConfig) -> std::io::Result<Services> {
    build_services_with(config, Arc::new(TextureRegistry::new()))
}

/// [`build_services`] with previews going to `previews`, `studio-render`'s
/// texture registry, which a viewport in this process draws from (ADR-0011).
pub fn build_services_with(
    config: &AppConfig,
    previews: Arc<TextureRegistry>,
) -> std::io::Result<Services> {
    build_services_to_play(config, previews, Arc::new(SystemClock::new()), None)
}

/// [`build_services_with`] with playback heard on `device`, if there is one,
/// and driven by `clock` while nothing is heard. Tests move a manual clock and
/// a manual device to step a Take's playback deterministically.
pub fn build_services_to_play(
    config: &AppConfig,
    previews: Arc<TextureRegistry>,
    clock: Arc<dyn PlaybackClock>,
    device: Option<Arc<dyn SoundDevice>>,
) -> std::io::Result<Services> {
    std::fs::create_dir_all(&config.cache_dir)?;
    // M1 decodes in software only (ADR-0013).
    let media_reader: Arc<dyn MediaReader> = Arc::new(Reader::with_cache(
        Decoding::Software,
        config.cache_dir.clone(),
    ));
    let media_writer: Arc<dyn MediaWriter> = Arc::new(Writer::new());
    let session_host = Arc::new(session::Session::new(
        media_reader.clone(),
        media_writer.clone(),
        Arc::new(Renderer::new()),
        Player::new(media_reader.clone(), previews.clone(), clock, device),
    ));
    let frame_streams: Arc<dyn FrameSubscriptionHost> =
        Arc::new(frames::FrameHost::new(previews.clone()));
    let keyed = studio_ml::keyed_providers(&config.providers);
    let secrets = secrets::open(&config.keys, &keyed);
    let key_checker = studio_ml::key_checker(&config.providers, secrets.keys.clone());
    let weights = Arc::new(Store::new(
        config.models.clone(),
        weights::catalog_for(&config.providers),
        &config.providers,
    ));
    let devices = match config.cpu_only {
        true => Devices::cpu_only(),
        false => Devices::detect(),
    };
    let machine = devices.machine();
    let providers = studio_ml::providers(
        &ProvidersConfig {
            fal_links_file: Some(config.cache_dir.join(FAL_LINKS_FILE)),
            ..config.providers.clone()
        },
        secrets.keys,
        weights.clone(),
        devices,
    );
    Ok(Services {
        cache_dir: config.cache_dir.clone(),
        consents_file: config.consents_file.clone(),
        job_limits_file: config.job_limits_file.clone(),
        node_types: Arc::new(nodes::node_types()),
        providers: Arc::new(ProviderRegistry::new(providers).with_keyed(keyed)),
        media_reader,
        three_d_reader: Arc::new(studio_3d::Reader),
        simple_shapes: studio_3d::simple_shape,
        media_writer,
        session_host,
        previews,
        frame_streams,
        secrets: secrets.store,
        key_checker,
        weights,
        workers: Workers::default(),
        machine,
    })
}

/// The whole composition: `Services`, then the engine that serves the
/// Command/Event API over them.
pub fn compose(config: &AppConfig) -> std::io::Result<Engine> {
    Ok(Engine::new(build_services(config)?))
}

/// [`compose`] with previews going to `previews`, and playback heard on
/// `device`, if there is one.
pub fn compose_with(
    config: &AppConfig,
    previews: Arc<TextureRegistry>,
    device: Option<Arc<dyn SoundDevice>>,
) -> std::io::Result<Engine> {
    let clock = Arc::new(SystemClock::new());
    let services = build_services_to_play(config, previews, clock, device)?;
    Ok(Engine::new(services))
}
