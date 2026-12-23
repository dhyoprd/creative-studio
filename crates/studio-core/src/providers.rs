//! Providers and their Endpoints (ADR-0004): what can fulfil a Capability,
//! and the registry the composition root fills with every Provider adapter.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::jobs::{
    CancelOutcome, FailureKind, JobFailure, JobHandle, JobId, JobRequest, JobStatus, JobWorkspace,
};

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

/// What the output of a Model may be used for, by the Model's own licence
/// (ADR-0023).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutputRights {
    /// Anything, paid work included.
    Commercial,
    /// Nothing that earns money.
    NonCommercial,
}

impl EndpointDescriptor {
    /// Whether this Endpoint fulfils `capability`.
    pub fn offers(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability)
    }
}

/// A boxed future, so [`Provider`] stays object-safe while its calls are
/// async (ADR-0019). The Job layer polls it on its tokio runtime, so an
/// adapter may use tokio's timers and blocking pool.
pub type ProviderFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Why a Provider could not take, or report on, a Job. A Job that ran and
/// failed is [`JobStatus::Failed`] instead.
///
/// From a submission, every variant but [`ProviderError::Unanswered`] says
/// that the Provider made no Job, so nothing was billed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// The Endpoint isn't one this Provider serves.
    #[error("this Provider has no Endpoint {endpoint}")]
    UnknownEndpoint { endpoint: EndpointId },
    /// The Endpoint can't fulfil this request.
    #[error("the Endpoint cannot take this request: {reason}")]
    Unsupported { reason: String },
    /// This Provider knows no such Job, and can't find it from its handle.
    #[error("this Provider has no Job {job}")]
    UnknownJob { job: JobId },
    /// The Provider said no, or couldn't be reached at all. From a poll it
    /// says nothing about the Job, which may still be running.
    #[error("{0}")]
    Failed(JobFailure),
    /// The Job was cancelled before the Provider took it.
    #[error("it was cancelled before it was submitted")]
    Cancelled,
    /// The submission was sent and its answer was lost, so the Provider may
    /// be running the Job, and billing it.
    #[error("the answer to the submission was lost: {reason}")]
    Unanswered { reason: String },
}

impl ProviderError {
    /// What went wrong, if a [`FailureKind`] fits. A lost answer has none: to
    /// call it unavailable would invite another submission, and a second bill.
    pub fn kind(&self) -> Option<FailureKind> {
        match self {
            ProviderError::Unsupported { .. } => Some(FailureKind::InvalidRequest),
            ProviderError::Failed(failure) => failure.kind,
            ProviderError::UnknownEndpoint { .. }
            | ProviderError::UnknownJob { .. }
            | ProviderError::Cancelled
            | ProviderError::Unanswered { .. } => None,
        }
    }
}

/// Anything that executes Jobs: a cloud API, a Remote Worker or the local
/// machine. Every adapter lives in `studio-ml` (ADR-0004). Its calls are
/// async: core's Job layer drives them on its tokio runtime (ADR-0019).
pub trait Provider: Send + Sync {
    /// This Provider's id, which its Endpoints name as their Provider.
    fn id(&self) -> ProviderId;
    /// The Endpoints this Provider serves.
    fn endpoints(&self) -> Vec<EndpointDescriptor>;
    /// Whether another instance of this Provider, such as after a restart,
    /// can carry on with a Job from its handle alone. One that runs its Jobs
    /// in this process can't: there, its handles name an
    /// [`ProviderError::UnknownJob`].
    fn can_resume(&self) -> bool;
    /// Starts a Job for `request` on `endpoint`, one of this Provider's,
    /// working from the inputs in `workspace`.
    fn submit<'a>(
        &'a self,
        endpoint: &'a EndpointDescriptor,
        request: &'a JobRequest,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobHandle, ProviderError>>;
    /// Reports where a submitted Job is at. Output files are put in
    /// `workspace`: the one it was submitted with or, for a resumed Job, a
    /// new one. Once it reports a terminal status, it reports the same one
    /// on every later poll.
    fn poll<'a>(
        &'a self,
        job: &'a JobHandle,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobStatus, ProviderError>>;
    /// Asks for a submitted Job to be stopped, as best the Provider can, and
    /// says whether it was. Either way, polls say how the Job ended.
    fn cancel<'a>(
        &'a self,
        job: &'a JobHandle,
    ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>>;
}

/// A Provider that runs Jobs on the user's own account with it, and so takes
/// a Provider Key (ADR-0034).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyedProvider {
    /// The id its adapter answers to.
    pub id: ProviderId,
    /// Its name, to show.
    pub name: String,
    /// The environment variable a headless engine reads its key from.
    pub key_variable: String,
}

/// Every Provider the composition root injected, and their Endpoints.
#[derive(Clone, Default)]
pub struct ProviderRegistry {
    providers: Vec<Arc<dyn Provider>>,
    endpoints: Vec<EndpointDescriptor>,
    keyed: Vec<KeyedProvider>,
}

impl ProviderRegistry {
    /// The registry of `providers`, with their Endpoints read once now.
    pub fn new(providers: Vec<Arc<dyn Provider>>) -> ProviderRegistry {
        let endpoints = providers.iter().flat_map(|p| p.endpoints()).collect();
        ProviderRegistry {
            providers,
            endpoints,
            keyed: Vec::new(),
        }
    }

    /// The same registry, with `keyed` as the Providers that take a key. One
    /// may be listed before this build has its adapter.
    pub fn with_keyed(mut self, keyed: Vec<KeyedProvider>) -> ProviderRegistry {
        self.keyed = keyed;
        self
    }

    /// Every Endpoint of every Provider, in registration order.
    pub fn endpoints(&self) -> &[EndpointDescriptor] {
        &self.endpoints
    }

    /// Every registered Provider, for the Job layer to submit to.
    pub fn providers(&self) -> &[Arc<dyn Provider>] {
        &self.providers
    }

    /// The Providers that take a Provider Key.
    pub fn keyed(&self) -> &[KeyedProvider] {
        &self.keyed
    }
}

impl fmt::Debug for ProviderRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderRegistry")
            .field("endpoints", &self.endpoints)
            .finish()
    }
}
