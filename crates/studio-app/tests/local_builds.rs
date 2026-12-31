//! Ticket #128: the builds of one local Model. Routing takes the largest that
//! fits, and a Job that the device has no memory for goes to the next smaller
//! one, and nowhere that its Run wasn't accepted for. The builds are of
//! fixture weights, on a CPU that is told how much memory it has.

mod common;

use std::sync::Arc;

use common::TestRoot;
use common::fal::ENDPOINT as FAL;
use common::local::{Local, picture_manifest};
use common::secrecy::{KEY, set};
use common::shot::{outcomes, until_finished, yielded};
use studio_core::api::{Command, Event, NodeOutcome, Reply};
use studio_core::{
    CancelOutcome, CompileError, ComputeDevice, DeviceTier, EditRate, EndpointDescriptor,
    EndpointId, Error, FailureKind, Fallback, Format, JobHandle, JobRecord, JobRequest, JobState,
    JobStatus, JobWorkspace, MissedFallback, ModelId, NodeId, ParamValue, ProjectId, Provider,
    ProviderError, ProviderFuture, ProviderId, ProviderRegistry, Reach, RejectionReason,
    RoutingPolicy, RoutingPreset, RunAcceptance, RunNeed, ShotId, Usd, WhyMissed,
};
use studio_ml::TestProviderConfig;
use studio_ml::local::{
    Devices, LocalProvider, Z_IMAGE_TURBO, Z_IMAGE_TURBO_BF16, Z_IMAGE_TURBO_Q4_K,
    Z_IMAGE_TURBO_Q8_0,
};
use studio_ml::loopback::Loopback;
use studio_ml::test_provider::{TEXT_TO_IMAGE_ENDPOINT, TestProvider};
use studio_ml::weights::fixtures::{self, Z_IMAGE, Z_IMAGE_Q4, Z_IMAGE_Q8, Z_IMAGES};

/// An Endpoint of the same Model that isn't on this machine, for $0.01 a Job:
/// the test Provider's under another Model's name.
struct Cloud(TestProvider);

const CLOUD: &str = TEXT_TO_IMAGE_ENDPOINT;

impl Cloud {
    fn new() -> Cloud {
        Cloud(TestProvider::new(TestProviderConfig {
            cloud: true,
            ..TestProviderConfig::default()
        }))
    }
}

impl Provider for Cloud {
    fn id(&self) -> ProviderId {
        self.0.id()
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        let mut endpoints = self.0.endpoints();
        endpoints.retain(|endpoint| endpoint.id.0 == CLOUD);
        endpoints[0].model = picture_manifest(Z_IMAGE).model;
        endpoints
    }

    fn can_resume(&self) -> bool {
        self.0.can_resume()
    }

    fn submit<'a>(
        &'a self,
        endpoint: &'a EndpointDescriptor,
        request: &'a JobRequest,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobHandle, ProviderError>> {
        self.0.submit(endpoint, request, workspace)
    }

    fn poll<'a>(
        &'a self,
        job: &'a JobHandle,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobStatus, ProviderError>> {
        self.0.poll(job, workspace)
    }

    fn cancel<'a>(
        &'a self,
        job: &'a JobHandle,
    ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>> {
        self.0.cancel(job)
    }

    fn forget(&self, job: &JobHandle) {
        self.0.forget(job);
    }
}

/// A Shot with one still, in an engine that has the Model's builds on a CPU
/// with `room` bytes of memory, and the same Model in the cloud.
struct Bench {
    root: TestRoot,
    here: Arc<LocalProvider>,
    /// Where its weights are, for as long as it runs.
    _local: Local,
    project: ProjectId,
    shot: ShotId,
    still: NodeId,
}

impl Bench {
    fn new(local: Local, room: u64) -> Bench {
        let devices = Devices::cpu_with_room(room);
        let machine = devices.machine();
        let here = local.provider_on(devices);
        let root = TestRoot::with_services(|services| {
            services.machine = machine;
            services.weights = local.weights.clone();
            let providers: Vec<Arc<dyn Provider>> = vec![here.clone(), Arc::new(Cloud::new())];
            services.providers = Arc::new(ProviderRegistry::new(providers));
        });
        let (project, shot, still) = still(&root);
        Bench {
            root,
            here,
            _local: local,
            project,
            shot,
            still,
        }
    }

    fn set_policy(&self, policy: RoutingPolicy) {
        let project = self.project;
        self.root
            .apply(Command::SetRoutingPolicy { project, policy })
            .unwrap();
    }

    /// Runs the Shot, and returns every event of the Run.
    fn run(&self, acceptance: Option<RunAcceptance>) -> Vec<Event> {
        let events = self.root.engine.subscribe();
        let started = self.root.send(Command::Run {
            project: self.project,
            owner: self.shot.into(),
            targets: None,
            acceptance,
        });
        match started {
            Ok(Reply::RunStarted { run, .. }) => until_finished(&events, run),
            other => panic!("expected RunStarted, got {other:?}"),
        }
    }

    fn ledger(&self) -> Vec<JobRecord> {
        let project = self.project;
        match self.root.send(Command::ListJobs { project }) {
            Ok(Reply::Jobs { jobs, .. }) => jobs,
            other => panic!("expected Jobs, got {other:?}"),
        }
    }

    /// Where each Job went, and how it ended.
    fn jobs(&self) -> Vec<(String, JobState)> {
        let jobs = self.ledger().into_iter();
        jobs.map(|job| (job.ran_on.0, job.state)).collect()
    }

    /// The Provider on this machine holds nothing of its Jobs any more,
    /// however they ended. All of them were its.
    fn assert_all_forgotten(&self) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        for record in self.ledger() {
            let job = record.job.expect("the Provider took it");
            let asked = JobHandle::new(job.clone(), ());
            // Of a Job it knows, it would say that it had ended already.
            let answer = runtime.block_on(self.here.cancel(&asked));
            let unknown = ProviderError::UnknownJob { job };
            assert_eq!(answer, Err(unknown), "on {}", record.ran_on);
        }
    }

    /// The fallback that the one Take remembers, if any.
    fn fallback_of_the_take(&self) -> Option<Fallback> {
        let (project, shot) = (self.project, self.shot);
        match self.root.send(Command::ListTakes {
            project,
            owner: shot.into(),
        }) {
            Ok(Reply::Takes { mut takes, .. }) => {
                assert_eq!(takes.len(), 1);
                let mut fallbacks = takes.remove(0).fallbacks.into_iter();
                fallbacks.next().map(|of_node| of_node.fallback)
            }
            other => panic!("expected Takes, got {other:?}"),
        }
    }

    /// What the failed still could have gone to.
    fn missed(&self, events: &[Event]) -> Vec<MissedFallback> {
        match outcomes(events).remove(&self.still) {
            Some(NodeOutcome::Failed { missed, .. }) => missed,
            other => panic!("expected a failure, got {other:?}"),
        }
    }
}

/// A Shot with a prompt and a still of it, 128 × 96 pixels.
fn still(root: &TestRoot) -> (ProjectId, ShotId, NodeId) {
    still_of(root, (128, 96))
}

/// The same with `width` × `height` pixels.
fn still_of(root: &TestRoot, (width, height): (u32, u32)) -> (ProjectId, ShotId, NodeId) {
    let created = root.send(Command::CreateProject {
        path: root.bundles().to_owned(),
        name: "Lighthouse".to_owned(),
        script: String::new(),
        edit_rate: EditRate::new(24, 1).unwrap(),
        primary_format: Format::new(width, height).unwrap(),
    });
    let Ok(Reply::Opened { project, .. }) = created else {
        panic!("expected Opened, got {created:?}");
    };
    let shot = root.create_shot(project, None, "Lighthouse").unwrap();
    let text = ParamValue::Text("A lighthouse at dusk".to_owned());
    let prompt = root.add_node(project, shot, "prompt", [("text", text)]);
    let still = root.add_node(project, shot, "text_to_image", []);
    root.connect(project, shot, (prompt, "text"), (still, "prompt"));
    root.apply(Command::SetOutputNode {
        project,
        owner: shot.into(),
        node: still,
        output: true,
    })
    .unwrap();
    (project, shot, still)
}

fn id(endpoint: &str) -> EndpointId {
    EndpointId(endpoint.to_owned())
}

/// The bytes of the build `id`'s files, more than any of its parts takes.
fn all_of(id: &str) -> u64 {
    let files = picture_manifest(id).files;
    files.iter().map(|file| file.size).sum()
}

/// About what the numbers of the decoder take in 32 bits.
const DECODER: u64 = 44_000;

/// Room for the largest part of the build `id`, its transformer with the
/// decoder, but not for that of the next larger one.
fn room_for(id: &str) -> u64 {
    let files = picture_manifest(id).files;
    let mut transformers = files.iter().filter(|f| f.name.starts_with("transformer"));
    transformers.next().unwrap().size + DECODER
}

/// Prefers this machine, and lets the cloud in.
fn here_first() -> RoutingPolicy {
    RoutingPolicy {
        preset: RoutingPreset::Local,
        ..RoutingPolicy::default()
    }
}

/// The same, but asks for each cent.
fn asking() -> RoutingPolicy {
    RoutingPolicy {
        confirm_threshold: Usd::from_cents(0),
        ..here_first()
    }
}

#[test]
fn a_full_device_gets_the_next_smaller_build_and_everything_says_so() {
    let host = Loopback::replay([fixtures::host()]);
    let manifests = fixtures::z_image_manifests();
    for (made_by, room) in [
        (0, all_of(Z_IMAGE)),
        (1, room_for(Z_IMAGE_Q8)),
        (2, room_for(Z_IMAGE_Q4)),
    ] {
        let bench = Bench::new(Local::served(&host, &manifests), room);
        bench.set_policy(here_first());

        yielded(&bench.run(None));

        let failed = Z_IMAGES[..made_by].iter();
        let mut went: Vec<_> = failed
            .map(|build| (build.to_string(), JobState::Failed))
            .collect();
        went.push((Z_IMAGES[made_by].to_owned(), JobState::Succeeded));
        assert_eq!(bench.jobs(), went, "with {room} bytes");
        bench.assert_all_forgotten();
        let fallback = bench.fallback_of_the_take();
        if made_by == 0 {
            assert_eq!(fallback, None);
            continue;
        }
        let fallback = fallback.expect("the Take says so");
        assert_eq!(fallback.chosen, id(Z_IMAGE));
        assert_eq!(fallback.ran_on, id(Z_IMAGES[made_by]));
        assert_eq!(fallback.other_model, None);
        let tried = fallback.tried.iter().map(|tried| {
            assert_eq!(tried.error.kind, Some(FailureKind::OutOfMemory));
            &*tried.endpoint.0
        });
        assert_eq!(tried.collect::<Vec<_>>(), Z_IMAGES[..made_by]);
    }
}

/// Neither a download nor a cent comes of a full device unless somebody agreed
/// to just that, and each is named.
#[test]
fn a_full_device_goes_nowhere_its_run_was_not_accepted_for() {
    let host = Loopback::replay([fixtures::host()]);
    let largest = picture_manifest(Z_IMAGE);
    let of_run = |policy: RoutingPolicy, acceptance| {
        let local = Local::served(&host, [&largest]);
        let bench = Bench::new(local, room_for(Z_IMAGE_Q4));
        bench.set_policy(policy);
        let events = bench.run(acceptance);
        (bench, events)
    };
    let failed = (Z_IMAGE.to_owned(), JobState::Failed);

    let (bench, events) = of_run(asking(), None);

    assert_eq!(bench.jobs(), std::slice::from_ref(&failed));
    let missed = bench.missed(&events);
    let named: Vec<_> = missed.iter().map(|missed| &*missed.endpoint.0).collect();
    assert_eq!(named, [Z_IMAGE_Q8, Z_IMAGE_Q4, CLOUD]);
    let lacks = |missed: &MissedFallback| match &missed.why {
        WhyMissed::NeedsAcceptance { needs, .. } => needs.clone(),
        other => panic!("expected an agreement to be missing, got {other:?}"),
    };
    let needs: Vec<_> = missed.iter().map(lacks).collect();
    for (needs, build) in needs.iter().zip([Z_IMAGE_Q8, Z_IMAGE_Q4]) {
        match &needs[..] {
            [RunNeed::Download { manifest, .. }] => assert_eq!(manifest.endpoint, id(build)),
            other => panic!("expected a download, got {other:?}"),
        }
    }
    assert!(matches!(needs[2][..], [RunNeed::Cost { .. }]), "{needs:?}");

    // What was agreed to is where it goes.
    let smallest = RunAcceptance {
        items: needs[1].clone(),
        ..RunAcceptance::default()
    };
    let (bench, events) = of_run(asking(), Some(smallest));
    yielded(&events);
    let made = |by: &str| (by.to_owned(), JobState::Succeeded);
    assert_eq!(bench.jobs(), [failed.clone(), made(Z_IMAGE_Q4)]);

    let a_cent = RunAcceptance {
        max_cost_usd: Some(Usd::from_cents(1)),
        ..RunAcceptance::default()
    };
    let (bench, events) = of_run(asking(), Some(a_cent.clone()));
    yielded(&events);
    assert_eq!(bench.jobs(), [failed.clone(), made(CLOUD)]);

    // Nor does agreeing to a cost let a Job out of a project that stays here.
    let stays = RoutingPolicy {
        reach: Reach::LocalOnly,
        ..asking()
    };
    let (bench, events) = of_run(stays, Some(a_cent));
    assert_eq!(bench.jobs(), [failed]);
    let cloud = bench.missed(&events).pop();
    assert_eq!(
        cloud.as_ref().map(|missed| &*missed.endpoint.0),
        Some(CLOUD)
    );
    match cloud.map(|missed| missed.why) {
        Some(WhyMissed::RuledOut { reason }) => {
            assert!(matches!(reason, RejectionReason::OutOfReach { .. }));
        }
        other => panic!("expected it to be ruled out, got {other:?}"),
    }
}

/// The real builds and the same Model at fal, in an engine with a CPU only.
#[test]
fn where_no_build_fits_the_cloud_is_used_if_the_policy_and_the_user_let_it() {
    // The test Provider isn't on this machine either.
    let root = TestRoot::with_config(|config| config.providers.test_provider.cloud = true);
    root.send(set("fal", KEY)).unwrap();
    let (project, shot, still) = still(&root);
    let pin = |model: Option<&str>| {
        root.apply(Command::SetNodeRouting {
            project,
            owner: shot.into(),
            node: still,
            model: model.map(|model| ModelId(model.to_owned())),
            allow_other_models: false,
        })
        .unwrap();
    };
    let set_policy = |policy| {
        root.apply(Command::SetRoutingPolicy { project, policy })
            .unwrap();
    };

    pin(Some("z-image-turbo"));
    set_policy(asking());
    let dag = match root.send(Command::Compile {
        project,
        owner: shot.into(),
    }) {
        Ok(Reply::Compiled { dag, .. }) => dag,
        other => panic!("expected Compiled, got {other:?}"),
    };
    let node = dag.nodes.iter().find(|node| node.id == still).unwrap();
    assert_eq!(node.endpoint.as_ref().unwrap().id, id(FAL));
    let builds = node
        .rejected
        .iter()
        .filter(|rejection| matches!(rejection.reason, RejectionReason::NoDevice { .. }));
    let builds: Vec<_> = builds.map(|rejection| &*rejection.endpoint.0).collect();
    // By id, each with its own reason.
    let mut all = Z_IMAGE_TURBO;
    all.sort();
    assert_eq!(builds, all);

    let refused = root.run(project, shot, None);
    let Err(Error::AcceptanceRequired { needs, .. }) = refused else {
        panic!("expected to be asked for the cost, got {refused:?}");
    };
    assert!(matches!(needs[..], [RunNeed::Cost { .. }]), "{needs:?}");

    // A pin would win over where a project may go, with a warning.
    pin(None);
    set_policy(RoutingPolicy {
        reach: Reach::LocalOnly,
        ..RoutingPolicy::default()
    });
    let refused = root.run(project, shot, None);
    let Err(Error::GraphInvalid { errors, .. }) = refused else {
        panic!("expected nothing to be eligible, got {refused:?}");
    };
    let [CompileError::NoEligibleEndpoint { rejected, .. }] = &errors[..] else {
        panic!("expected every Endpoint to be ruled out, got {errors:?}");
    };
    assert_eq!(rejected.len(), 8);
    let fal = rejected.iter().find(|r| r.endpoint == id(FAL)).unwrap();
    assert!(matches!(fal.reason, RejectionReason::OutOfReach { .. }));
}

/// The real builds beside the same Model at fal. Metal says that a Mac with
/// 16 GB should give its GPU 11.8 GiB of them.
#[test]
fn a_mac_makes_pictures_itself_with_the_largest_build_it_has_memory_for() {
    for (memory, build) in [
        (24 << 30, Z_IMAGE_TURBO_BF16),
        (12_713_115_648, Z_IMAGE_TURBO_Q8_0),
        (8 << 30, Z_IMAGE_TURBO_Q4_K),
        (6 << 30, FAL),
    ] {
        let root = TestRoot::with_services(|services| {
            services.machine.devices.push(ComputeDevice {
                tier: DeviceTier::Metal,
                vram_bytes: Some(memory),
            });
        });
        root.send(set("fal", KEY)).unwrap();
        let (project, shot, still) = still_of(&root, (1280, 720));
        root.apply(Command::SetNodeRouting {
            project,
            owner: shot.into(),
            node: still,
            model: Some(ModelId("z-image-turbo".to_owned())),
            allow_other_models: false,
        })
        .unwrap();
        for preset in [
            RoutingPreset::Balanced,
            RoutingPreset::Quality,
            RoutingPreset::Economy,
            RoutingPreset::Local,
        ] {
            let policy = RoutingPolicy {
                preset,
                ..RoutingPolicy::default()
            };
            root.apply(Command::SetRoutingPolicy { project, policy })
                .unwrap();
            let dag = match root.send(Command::Compile {
                project,
                owner: shot.into(),
            }) {
                Ok(Reply::Compiled { dag, .. }) => dag,
                other => panic!("expected Compiled, got {other:?}"),
            };
            let node = dag.nodes.iter().find(|node| node.id == still).unwrap();
            let chosen = &node.endpoint.as_ref().unwrap().id;
            assert_eq!(chosen.0, build, "{preset:?} with {memory} bytes");
        }
    }
}
