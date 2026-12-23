//! The Endpoint query, through the engine's public API with a small fake
//! Provider injected as the composition root would inject real ones.

use std::sync::Arc;

use studio_core::api::{Command, Reply, Request};
use studio_core::{
    Aspect, CancelOutcome, Capability, Date, EditRate, EndpointDescriptor, Engine, Error, Format,
    JobHandle, JobRequest, JobStatus, JobWorkspace, LimitUnmet, Provider, ProviderError,
    ProviderFuture, ProviderId, ProviderRegistry, Reach, RejectionReason, Retirement, Revision,
    RoutingPolicy, Services,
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
        local: true,
        est_cost_usd: 0.25,
        quality: 0.5,
        ..EndpointDescriptor::new(
            id,
            "catalogue",
            "model",
            &format!("{id}-hash"),
            capabilities,
        )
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
    match engine.request(Request::new(Command::ListEndpoints {
        capability,
        project: None,
    }))? {
        Reply::Endpoints {
            endpoints,
            rejected: None,
        } => Ok(endpoints),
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
            project: None,
        })
        .expecting(Revision(1)),
    );

    assert!(
        matches!(refused, Err(Error::InvalidRequest { .. })),
        "{refused:?}"
    );
}

#[test]
fn a_projects_policy_says_which_endpoints_are_ruled_out_and_why() {
    let bundles = tempfile::tempdir().unwrap();
    let gone = Date::new(2020, 1, 1).unwrap();
    let retired = EndpointDescriptor {
        retirement: Some(Retirement {
            on: gone,
            replacement: None,
        }),
        ..endpoint("retired", &[Capability::TextToVideo])
    };
    let mut wide = endpoint("wide", &[Capability::TextToVideo]);
    wide.limits.aspects = vec![Aspect::new(16, 9).unwrap()];
    let mut narrow = endpoint("narrow", &[Capability::TextToVideo]);
    narrow.limits.aspects = vec![Aspect::new(9, 21).unwrap()];
    let cloud = EndpointDescriptor {
        local: false,
        ..endpoint("cloud", &[Capability::TextToVideo])
    };
    let (engine, _cache) = engine(vec![retired, wide, narrow, cloud]);
    let send = |command| engine.request(Request::new(command)).unwrap();
    let created = send(Command::CreateProject {
        path: bundles.path().to_owned(),
        name: "Pilot".to_owned(),
        script: String::new(),
        edit_rate: EditRate::new(24, 1).unwrap(),
        primary_format: Format::new(1080, 1920).unwrap(),
    });
    let Reply::Opened { project, .. } = created else {
        panic!("expected Opened, got {created:?}");
    };
    let list = || Command::ListEndpoints {
        capability: Capability::TextToVideo,
        project: Some(project),
    };
    let ruled_out = || match send(list()) {
        Reply::Endpoints {
            endpoints,
            rejected: Some(rejected),
        } => {
            let listed: Vec<_> = endpoints.into_iter().map(|e| e.id.0).collect();
            assert_eq!(listed, ["retired", "wide", "narrow", "cloud"]);
            rejected
                .into_iter()
                .map(|r| (r.endpoint.0, r.reason))
                .collect::<Vec<_>>()
        }
        other => panic!("expected Endpoints of a project, got {other:?}"),
    };
    let unmet = LimitUnmet::Aspect {
        asked: Aspect::new(9, 16).unwrap(),
        offered: vec![Aspect::new(9, 21).unwrap()],
    };
    let too_narrow = ("narrow".to_owned(), RejectionReason::LimitUnmet { unmet });
    let out_of_date = RejectionReason::Retired {
        on: gone,
        replacement: None,
    };
    let retired = ("retired".to_owned(), out_of_date);

    assert_eq!(ruled_out(), [too_narrow.clone(), retired.clone()]);
    send(Command::SetRoutingPolicy {
        project,
        policy: RoutingPolicy {
            reach: Reach::LocalOnly,
            ..RoutingPolicy::default()
        },
    });

    let reach = Reach::LocalOnly;
    let too_far = ("cloud".to_owned(), RejectionReason::OutOfReach { reach });
    assert_eq!(ruled_out(), [too_far, too_narrow, retired]);
    let outdated = engine.request(Request::new(list()).expecting(Revision(0)));
    assert!(
        matches!(outdated, Err(Error::StaleRevision { .. })),
        "of a project, it can expect a revision: {outdated:?}"
    );
}
