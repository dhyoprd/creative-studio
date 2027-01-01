//! The Endpoint query, through the engine's public API with a small fake
//! Provider injected as the composition root would inject real ones.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use studio_core::api::{Command, Reply, Request};
use studio_core::{
    Aspect, CancelOutcome, Capability, CompileError, CostClass, Date, EditRate, EndpointDescriptor,
    Engine, Error, ExecCtx, Format, JobHandle, JobNode, JobRequest, JobStatus, JobWorkspace,
    KeySource, KeyedProvider, LimitUnmet, NodeRegistry, NodeTypeDescriptor, NodeTypeId,
    NodeVersion, PortDecl, PortType, ProjectId, Provider, ProviderError, ProviderFuture,
    ProviderId, ProviderKey, ProviderRegistry, Rational, Reach, RejectionReason, Retirement,
    Revision, RoutingPolicy, SecretError, SecretStore, Services, ShotId, Values,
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
            weights,
        } => {
            assert_eq!(weights, [], "there is no store");
            Ok(endpoints)
        }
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
            weights,
        } => {
            assert_eq!(weights, []);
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

/// A store that counts how often it is asked for a key.
#[derive(Default)]
struct CountingStore {
    key: AtomicBool,
    locked: Mutex<Option<String>>,
    asked: AtomicUsize,
    quick: bool,
}

impl CountingStore {
    /// How often it was asked since this was last called.
    fn asked(&self) -> usize {
        self.asked.swap(0, Ordering::SeqCst)
    }
}

impl SecretStore for CountingStore {
    fn set(&self, _: &ProviderId, _: &ProviderKey) -> Result<(), SecretError> {
        self.key.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn clear(&self, _: &ProviderId) -> Result<(), SecretError> {
        self.key.store(false, Ordering::SeqCst);
        Ok(())
    }

    fn has(&self, _: &ProviderId) -> Result<Option<KeySource>, SecretError> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if let Some(reason) = self.locked.lock().unwrap().clone() {
            return Err(SecretError::Unavailable { reason });
        }
        let key = self.key.load(Ordering::SeqCst);
        Ok(key.then_some(KeySource::Memory))
    }

    fn answers_at_once(&self) -> bool {
        self.quick
    }
}

/// A project whose engine has `endpoints` of a Provider that takes a key.
struct Keyed {
    engine: Engine,
    store: Arc<CountingStore>,
    project: ProjectId,
    _dirs: [tempfile::TempDir; 2],
}

impl Keyed {
    fn new(store: CountingStore, endpoints: Vec<EndpointDescriptor>) -> Keyed {
        let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let store = Arc::new(store);
        let keyed = vec![KeyedProvider {
            id: catalogue(),
            name: "Catalogue".to_owned(),
            key_variable: "CATALOGUE_KEY".to_owned(),
        }];
        let providers = ProviderRegistry::new(vec![Arc::new(Catalogue(endpoints))]);
        let engine = Engine::new(Services {
            providers: Arc::new(providers.with_keyed(keyed)),
            secrets: store.clone(),
            node_types: Arc::new(clip()),
            ..Services::bare(dirs[0].path().to_owned())
        });
        let created = engine.request(Request::new(Command::CreateProject {
            path: dirs[1].path().to_owned(),
            name: "Pilot".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(1080, 1920).unwrap(),
        }));
        let Ok(Reply::Opened { project, .. }) = created else {
            panic!("expected Opened, got {created:?}");
        };
        Keyed {
            engine,
            store,
            project,
            _dirs: dirs,
        }
    }

    fn send(&self, command: Command) -> Reply {
        self.engine.request(Request::new(command)).unwrap()
    }

    /// A new Shot whose only Node makes a video.
    fn shot(&self) -> ShotId {
        let project = self.project;
        let created = self.send(Command::CreateShot {
            project,
            name: "Lighthouse".to_owned(),
            scene: None,
            index: None,
        });
        let Reply::ShotCreated { shot, .. } = created else {
            panic!("expected ShotCreated, got {created:?}");
        };
        self.send(Command::AddNode {
            project,
            owner: shot.into(),
            node_type: NodeTypeId::new("clip"),
            params: Default::default(),
        });
        shot
    }

    /// Why `shot` doesn't compile, by its only Node's Endpoints.
    fn compile(&self, shot: ShotId) -> Result<(), Vec<RejectionReason>> {
        let project = self.project;
        self.graph(Command::Compile {
            project,
            owner: shot.into(),
        })
    }

    /// Runs `shot`, or says why it doesn't compile.
    fn run(&self, shot: ShotId) -> Result<(), Vec<RejectionReason>> {
        self.graph(Command::Run {
            project: self.project,
            owner: shot.into(),
            targets: None,
            acceptance: None,
        })
    }

    fn graph(&self, command: Command) -> Result<(), Vec<RejectionReason>> {
        match self.engine.request(Request::new(command)) {
            Ok(Reply::Compiled { .. } | Reply::RunStarted { .. }) => Ok(()),
            Err(Error::GraphInvalid { errors, .. }) => match &errors[..] {
                [CompileError::NoEligibleEndpoint { rejected, .. }] => {
                    Err(rejected.iter().map(|r| r.reason.clone()).collect())
                }
                other => panic!("expected NoEligibleEndpoint, got {other:?}"),
            },
            other => panic!("expected Compiled or RunStarted, got {other:?}"),
        }
    }

    /// Why the project's Endpoints are ruled out.
    fn ruled_out(&self) -> Vec<RejectionReason> {
        let listed = self.send(Command::ListEndpoints {
            capability: Capability::TextToVideo,
            project: Some(self.project),
        });
        match listed {
            Reply::Endpoints {
                rejected: Some(rejected),
                ..
            } => rejected.into_iter().map(|r| r.reason).collect(),
            other => panic!("expected Endpoints of a project, got {other:?}"),
        }
    }
}

/// The `clip` Node type, which asks for a video and takes nothing.
fn clip() -> NodeRegistry {
    let descriptor = NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: Default::default(),
        id: NodeTypeId::new("clip"),
        version: NodeVersion::Native(1),
        inputs: Vec::new(),
        outputs: vec![PortDecl::new("video", PortType::Video)],
        params: Default::default(),
        added_params: Default::default(),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::TextToVideo),
    };
    let executor = JobNode::new(
        |ctx: &ExecCtx<'_>, _: &Values| {
            Ok(JobRequest::TextToVideo {
                audio: None,
                controls: Vec::new(),
                characters: Vec::new(),
                prompt: "A lighthouse".to_owned(),
                duration: Rational::whole(1),
                frame_size: Format::new(2, 2).unwrap(),
                resolution: None,
                rate: EditRate::new(24, 1).unwrap(),
                camera: None,
                seed: ctx.node.seed,
            })
        },
        &["video"],
    );
    let mut node_types = NodeRegistry::default();
    node_types.register(descriptor, Arc::new(executor)).unwrap();
    node_types
}

fn catalogue() -> ProviderId {
    ProviderId("catalogue".to_owned())
}

fn cloud_endpoint() -> EndpointDescriptor {
    EndpointDescriptor {
        local: false,
        ..endpoint("cloud", &[Capability::TextToVideo])
    }
}

fn no_key() -> RejectionReason {
    RejectionReason::KeyMissing {
        provider: catalogue(),
    }
}

/// An operating system's store may ask the user to unlock it.
#[test]
fn a_store_that_may_ask_the_user_is_asked_once_and_every_change_of_the_key_is_known() {
    let studio = Keyed::new(CountingStore::default(), vec![cloud_endpoint()]);
    assert_eq!(studio.store.asked(), 0, "nobody needs it yet");

    assert_eq!(studio.ruled_out(), [no_key()]);
    assert_eq!(studio.ruled_out(), [no_key()]);
    assert_eq!(studio.store.asked(), 1);

    studio.send(Command::SetProviderKey {
        provider: catalogue(),
        key: ProviderKey::parse("not-a-real-key").unwrap(),
    });
    studio.store.asked();
    assert_eq!(studio.ruled_out(), []);
    studio.send(Command::ClearProviderKey {
        provider: catalogue(),
    });
    studio.store.asked();
    assert_eq!(studio.ruled_out(), [no_key()]);
    assert_eq!(studio.store.asked(), 0, "it is remembered");

    // Behind the engine's back, until somebody looks.
    studio.store.key.store(true, Ordering::SeqCst);
    assert_eq!(studio.ruled_out(), [no_key()]);
    studio.send(Command::ListProviders);
    assert_eq!(studio.ruled_out(), []);
}

#[test]
fn a_store_that_answers_at_once_is_asked_every_time() {
    let store = CountingStore {
        quick: true,
        ..CountingStore::default()
    };
    let studio = Keyed::new(store, vec![cloud_endpoint()]);
    assert_eq!(studio.ruled_out(), [no_key()]);

    studio.store.key.store(true, Ordering::SeqCst);

    assert_eq!(studio.ruled_out(), [], "an operator edited the file");
}

#[test]
fn a_store_that_cannot_be_used_is_the_reason_not_a_missing_key() {
    let reason = "unlock your login keychain".to_owned();
    let store = CountingStore {
        locked: Mutex::new(Some(reason.clone())),
        ..CountingStore::default()
    };
    let studio = Keyed::new(store, vec![cloud_endpoint()]);

    let unavailable = RejectionReason::KeyUnavailable {
        provider: catalogue(),
        reason,
    };
    assert_eq!(studio.ruled_out(), [unavailable]);

    *studio.store.locked.lock().unwrap() = None;
    studio.store.key.store(true, Ordering::SeqCst);
    // This engine can't ask the Provider, but it looks for the key first.
    let check = Command::CheckProviderKey {
        provider: catalogue(),
    };
    assert!(studio.engine.request(Request::new(check)).is_err());
    assert_eq!(studio.ruled_out(), [], "it was unlocked");
}

/// The user dismissed its prompt at the first compile, say.
#[test]
fn a_store_that_failed_is_not_asked_at_each_compile_but_again_by_the_next_run() {
    let reason = "unlock your login keychain".to_owned();
    let store = CountingStore {
        key: AtomicBool::new(true),
        locked: Mutex::new(Some(reason.clone())),
        ..CountingStore::default()
    };
    let studio = Keyed::new(store, vec![cloud_endpoint()]);
    let shot = studio.shot();
    let unavailable = Err(vec![RejectionReason::KeyUnavailable {
        provider: catalogue(),
        reason,
    }]);
    for _ in 0..3 {
        assert_eq!(studio.compile(shot), unavailable);
    }
    assert_eq!(studio.store.asked(), 1, "one prompt, not one an edit");
    assert_eq!(studio.run(shot), unavailable, "it is still locked");
    assert_eq!(studio.store.asked(), 1, "the Run asked for itself");

    *studio.store.locked.lock().unwrap() = None;

    assert_eq!(studio.compile(shot), unavailable);
    assert_eq!(studio.store.asked(), 0);
    assert_eq!(studio.run(shot), Ok(()), "it was unlocked");
    assert_eq!(studio.compile(shot), Ok(()), "compile knows now too");
    assert_eq!(studio.store.asked(), 1);
}

#[test]
fn a_run_hears_of_a_key_that_was_added_or_removed_outside_the_engine() {
    let studio = Keyed::new(CountingStore::default(), vec![cloud_endpoint()]);
    let shot = studio.shot();
    assert_eq!(studio.compile(shot), Err(vec![no_key()]));

    studio.store.key.store(true, Ordering::SeqCst);
    assert_eq!(studio.run(shot), Ok(()));

    studio.store.key.store(false, Ordering::SeqCst);
    assert_eq!(studio.compile(shot), Ok(()), "nobody looked");
    assert_eq!(studio.run(shot), Err(vec![no_key()]));
    assert_eq!(studio.compile(shot), Err(vec![no_key()]));
}

#[test]
fn no_store_is_asked_for_a_key_that_only_local_endpoints_would_need() {
    let local = endpoint("local", &[Capability::TextToVideo]);
    let studio = Keyed::new(CountingStore::default(), vec![local]);

    assert_eq!(studio.ruled_out(), []);
    assert_eq!(studio.store.asked(), 0);
}
