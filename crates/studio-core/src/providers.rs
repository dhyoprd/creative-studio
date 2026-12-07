//! Providers and their Endpoints (ADR-0004): what can fulfil a Capability,
//! and the registry the composition root fills with every Provider adapter.

use std::fmt;
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A kind of generation or analysis a Node asks for, independent of which
/// Model fulfils it. Adding one is an additive change to core (ADR-0019).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    TextToVideo,
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Capability::TextToVideo => "text_to_video",
        })
    }
}

/// An Endpoint's id: one Model on one Provider, such as `test/text-to-video`.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct EndpointId(pub String);

/// A Provider's id, such as `test` or `fal`.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct ProviderId(pub String);

/// A Model's id, such as `wan-2.2`.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct ModelId(pub String);

impl fmt::Display for EndpointId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// One Model as served by one Provider: the thing a Job is routed to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EndpointDescriptor {
    pub id: EndpointId,
    pub provider: ProviderId,
    pub model: ModelId,
    /// The weights hash or the Provider's model version. It is part of the
    /// cache key (ADR-0006).
    pub model_hash: String,
    pub capabilities: Vec<Capability>,
    /// Whether the Endpoint runs on this machine.
    pub local: bool,
    /// The estimated cost of one Job, in US dollars.
    pub est_cost_usd: f32,
    /// The Model's quality from the curated table, not a Provider's own score.
    pub quality: f32,
}

impl EndpointDescriptor {
    /// Whether this Endpoint fulfils `capability`.
    pub fn offers(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability)
    }
}

/// Anything that executes Jobs: a cloud API, a Remote Worker or the local
/// machine. Every adapter lives in `studio-ml` (ADR-0004); Job submission
/// joins this trait with the Job layer.
pub trait Provider: Send + Sync {
    /// This Provider's id, which its Endpoints name as their Provider.
    fn id(&self) -> ProviderId;
    /// The Endpoints this Provider serves.
    fn endpoints(&self) -> Vec<EndpointDescriptor>;
}

/// Every Provider the composition root injected, and their Endpoints.
#[derive(Clone, Default)]
pub struct ProviderRegistry {
    providers: Vec<Arc<dyn Provider>>,
    endpoints: Vec<EndpointDescriptor>,
}

impl ProviderRegistry {
    /// The registry of `providers`, with their Endpoints read once now.
    pub fn new(providers: Vec<Arc<dyn Provider>>) -> ProviderRegistry {
        let endpoints = providers.iter().flat_map(|p| p.endpoints()).collect();
        ProviderRegistry {
            providers,
            endpoints,
        }
    }

    /// Every Endpoint of every Provider, in registration order.
    pub fn endpoints(&self) -> &[EndpointDescriptor] {
        &self.endpoints
    }

    /// Every registered Provider, for the Job layer to submit to.
    pub fn providers(&self) -> &[Arc<dyn Provider>] {
        &self.providers
    }
}

impl fmt::Debug for ProviderRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderRegistry")
            .field("endpoints", &self.endpoints)
            .finish()
    }
}
