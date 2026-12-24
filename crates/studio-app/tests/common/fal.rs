//! fal's adapter against a server on this machine that stands in for fal.

use std::sync::Arc;

use studio_core::{Format, JobRequest, KeyReader, Provider, ProviderId, ProviderKey, SecretError};
use studio_ml::ProvidersConfig;
use studio_ml::local::Devices;
use studio_ml::loopback::Recording;
use studio_ml::weights::{Store, StoreConfig};

use super::secrecy::KEY;

/// Its text-to-image Endpoint.
pub const ENDPOINT: &str = "fal-ai/z-image/turbo";
/// The prompt of `fal/still_made`.
pub const PROMPT: &str = "A lighthouse at dusk";
/// The size of every recorded still, along both sides.
pub const SIDE: u32 = 256;

/// The recordings of these names, to replay on one server. Each numbers the
/// ids it scrubbed from 1, so here they get numbers of their own: otherwise
/// one's request would be answered from another.
pub fn recordings<const N: usize>(names: [&str; N]) -> Vec<Recording> {
    let apart = |(at, name): (usize, &str)| {
        let json = serde_json::to_string(&Recording::load(name)).unwrap();
        let json = json
            .replace("-4000-8000-0000", &format!("-4000-8000-{at:04}"))
            .replace("scrubbed", &format!("scrubbed{at}"));
        serde_json::from_str(&json).unwrap()
    };
    names.into_iter().enumerate().map(apart).collect()
}

/// A user whose only Provider Key is this one of fal's, if there is one.
struct OneKey(Option<&'static str>);

impl KeyReader for OneKey {
    fn read(&self, provider: &ProviderId) -> Result<Option<ProviderKey>, SecretError> {
        let key = self.0.filter(|_| provider.0 == studio_ml::FAL);
        Ok(key.map(|key| ProviderKey::parse(key).unwrap()))
    }
}

/// A new instance of the adapter, which takes `port` for every host.
pub fn fal(port: u16) -> Arc<dyn Provider> {
    fal_with(port, Some(KEY))
}

/// [`fal`], for a user who has set `key`.
pub fn fal_with(port: u16, key: Option<&'static str>) -> Arc<dyn Provider> {
    let config = ProvidersConfig {
        loopback_port: Some(port),
        ..ProvidersConfig::default()
    };
    // fal's Models need no weights here, so nothing makes the folder.
    let nowhere = StoreConfig {
        dir: "no-models".into(),
        licences_file: "no-licences.json".into(),
        jobs_download: false,
    };
    let weights = Store::new(nowhere, Vec::new(), &config);
    let devices = Devices::cpu_only();
    studio_ml::providers(&config, Arc::new(OneKey(key)), Arc::new(weights), devices)
        .into_iter()
        .find(|provider| provider.id().0 == studio_ml::FAL)
        .expect("fal's adapter")
}

/// A request for a still, as the recordings have them.
pub fn still(prompt: &str, seed: u64) -> JobRequest {
    JobRequest::TextToImage {
        prompt: prompt.to_owned(),
        frame_size: Format::new(SIDE, SIDE).unwrap(),
        resolution: None,
        seed,
    }
}
