//! The Endpoint query, through the engine's public API with a small fake
//! Provider injected as the composition root would inject real ones.

use std::sync::Arc;

use studio_core::api::{Command, Reply, Request};
use studio_core::{
    CancelOutcome, Capability, EndpointDescriptor, EndpointId, Engine, Error, JobHandle,
    JobRequest, JobStatus, JobWorkspace, ModelId, Provider, ProviderError, ProviderFuture,
    ProviderId, ProviderRegistry, Revision, Services,
};

/// A Provider that only describes its Endpoints; it never takes a Job.
struct Catalogue(Vec<EndpointDescriptor>);

impl Provider for Catalogue {
    fn id(&self) -> ProviderId {
        ProviderId("catalogue".to_owned())
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        self.0.clone()
    }

    fn can_resume(&self) -> bool {
        false
    }

    fn submit<'a>(
        &'a self,
        _: &'a EndpointDescriptor,
        _: &'a JobRequest,
        _: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobHandle, ProviderError>> {
        Box::pin(async {
            Err(ProviderError::Unsupported {
                reason: "a catalogue takes no Jobs".to_owned(),
            })
        })
    }

    fn poll<'a>(
        &'a self,
        job: &'a JobHandle,
        _: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobStatus, ProviderError>> {
        let job = job.id.clone();
        Box::pin(async move { Err(ProviderError::UnknownJob { job }) })
    }

    fn cancel<'a>(
        &'a self,
        job: &'a JobHandle,
    ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>> {
        let job = job.id.clone();
        Box::pin(async move { Err(ProviderError::UnknownJob { job }) })
    }
}

fn endpoint(id: &str, capabilities: &[Capability]) -> EndpointDescriptor {
    EndpointDescriptor {
        id: EndpointId(id.to_owned()),
        provider: ProviderId("catalogue".to_owned()),
        model: ModelId("model".to_owned()),
        model_hash: format!("{id}-hash"),
        capabilities: capabilities.to_vec(),
        local: true,
        est_cost_usd: 0.25,
        quality: 0.5,
    }
}

fn engine(endpoints: Vec<EndpointDescriptor>) -> (Engine, tempfile::TempDir) {
    let cache = tempfile::tempdir().unwrap();
    let engine = Engine::new(Services {
        providers: Arc::new(ProviderRegistry::new(vec![Arc::new(Catalogue(endpoints))])),
        ..Services::bare(cache.path().to_owned())
    });
    (engine, cache)
}

fn list(engine: &Engine, capability: Capability) -> Result<Vec<EndpointDescriptor>, Error> {
    match engine.request(Request::new(Command::ListEndpoints { capability }))? {
        Reply::Endpoints { endpoints } => Ok(endpoints),
        other => panic!("expected Endpoints, got {other:?}"),
    }
}

#[test]
fn only_the_endpoints_that_serve_the_capability_are_listed_in_registration_order() {
    let (engine, _cache) = engine(vec![
        endpoint("zeta", &[Capability::TextToVideo]),
        endpoint("idle", &[]),
        endpoint("alpha", &[Capability::TextToVideo]),
    ]);

    let listed = list(&engine, Capability::TextToVideo).unwrap();

    let ids: Vec<_> = listed.iter().map(|e| e.id.0.as_str()).collect();
    assert_eq!(ids, ["zeta", "alpha"]);
    assert_eq!(listed[0], endpoint("zeta", &[Capability::TextToVideo]));
}

#[test]
fn a_capability_nothing_serves_lists_no_endpoints() {
    let (engine, _cache) = engine(vec![endpoint("idle", &[])]);

    assert_eq!(list(&engine, Capability::TextToVideo).unwrap(), []);
}

#[test]
fn listing_endpoints_is_about_the_engine_so_it_expects_no_revision() {
    let (engine, _cache) = engine(Vec::new());

    let refused = engine.request(
        Request::new(Command::ListEndpoints {
            capability: Capability::TextToVideo,
        })
        .expecting(Revision(1)),
    );

    assert!(
        matches!(refused, Err(Error::InvalidRequest { .. })),
        "{refused:?}"
    );
}
