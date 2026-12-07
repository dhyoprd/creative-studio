//! Every model call is a Job to a Provider, routed at compile time (ADR-0004).
//! Trait, Job types, registry and Router live here; every adapter lives in studio-ml.
use crate::camera::CameraPath;
use crate::ids::*;
use crate::media::MediaRef;
use crate::registry::Services;
use crate::time::Rational;
use crate::{err, Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Capability {
    TextToVideo,
    ImageToVideo,
    TextToSpeech,
    DepthEstimation,
}

/// Capability-level request: Provider-neutral, glTF camera (ADR-0010).
/// Adapters convert at the edge.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum JobRequest {
    TextToVideo { prompt: String, duration: Rational, camera: Option<CameraPath>, seed: u64 },
    DepthEstimation { input: MediaRef },
}

impl JobRequest {
    pub fn capability(&self) -> Capability {
        match self {
            JobRequest::TextToVideo { .. } => Capability::TextToVideo,
            JobRequest::DepthEstimation { .. } => Capability::DepthEstimation,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EndpointDescriptor {
    pub id: EndpointId,
    pub provider: ProviderId,
    pub model: ModelId,
    /// Model weights hash or provider model version; part of the cache key.
    pub model_hash: String,
    pub capabilities: Vec<Capability>,
    pub local: bool,
    pub est_cost_usd: f32,
    pub quality: f32,
}

#[derive(Clone, Debug)]
pub enum JobStatus {
    Running { progress: f32 },
    Succeeded(Vec<MediaRef>),
    Failed(String),
}

pub trait Provider: Send + Sync {
    fn id(&self) -> ProviderId;
    fn endpoints(&self) -> Vec<EndpointDescriptor>;
    /// `services` gives the adapter the blob store (ingest) and media reader
    /// (for uploading inputs, or running a local Model on Frames).
    fn submit(&self, ep: &EndpointDescriptor, req: &JobRequest, services: &Services) -> Result<JobId>;
    fn poll(&self, job: JobId, services: &Services) -> Result<JobStatus>;
}

#[derive(Default)]
pub struct ProviderRegistry {
    providers: BTreeMap<ProviderId, Arc<dyn Provider>>,
}

impl ProviderRegistry {
    pub fn register(&mut self, p: Arc<dyn Provider>) {
        self.providers.insert(p.id(), p);
    }
    pub fn get(&self, id: &ProviderId) -> Result<&Arc<dyn Provider>> {
        self.providers.get(id).ok_or_else(|| Error(format!("unknown provider {id}")))
    }
    pub fn endpoints(&self) -> Vec<EndpointDescriptor> {
        self.providers.values().flat_map(|p| p.endpoints()).collect()
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum Preset {
    Quality,
    Balanced,
    Economy,
    Local,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoutingPolicy {
    pub allow_cloud: bool,
    pub preset: Preset,
    pub budget_usd: f32,
}

/// Compile-time Routing: policy filters, then preset-weighted score.
pub fn route(
    cap: Capability,
    pin: Option<&EndpointId>,
    policy: &RoutingPolicy,
    endpoints: &[EndpointDescriptor],
) -> Result<EndpointDescriptor> {
    if let Some(pin) = pin {
        return endpoints
            .iter()
            .find(|e| &e.id == pin)
            .cloned()
            .ok_or_else(|| Error(format!("pinned Endpoint {pin} is retired")));
    }
    let mut cands: Vec<_> = endpoints
        .iter()
        .filter(|e| e.capabilities.contains(&cap))
        .filter(|e| e.local || policy.allow_cloud)
        .filter(|e| e.est_cost_usd <= policy.budget_usd)
        .collect();
    let score = |e: &EndpointDescriptor| match policy.preset {
        Preset::Quality => e.quality,
        Preset::Balanced => e.quality - e.est_cost_usd * 0.5,
        Preset::Economy => -e.est_cost_usd,
        Preset::Local => if e.local { 1.0 } else { 0.0 },
    };
    cands.sort_by(|a, b| score(b).partial_cmp(&score(a)).unwrap());
    match cands.first() {
        Some(e) => Ok((*e).clone()),
        None => err(format!("no Endpoint satisfies {cap:?} under policy")),
    }
}
