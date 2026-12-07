//! The deterministic test Provider: a real local Provider whose one
//! Endpoint renders procedural frames, so the whole path runs with no keys,
//! network or GPU. Compiled only with the `test-provider` feature.

use studio_core::{Capability, EndpointDescriptor, EndpointId, ModelId, Provider, ProviderId};

/// The test Provider's id.
pub const PROVIDER: &str = "test";
/// Its one Endpoint, for `Capability::TextToVideo`.
pub const ENDPOINT: &str = "test/text-to-video";
/// The procedural Model behind it.
pub const MODEL: &str = "test-procedural";
/// The Model's fixed hash. Bump it whenever the frames for the same request change.
pub const MODEL_HASH: &str = "test-procedural-1";
/// A nominal, non-zero cost per Job, so cost estimates are visible.
pub const EST_COST_USD: f32 = 0.01;
/// A fixed quality.
pub const QUALITY: f32 = 0.5;

/// The test Provider. Generation joins it with the Job layer.
#[derive(Debug, Clone, Copy, Default)]
pub struct TestProvider;

impl Provider for TestProvider {
    fn id(&self) -> ProviderId {
        ProviderId(PROVIDER.to_owned())
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        vec![EndpointDescriptor {
            id: EndpointId(ENDPOINT.to_owned()),
            provider: self.id(),
            model: ModelId(MODEL.to_owned()),
            model_hash: MODEL_HASH.to_owned(),
            capabilities: vec![Capability::TextToVideo],
            local: true,
            est_cost_usd: EST_COST_USD,
            quality: QUALITY,
        }]
    }
}
