//! Ticket #116: what a Job does once its Endpoint has failed, through the
//! engine's public API with a fake Provider whose Endpoints go down, come
//! back and hold Jobs when a test says so. What the test Provider can script
//! from a prompt is checked in `studio-app`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use studio_core::api::{Command, Event, NodeOutcome, Reply, Request, RunOutcome};
use studio_core::{
    CancelOutcome, Capability, CompileWarning, ConsentGap, CostClass, EditRate, EndpointDescriptor,
    EndpointId, Engine, ExecCtx, FailureKind, Fallback, Format, JobFailure, JobHandle, JobId,
    JobNode, JobOutput, JobPhase, JobRecord, JobRequest, JobState, JobStatus, JobWorkspace,
    Licence, ModelId, ModelState, ModelStatus, NodeId, NodeRegistry, NodeTypeDescriptor,
    NodeTypeId, NodeVersion, OutputRights, PortDecl, PortRef, PortType, ProjectId, Provider,
    ProviderError, ProviderFuture, ProviderId, ProviderRegistry, Rational, Reuse, RunAcceptance,
    RunId, RunNeed, Services, ShotId, Value, Values, WeightError, WeightFile, WeightFormat,
    WeightHash, WeightManifest, WeightStore, WeightWatch, WhyMissed,
};

/// How an Endpoint is doing. A Job hears how it is as it is polled.
#[derive(Debug, Clone, Copy)]
enum Health {
    Up,
    /// Its Jobs keep running, with news at every poll.
    Busy,
    /// It takes Jobs and fails them.
    Fails(FailureKind),
    /// Its Provider no longer has it.
    Gone,
    /// It takes Jobs, and can't be asked about them.
    Mute(FailureKind),
    /// It turns every Job away, as it has too much to do. The last time core
    /// tries, it asks to be left alone for a minute.
    Full,
}

/// How often core sends a Job that is turned away.
const ATTEMPTS: usize = 4;

/// A Provider of several Endpoints of one Model, from the cheapest on. Each
/// makes its own name.
struct Fleet {
    names: Vec<&'static str>,
    health: Mutex<BTreeMap<String, Health>>,
    /// Where each submission went, in order.
    sent: Mutex<Vec<String>>,
    cancelled: Mutex<BTreeSet<JobId>>,
    /// How often a busy Endpoint was asked.
    asked: AtomicU8,
}

impl Fleet {
    fn new(names: &[&'static str]) -> Arc<Fleet> {
        Arc::new(Fleet {
            names: names.to_vec(),
            health: Mutex::default(),
            sent: Mutex::default(),
            cancelled: Mutex::default(),
            asked: AtomicU8::new(0),
        })
    }

    fn set(&self, endpoint: &str, health: Health) {
        let mut all = self.health.lock().unwrap();
        all.insert(endpoint.to_owned(), health);
    }

    fn health(&self, endpoint: &str) -> Health {
        let all = self.health.lock().unwrap();
        all.get(endpoint).copied().unwrap_or(Health::Up)
    }

    fn sent(&self) -> Vec<String> {
        self.sent.lock().unwrap().clone()
    }
}

/// The weights of one Endpoint of a [`Fleet`]. They are never there, and it
/// knows whether the user agreed to download them and accepted their licence.
struct Shelf {
    manifest: WeightManifest,
    agreed: AtomicBool,
    accepted: AtomicBool,
}

impl Shelf {
    fn of(endpoint: &str) -> Arc<Shelf> {
        Arc::new(Shelf {
            manifest: WeightManifest {
                endpoint: EndpointId(endpoint.to_owned()),
                model: ModelId("ship".to_owned()),
                files: vec![WeightFile {
                    name: "model.gguf".to_owned(),
                    source: "https://weights.example/model.gguf".to_owned(),
                    size: 100,
                    sha256: WeightHash::new([1; 32]),
                    format: WeightFormat::Gguf,
                    licence: Licence {
                        id: "some".to_owned(),
                        name: "Some Licence".to_owned(),
                        url: "https://licences.example/some".to_owned(),
                        permissive: false,
                    },
                    output_rights: OutputRights::Commercial,
                    converted_from: None,
                }],
                note: None,
            },
            agreed: AtomicBool::new(false),
            accepted: AtomicBool::new(false),
        })
    }

    /// What a Run needs that would download them for the first time.
    fn needs(&self) -> [RunNeed; 2] {
        let manifest = self.manifest.clone();
        let accept = RunNeed::AcceptLicence {
            endpoint: manifest.endpoint.clone(),
            licence: manifest.files[0].licence.clone(),
        };
        let size = manifest.size();
        [RunNeed::Download { manifest, size }, accept]
    }

    fn not_downloaded(&self) -> WeightError {
        let endpoint = self.manifest.endpoint.clone();
        WeightError::NotDownloaded { endpoint }
    }
}

impl WeightStore for Shelf {
    fn manifests(&self) -> &[WeightManifest] {
        std::slice::from_ref(&self.manifest)
    }

    fn status(&self, manifest: &WeightManifest) -> ModelStatus {
        ModelStatus {
            manifest: manifest.clone(),
            state: ModelState::NotDownloaded,
            disk_use: 0,
            in_use: false,
            licences_to_accept: self.consent_gap(manifest).licences,
            last_failure: None,
        }
    }

    fn is_downloaded(&self, _: &WeightManifest) -> bool {
        false
    }

    fn lets_jobs_download(&self) -> bool {
        true
    }

    fn consent_gap(&self, manifest: &WeightManifest) -> ConsentGap {
        let accepted = self.accepted.load(Ordering::SeqCst);
        let licence = (!accepted).then(|| manifest.files[0].licence.clone());
        ConsentGap {
            download: !self.agreed.load(Ordering::SeqCst),
            licences: licence.into_iter().collect(),
        }
    }

    fn agree_to_download(&self, _: &WeightManifest) -> Result<(), WeightError> {
        self.agreed.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn accept_licences(&self, _: &WeightManifest) -> Result<(), WeightError> {
        self.accepted.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn download(&self, _: &WeightManifest, _: &mut WeightWatch<'_>) -> Result<(), WeightError> {
        Err(self.not_downloaded())
    }

    fn verify(&self, _: &WeightManifest, _: &mut WeightWatch<'_>) -> Result<(), WeightError> {
        Err(self.not_downloaded())
    }

    fn delete(&self, _: &WeightManifest) -> Result<(), WeightError> {
        Ok(())
    }
}

/// The Provider as an engine holds it, so that several share one [`Fleet`].
struct Line {
    fleet: Arc<Fleet>,
    id: &'static str,
    /// Its Endpoints among those of the `fleet`.
    names: Vec<&'static str>,
}

impl Line {
    /// All of `fleet` as one Provider.
    fn whole(fleet: &Arc<Fleet>) -> Arc<dyn Provider> {
        Line::of(fleet, "fleet", &fleet.names)
    }

    fn of(fleet: &Arc<Fleet>, id: &'static str, names: &[&'static str]) -> Arc<dyn Provider> {
        Arc::new(Line {
            fleet: fleet.clone(),
            id,
            names: names.to_vec(),
        })
    }
}

impl Provider for Line {
    fn id(&self) -> ProviderId {
        ProviderId(self.id.to_owned())
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        let numbered = self.fleet.names.iter().zip(1u8..);
        numbered
            .filter(|(name, _)| self.names.contains(*name))
            .map(|(name, number)| EndpointDescriptor {
                est_cost_usd: 0.01 * f32::from(number),
                quality: 0.5,
                takes_seed: true,
                ..EndpointDescriptor::new(
                    name,
                    self.id,
                    "ship",
                    "ship-1",
                    &[Capability::TextToVideo],
                )
            })
            .collect()
    }

    fn can_resume(&self) -> bool {
        true
    }

    fn submit<'a>(
        &'a self,
        endpoint: &'a EndpointDescriptor,
        _: &'a JobRequest,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobHandle, ProviderError>> {
        Box::pin(async move {
            let mut sent = self.fleet.sent.lock().unwrap();
            sent.push(endpoint.id.0.clone());
            match self.fleet.health(&endpoint.id.0) {
                Health::Gone => {
                    let endpoint = endpoint.id.clone();
                    return Err(ProviderError::UnknownEndpoint { endpoint });
                }
                Health::Full => {
                    let here = sent.iter().filter(|name| **name == endpoint.id.0);
                    if here.count() == ATTEMPTS {
                        workspace.phases.asked_to_wait(Duration::from_secs(60));
                    }
                    let full = JobFailure::new(FailureKind::Overloaded, "scripted");
                    return Err(ProviderError::Failed(full));
                }
                _ => {}
            }
            let id = JobId(format!("job-{}", sent.len()));
            Ok(JobHandle::new(id, endpoint.id.0.clone()))
        })
    }

    fn poll<'a>(
        &'a self,
        job: &'a JobHandle,
        _: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobStatus, ProviderError>> {
        Box::pin(async move {
            if self.fleet.cancelled.lock().unwrap().contains(&job.id) {
                return Ok(JobStatus::Cancelled);
            }
            let endpoint: String = job.state().expect("its own handle");
            match self.fleet.health(&endpoint) {
                Health::Busy => {
                    let asked = self.fleet.asked.fetch_add(1, Ordering::Relaxed);
                    let progress = f32::from(asked) / 256.0;
                    Ok(JobStatus::Running { progress })
                }
                Health::Fails(kind) => Ok(JobStatus::Failed(JobFailure::new(kind, "scripted"))),
                Health::Mute(kind) => Err(ProviderError::Failed(JobFailure::new(kind, "scripted"))),
                Health::Up | Health::Gone | Health::Full => Ok(JobStatus::Succeeded {
                    outputs: vec![JobOutput::Value(Value::Text(endpoint))],
                }),
            }
        })
    }

    fn cancel<'a>(
        &'a self,
        job: &'a JobHandle,
    ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>> {
        self.fleet.cancelled.lock().unwrap().insert(job.id.clone());
        Box::pin(async { Ok(CancelOutcome::Honoured) })
    }
}

/// `film` has a Job, and so has `sequel`, which works from a `film`.
fn node_types() -> NodeRegistry {
    let request = |ctx: &ExecCtx<'_>, _: &Values| {
        Ok(JobRequest::TextToVideo {
            audio: None,
            controls: Vec::new(),
            characters: Vec::new(),
            prompt: "scripted".to_owned(),
            duration: Rational::whole(1),
            frame_size: Format::new(2, 2).unwrap(),
            resolution: None,
            rate: EditRate::new(24, 1).unwrap(),
            camera: None,
            seed: ctx.node.seed,
        })
    };
    let text = || vec![PortDecl::new("text", PortType::Text)];
    let film = NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new("film"),
        version: NodeVersion::Native(1),
        inputs: Vec::new(),
        outputs: text(),
        params: BTreeMap::new(),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::TextToVideo),
    };
    let sequel = NodeTypeDescriptor {
        id: NodeTypeId::new("sequel"),
        inputs: text(),
        ..film.clone()
    };
    let mut registry = NodeRegistry::default();
    for node_type in [film, sequel] {
        let executor = Arc::new(JobNode::new(request, &["text"]));
        registry.register(node_type, executor).unwrap();
    }
    registry
}

/// An engine over a [`Fleet`], and a project with one Shot in it.
struct App {
    engine: Engine,
    events: Receiver<Event>,
    project: ProjectId,
    bundle: PathBuf,
    shot: ShotId,
}

impl App {
    fn new(fleet: &Arc<Fleet>, dir: &Path) -> App {
        App::on(App::engine(fleet, dir), dir)
    }

    /// The same where an Endpoint of the `fleet` needs the weights of `shelf`.
    fn with_weights(fleet: &Arc<Fleet>, shelf: &Arc<Shelf>, dir: &Path) -> App {
        let engine = Engine::new(Services {
            weights: shelf.clone(),
            ..App::services(fleet, dir)
        });
        App::on(engine, dir)
    }

    /// The same with a Provider `near` that has the Endpoint "a", and `far`
    /// that has "b". Each runs `at_once` Jobs.
    fn with_two_providers(fleet: &Arc<Fleet>, at_once: u32, dir: &Path) -> App {
        let app = App::on(App::engine_of_two(fleet, dir), dir);
        for provider in ["near", "far"] {
            app.send(Command::SetProviderJobLimit {
                provider: ProviderId(provider.to_owned()),
                max: Some(at_once),
            });
        }
        app
    }

    fn engine_of_two(fleet: &Arc<Fleet>, dir: &Path) -> Engine {
        let (near, far) = (["a"], ["b"]);
        let providers = vec![Line::of(fleet, "near", &near), Line::of(fleet, "far", &far)];
        Engine::new(Services {
            providers: Arc::new(ProviderRegistry::new(providers)),
            ..App::services(fleet, dir)
        })
    }

    fn on(engine: Engine, dir: &Path) -> App {
        let bundles = dir.join("bundles");
        std::fs::create_dir_all(&bundles).unwrap();
        let events = engine.subscribe();
        let created = engine.request(Request::new(Command::CreateProject {
            path: bundles,
            name: "Pilot".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(2, 2).unwrap(),
        }));
        let Ok(Reply::Opened {
            project, bundle, ..
        }) = created
        else {
            panic!("expected Opened, got {created:?}");
        };
        let mut app = App {
            engine,
            events,
            project,
            bundle,
            shot: ShotId(0),
        };
        app.shot = app.new_shot();
        app
    }

    fn engine(fleet: &Arc<Fleet>, dir: &Path) -> Engine {
        Engine::new(App::services(fleet, dir))
    }

    fn services(fleet: &Arc<Fleet>, dir: &Path) -> Services {
        Services {
            node_types: Arc::new(node_types()),
            providers: Arc::new(ProviderRegistry::new(vec![Line::whole(fleet)])),
            ..Services::bare(dir.join("cache"))
        }
    }

    /// The same project in another engine, once this one has stopped.
    fn restart(self, fleet: &Arc<Fleet>, dir: &Path) -> App {
        self.restart_as(|| App::engine(fleet, dir))
    }

    fn restart_as(self, engine: impl FnOnce() -> Engine) -> App {
        self.engine.shutdown();
        let engine = engine();
        let events = engine.subscribe();
        let path = self.bundle.clone();
        let opened = engine.request(Request::new(Command::OpenProject { path }));
        let Ok(Reply::Opened { project, .. }) = opened else {
            panic!("expected Opened, got {opened:?}");
        };
        App {
            engine,
            events,
            project,
            ..self
        }
    }

    fn send(&self, command: Command) -> Reply {
        self.engine.request(Request::new(command)).unwrap()
    }

    fn new_shot(&self) -> ShotId {
        let created = self.send(Command::CreateShot {
            project: self.project,
            name: "Lighthouse".to_owned(),
            scene: None,
            index: None,
        });
        match created {
            Reply::ShotCreated { shot, .. } => shot,
            other => panic!("expected ShotCreated, got {other:?}"),
        }
    }

    fn add(&self, shot: ShotId, node_type: &str) -> NodeId {
        let added = self.send(Command::AddNode {
            project: self.project,
            owner: shot.into(),
            node_type: NodeTypeId::new(node_type),
            params: BTreeMap::new(),
        });
        match added {
            Reply::NodeAdded { node, .. } => node,
            other => panic!("expected NodeAdded, got {other:?}"),
        }
    }

    /// A `sequel` of `film` in the project's first Shot.
    fn sequel(&self, film: NodeId) -> NodeId {
        let sequel = self.add(self.shot, "sequel");
        self.send(Command::Connect {
            project: self.project,
            owner: self.shot.into(),
            from: PortRef::new(film, "text"),
            to: PortRef::new(sequel, "text"),
        });
        sequel
    }

    fn pin(&self, node: NodeId, endpoint: Option<&str>) {
        self.send(Command::PinEndpoint {
            project: self.project,
            owner: self.shot.into(),
            node,
            endpoint: endpoint.map(|id| EndpointId(id.to_owned())),
        });
    }

    /// Runs a new Shot whose `film` is no other's, on `endpoint` and nowhere
    /// else.
    fn start_another(&self, endpoint: &str) -> RunId {
        let (project, shot) = (self.project, self.new_shot());
        let node = self.add(shot, "film");
        self.send(Command::Reroll {
            project,
            owner: shot.into(),
            node,
        });
        self.send(Command::PinEndpoint {
            project,
            owner: shot.into(),
            node,
            endpoint: Some(EndpointId(endpoint.to_owned())),
        });
        self.start(shot)
    }

    fn start(&self, shot: ShotId) -> RunId {
        self.start_agreeing(shot, &[])
    }

    fn start_agreeing(&self, shot: ShotId, items: &[RunNeed]) -> RunId {
        let started = self.send(Command::Run {
            project: self.project,
            owner: shot.into(),
            targets: None,
            acceptance: Some(RunAcceptance {
                items: items.to_vec(),
                ..RunAcceptance::default()
            }),
        });
        match started {
            Reply::RunStarted { run } => run,
            other => panic!("expected RunStarted, got {other:?}"),
        }
    }

    /// Every event up to the first that `is_last`.
    fn until(&self, is_last: impl Fn(&Event) -> bool) -> Vec<Event> {
        let mut seen = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(60);
        while !seen.last().is_some_and(&is_last) {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self.events.recv_timeout(left);
            seen.push(event.unwrap_or_else(|_| panic!("it never came after {seen:#?}")));
        }
        seen
    }

    /// Runs the project's first Shot to its end.
    fn run(&self) -> Vec<Event> {
        let run = self.start(self.shot);
        self.until(|event| is_over(event, run))
    }

    fn jobs(&self) -> Vec<JobRecord> {
        let project = self.project;
        match self.send(Command::ListJobs { project }) {
            Reply::Jobs { jobs, .. } => jobs,
            other => panic!("expected Jobs, got {other:?}"),
        }
    }

    /// Where each Job was to go, where it went and how it stands.
    fn ledger(&self) -> Vec<(String, String, JobState)> {
        let jobs = self.jobs().into_iter();
        jobs.map(|job| (job.endpoint.0, job.ran_on.0, job.state))
            .collect()
    }

    /// What compile says of the first Shot's `node`, and what a Run reuses.
    fn compile(&self, node: NodeId) -> (Vec<CompileWarning>, Reuse) {
        let (project, shot) = (self.project, self.shot);
        match self.send(Command::Compile {
            project,
            owner: shot.into(),
        }) {
            Reply::Compiled { dag, reuse } => {
                let node = dag.nodes.into_iter().find(|n| n.id == node);
                (node.expect("the Node is compiled").warnings, reuse)
            }
            other => panic!("expected Compiled, got {other:?}"),
        }
    }
}

fn is_over(event: &Event, of: RunId) -> bool {
    matches!(event, Event::RunFinished { run, .. } if *run == of)
}

/// Whether the Job of `of` waits for a slot of its Provider.
fn waits(event: &Event, of: RunId) -> bool {
    matches!(event, Event::NodeProgress { run, phase, .. }
        if *run == of && *phase == Some(JobPhase::WaitingForSlot))
}

fn is_sent(event: &Event, of: RunId) -> bool {
    matches!(event, Event::JobSubmitted { run, .. } if *run == of)
}

fn fell_back(event: &Event, of: RunId) -> bool {
    matches!(event, Event::FallbackUsed { run, .. } if *run == of)
}

fn fallbacks(events: &[Event]) -> Vec<&Fallback> {
    let used = events.iter().filter_map(|event| match event {
        Event::FallbackUsed { fallback, .. } => Some(&**fallback),
        _ => None,
    });
    used.collect()
}

/// The Endpoints a Run submitted Jobs to, by its events.
fn submitted(events: &[Event]) -> Vec<&str> {
    let submitted = events.iter().filter_map(|event| match event {
        Event::JobSubmitted { endpoint, .. } => Some(endpoint.0.as_str()),
        _ => None,
    });
    submitted.collect()
}

fn outcome(events: &[Event], of: NodeId) -> &NodeOutcome {
    let mut finished = events.iter().filter_map(|event| match event {
        Event::NodeFinished { node, outcome, .. } if *node == of => Some(outcome),
        _ => None,
    });
    finished.next().expect("the Node finished")
}

fn succeeded(events: &[Event]) -> bool {
    let done = RunOutcome::Succeeded;
    matches!(events.last(), Some(Event::RunFinished { outcome, .. }) if *outcome == done)
}

fn entry(chosen: &str, ran_on: &str, state: JobState) -> (String, String, JobState) {
    (chosen.to_owned(), ran_on.to_owned(), state)
}

const DOWN: Health = Health::Fails(FailureKind::Unavailable);

#[test]
fn an_endpoint_its_provider_no_longer_has_is_fallen_back_from() {
    let (fleet, dir) = (Fleet::new(&["a", "b"]), tempfile::tempdir().unwrap());
    let app = App::new(&fleet, dir.path());
    app.add(app.shot, "film");
    fleet.set("a", Health::Gone);

    let events = app.run();

    assert!(succeeded(&events), "{events:#?}");
    assert_eq!(submitted(&events), ["b"], "a never took it");
    let [fallback] = fallbacks(&events)[..] else {
        panic!("expected one fallback, got {events:#?}");
    };
    assert_eq!((&*fallback.chosen.0, &*fallback.ran_on.0), ("a", "b"));
    let [tried] = &fallback.tried[..] else {
        panic!("expected one try, got {fallback:#?}");
    };
    assert_eq!(tried.error.kind, Some(FailureKind::Unavailable));
}

/// Five could do it. A Node stops at three, with one reason that lists them.
#[test]
fn a_node_tries_so_many_endpoints_in_one_run_and_no_more() {
    let names = ["a", "b", "c", "d", "e"];
    let (fleet, dir) = (Fleet::new(&names), tempfile::tempdir().unwrap());
    let app = App::new(&fleet, dir.path());
    let film = app.add(app.shot, "film");
    for name in names {
        fleet.set(name, DOWN);
    }

    let events = app.run();

    assert_eq!(fleet.sent(), ["a", "b", "c"]);
    let used = fallbacks(&events);
    let tried = |fallback: &Fallback| fallback.tried.len();
    assert_eq!(used.iter().map(|f| tried(f)).collect::<Vec<_>>(), [1, 2]);
    let NodeOutcome::Failed {
        reason,
        failure,
        tried,
        missed,
    } = outcome(&events, film)
    else {
        panic!("expected a failure, got {events:#?}");
    };
    assert_eq!(*failure, Some(FailureKind::Unavailable));
    let tried: Vec<_> = tried.iter().map(|t| &*t.endpoint.0).collect();
    assert_eq!(tried, ["a", "b", "c"]);
    assert_eq!(*missed, []);
    for name in ["a (", "b (", "c ("] {
        assert!(reason.contains(name), "{reason}");
    }
    // The next Run starts afresh.
    fleet.set("a", Health::Up);
    assert_eq!(submitted(&app.run()), ["a"]);
}

/// A poll that fails says nothing of the Job, whatever its kind: it may still
/// be running, and another would be paid for beside it.
#[test]
fn a_job_that_can_not_be_asked_about_is_not_given_up_for_another() {
    let (fleet, dir) = (Fleet::new(&["a", "b"]), tempfile::tempdir().unwrap());
    let app = App::new(&fleet, dir.path());
    app.add(app.shot, "film");
    fleet.set("a", Health::Mute(FailureKind::OutOfMemory));

    let events = app.run();

    assert!(!succeeded(&events), "the Run has nothing to wait for");
    assert_eq!(fleet.sent(), ["a"]);
    assert_eq!(app.ledger(), [entry("a", "a", JobState::Submitted)]);
    // One that is merely out of reach for now is waited out.
    let app = App::new(&fleet, &dir.path().join("another"));
    app.add(app.shot, "film");
    fleet.set("a", Health::Mute(FailureKind::Unavailable));
    let run = app.start(app.shot);
    let waits = |event: &Event| {
        matches!(event, Event::JobUpdated { job, .. }
            if job.state == JobState::Submitted && job.error.is_some())
    };
    app.until(waits);
    fleet.set("a", Health::Up);
    assert!(succeeded(&app.until(|event| is_over(event, run))));
    assert_eq!(fleet.sent(), ["a", "a"]);
}

/// Waiting for its turn is what a Job does on a busy machine.
#[test]
fn a_busy_endpoint_is_waited_for() {
    let (fleet, dir) = (Fleet::new(&["a", "b"]), tempfile::tempdir().unwrap());
    let app = App::new(&fleet, dir.path());
    app.add(app.shot, "film");
    fleet.set("a", Health::Busy);
    let run = app.start(app.shot);
    app.until(|event| matches!(event, Event::NodeProgress { .. }));

    fleet.set("a", Health::Up);
    let events = app.until(|event| is_over(event, run));

    assert!(succeeded(&events));
    assert_eq!(fallbacks(&events), [] as [&Fallback; 0]);
    assert_eq!(fleet.sent(), ["a"]);
}

/// The second joins once the first has fallen back already.
#[test]
fn every_run_waiting_for_the_node_hears_of_the_fallback_and_one_job_serves_them() {
    let (fleet, dir) = (Fleet::new(&["a", "b"]), tempfile::tempdir().unwrap());
    let app = App::new(&fleet, dir.path());
    let other = app.new_shot();
    app.add(app.shot, "film");
    app.add(other, "film");
    fleet.set("a", DOWN);
    fleet.set("b", Health::Busy);

    let first = app.start(app.shot);
    app.until(|event| fell_back(event, first));
    let second = app.start(other);
    app.until(|event| fell_back(event, second));
    fleet.set("b", Health::Up);
    let mut over = BTreeSet::new();
    while over.len() < 2 {
        let events = app.until(|event| is_over(event, first) || is_over(event, second));
        assert!(succeeded(&events));
        assert_eq!(fallbacks(&events), [] as [&Fallback; 0], "said once");
        let Some(Event::RunFinished { run, .. }) = events.last() else {
            unreachable!("it is what ended them");
        };
        over.insert(*run);
    }

    assert_eq!(fleet.sent(), ["a", "b"]);
}

#[test]
fn a_run_cancelled_during_a_fallback_cancels_the_job_and_starts_afresh_the_next_time() {
    let names = ["a", "b", "c"];
    let (fleet, dir) = (Fleet::new(&names), tempfile::tempdir().unwrap());
    let app = App::new(&fleet, dir.path());
    app.add(app.shot, "film");
    fleet.set("a", DOWN);
    fleet.set("b", Health::Busy);
    let run = app.start(app.shot);
    app.until(|event| matches!(event, Event::JobSubmitted { endpoint, .. } if endpoint.0 == "b"));

    let project = app.project;
    app.send(Command::CancelRun { project, run });
    let is_cancelled = |event: &Event| matches!(event, Event::JobUpdated { job, .. } if job.state == JobState::Cancelled);
    let events = app.until(is_cancelled);

    assert_eq!(
        fallbacks(&events),
        [] as [&Fallback; 0],
        "it goes nowhere else"
    );
    let cancelled = [
        entry("a", "a", JobState::Failed),
        entry("a", "b", JobState::Cancelled),
    ];
    assert_eq!(app.ledger(), cancelled);
    fleet.set("a", Health::Up);
    let next = app.start(app.shot);
    let events = app.until(|event| is_over(event, next));
    assert!(succeeded(&events));
    assert_eq!(fleet.sent(), ["a", "b", "a"]);
}

/// The ledger alone has to say what the Job is for and why it is there.
#[test]
fn a_restart_during_a_fallback_picks_the_job_up_and_its_result_says_what_ran() {
    let (fleet, dir) = (Fleet::new(&["a", "b"]), tempfile::tempdir().unwrap());
    let app = App::new(&fleet, dir.path());
    let film = app.add(app.shot, "film");
    fleet.set("a", DOWN);
    fleet.set("b", Health::Busy);
    let run = app.start(app.shot);
    let before = app.until(|event| fell_back(event, run));
    app.until(|event| matches!(event, Event::JobSubmitted { endpoint, .. } if endpoint.0 == "b"));

    let app = app.restart(&fleet, dir.path());
    // It joins the Job, and hears why that isn't where it was to go.
    let run = app.start(app.shot);
    let heard = app.until(|event| fell_back(event, run));
    assert_eq!(fallbacks(&heard), fallbacks(&before));
    fleet.set("b", Health::Up);
    assert!(succeeded(&app.until(|event| is_over(event, run))));

    assert_eq!(fleet.sent(), ["a", "b"], "nothing was paid for twice");
    let job = app.jobs().remove(1);
    assert_eq!(job.fallback.as_ref(), Some(fallbacks(&before)[0]));
    assert_eq!(job.state, JobState::Succeeded);
    assert_eq!(outcome(&app.run(), film), &NodeOutcome::DiskHit);
    assert_eq!(
        app.compile(film).0,
        [],
        "it is the result of this very Node"
    );
}

/// A resumed Job that fails isn't the end for the Run that joined it: the
/// compiled Endpoint has not been tried in this one.
#[test]
fn a_run_that_joined_a_stand_ins_job_goes_back_to_the_compiled_endpoint() {
    let (fleet, dir) = (Fleet::new(&["a", "b"]), tempfile::tempdir().unwrap());
    let app = App::new(&fleet, dir.path());
    app.add(app.shot, "film");
    fleet.set("a", DOWN);
    fleet.set("b", Health::Busy);
    app.start(app.shot);
    app.until(|event| matches!(event, Event::JobSubmitted { endpoint, .. } if endpoint.0 == "b"));
    let app = app.restart(&fleet, dir.path());
    let run = app.start(app.shot);
    app.until(|event| fell_back(event, run));

    fleet.set("a", Health::Up);
    fleet.set("b", DOWN);
    let events = app.until(|event| is_over(event, run));

    assert!(succeeded(&events), "{events:#?}");
    assert_eq!(submitted(&events), ["a"]);
    assert_eq!(fallbacks(&events), [] as [&Fallback; 0]);
    assert_eq!(app.jobs()[2].fallback, None);
}

/// Free for whoever takes it, and no trap for whoever pins the Node to the
/// Endpoint they wanted all along, also for what was made from it.
#[test]
fn a_fallbacks_result_is_reused_until_a_pin_rules_it_out() {
    let (fleet, dir) = (Fleet::new(&["a", "b"]), tempfile::tempdir().unwrap());
    let app = App::new(&fleet, dir.path());
    let film = app.add(app.shot, "film");
    let sequel = app.sequel(film);
    fleet.set("a", DOWN);
    assert!(succeeded(&app.run()));
    assert_eq!(fleet.sent(), ["a", "b", "a", "b"]);

    // The outage is over.
    fleet.set("a", Health::Up);
    let (warnings, reuse) = app.compile(film);
    assert_eq!(warnings, [], "nothing would run again");
    assert_eq!(reuse.cached, [film, sequel]);
    let events = app.run();
    assert_eq!(outcome(&events, film), &NodeOutcome::DiskHit);
    assert_eq!(outcome(&events, sequel), &NodeOutcome::DiskHit);
    assert_eq!(fleet.sent().len(), 4);

    app.pin(film, Some("a"));
    let (warnings, reuse) = app.compile(film);
    let is_rerouted = |warning: &CompileWarning| matches!(warning, CompileWarning::Rerouted { last, .. } if last.0 == "b");
    assert!(warnings.iter().any(is_rerouted), "{warnings:?}");
    assert_eq!(reuse.cached, [], "the sequel was made from the other film");
    let events = app.run();
    assert_eq!(submitted(&events), ["a", "a"]);
    assert_eq!(app.compile(film).1.cached, [film, sequel]);
    // What the pinned Endpoint made serves an unpinned Node as well.
    app.pin(film, None);
    assert_eq!(app.compile(film).1.cached, [film, sequel]);
}

/// Nothing says at the start that the other Run's Job will fall back.
#[test]
fn a_pinned_node_that_joined_another_runs_job_makes_its_own_after_a_fallback() {
    let (fleet, dir) = (Fleet::new(&["a", "b"]), tempfile::tempdir().unwrap());
    let app = App::new(&fleet, dir.path());
    let film = app.add(app.shot, "film");
    let other = app.new_shot();
    app.add(other, "film");
    app.pin(film, Some("a"));
    fleet.set("a", Health::Busy);
    fleet.set("b", Health::Busy);
    let unpinned = app.start(other);
    app.until(|event| matches!(event, Event::JobSubmitted { .. }));
    let pinned = app.start(app.shot);
    // Its first news is of the Job it joined.
    app.until(|event| matches!(event, Event::NodeProgress { run, .. } if *run == pinned));

    fleet.set("a", DOWN);
    app.until(|event| fell_back(event, unpinned));
    fleet.set("a", Health::Up);
    fleet.set("b", Health::Up);
    let events = app.until(|event| is_over(event, pinned));

    assert!(succeeded(&events), "{events:#?}");
    assert_eq!(fleet.sent(), ["a", "b", "a"]);
}

/// The Run asked nothing when it started: it was to go to an Endpoint that
/// has all it needs.
#[test]
fn a_stand_in_whose_weights_are_missing_names_them_and_is_used_once_somebody_agrees() {
    let (fleet, dir) = (Fleet::new(&["a", "b"]), tempfile::tempdir().unwrap());
    let shelf = Shelf::of("b");
    let app = App::with_weights(&fleet, &shelf, dir.path());
    let film = app.add(app.shot, "film");
    fleet.set("a", DOWN);

    let events = app.run();

    assert_eq!(fleet.sent(), ["a"]);
    let NodeOutcome::Failed { missed, .. } = outcome(&events, film) else {
        panic!("expected a failure, got {events:#?}");
    };
    let [missed] = &missed[..] else {
        panic!("expected one Endpoint it could have gone to, got {missed:#?}");
    };
    assert_eq!(missed.endpoint.0, "b");
    let WhyMissed::NeedsAcceptance { needs, .. } = &missed.why else {
        panic!("expected an agreement to be missing, got {missed:#?}");
    };
    assert_eq!(*needs, shelf.needs());
    let gap = shelf.consent_gap(&shelf.manifest);
    assert!(gap.download && !gap.licences.is_empty(), "nobody agreed");

    let run = app.start_agreeing(app.shot, needs);
    let events = app.until(|event| is_over(event, run));

    assert!(succeeded(&events), "{events:#?}");
    assert_eq!(submitted(&events), ["a", "b"]);
    assert!(
        shelf.consent_gap(&shelf.manifest).is_closed(),
        "its Job downloads only what the store knows was agreed to"
    );
}

/// The user agreed to a download, and to no other bill.
#[test]
fn a_failed_download_sends_nothing_to_a_paid_endpoint() {
    let (fleet, dir) = (Fleet::new(&["a", "b"]), tempfile::tempdir().unwrap());
    let shelf = Shelf::of("a");
    let app = App::with_weights(&fleet, &shelf, dir.path());
    let film = app.add(app.shot, "film");
    fleet.set("a", Health::Fails(FailureKind::NotDownloaded));

    let run = app.start_agreeing(app.shot, &shelf.needs());
    let events = app.until(|event| is_over(event, run));

    assert_eq!(fleet.sent(), ["a"]);
    let NodeOutcome::Failed {
        failure,
        tried,
        missed,
        ..
    } = outcome(&events, film)
    else {
        panic!("expected a failure, got {events:#?}");
    };
    assert_eq!(*failure, Some(FailureKind::NotDownloaded));
    assert!(tried.is_empty() && missed.is_empty(), "{events:#?}");
}

/// Two Jobs that each hold a slot while they wait for the other's Provider
/// would wait for ever.
#[test]
fn a_stand_in_waits_for_a_slot_of_its_own_provider_and_holds_none_of_the_first() {
    let (fleet, dir) = (Fleet::new(&["a", "b"]), tempfile::tempdir().unwrap());
    let app = App::with_two_providers(&fleet, 1, dir.path());
    app.add(app.shot, "film");
    fleet.set("a", DOWN);
    fleet.set("b", Health::Busy);
    let ahead = app.start_another("b");
    app.until(|event| is_sent(event, ahead));

    let run = app.start(app.shot);
    let events = app.until(|event| waits(event, run));

    assert_eq!(submitted(&events), ["a"], "it was tried first");
    assert_eq!(
        fallbacks(&events),
        [] as [&Fallback; 0],
        "nothing went there yet"
    );
    assert_eq!(app.ledger().len(), 2, "nothing knows of a Job that waits");
    // Whoever is next at the first Provider needn't wait for that.
    fleet.set("a", Health::Up);
    let next = app.start_another("a");
    let events = app.until(|event| is_over(event, next));
    assert!(succeeded(&events), "{events:#?}");
    assert!(
        !events.iter().any(|event| waits(event, next)),
        "{events:#?}"
    );
    assert_eq!(fleet.sent(), ["b", "a", "a"]);

    fleet.set("b", Health::Up);
    let events = app.until(|event| is_over(event, run));

    assert!(succeeded(&events), "{events:#?}");
    assert_eq!(fallbacks(&events).len(), 1);
    assert_eq!(fleet.sent(), ["b", "a", "a", "b"]);
}

#[test]
fn a_job_turned_away_to_the_end_falls_back_and_only_that_provider_is_left_alone() {
    let (fleet, dir) = (Fleet::new(&["a", "b"]), tempfile::tempdir().unwrap());
    let app = App::with_two_providers(&fleet, 2, dir.path());
    app.add(app.shot, "film");
    fleet.set("a", Health::Full);
    fleet.set("b", Health::Busy);
    let started = Instant::now();

    let run = app.start(app.shot);
    let events = app.until(|event| is_sent(event, run));

    let [fallback] = fallbacks(&events)[..] else {
        panic!("expected one fallback, got {events:#?}");
    };
    let [tried] = &fallback.tried[..] else {
        panic!("expected one try, got {fallback:#?}");
    };
    assert_eq!(tried.error.kind, Some(FailureKind::Overloaded));
    assert_eq!(fleet.sent(), ["a", "a", "a", "a", "b"]);
    // The other Provider runs as many as before, and at once.
    let beside = app.start_another("b");
    let events = app.until(|event| is_sent(event, beside));
    assert!(
        !events.iter().any(|event| waits(event, beside)),
        "{events:#?}"
    );
    assert!(started.elapsed() < Duration::from_secs(45), "nobody waited");
    // The first one asked for a minute.
    fleet.set("a", Health::Up);
    let later = app.start_another("a");
    app.until(|event| waits(event, later));
    assert_eq!(fleet.sent().len(), 6);
}

/// The Job it finds as it waits is the one an earlier Run fell back to, and
/// this one was pinned since.
#[test]
fn a_node_that_waits_for_a_slot_joins_no_job_that_its_pin_rules_out() {
    let (fleet, dir) = (Fleet::new(&["a", "b"]), tempfile::tempdir().unwrap());
    let app = App::with_two_providers(&fleet, 1, dir.path());
    let film = app.add(app.shot, "film");
    fleet.set("a", DOWN);
    fleet.set("b", Health::Busy);
    let run = app.start(app.shot);
    app.until(|event| fell_back(event, run));
    app.until(|event| is_sent(event, run));
    let app = app.restart_as(|| App::engine_of_two(&fleet, dir.path()));
    fleet.set("a", Health::Busy);
    let ahead = app.start_another("a");
    app.until(|event| is_sent(event, ahead));

    app.pin(film, Some("a"));
    let run = app.start(app.shot);
    app.until(|event| waits(event, run));
    fleet.set("b", Health::Up);
    app.until(|event| {
        matches!(event, Event::JobUpdated { job, .. }
            if job.ran_on.0 == "b" && job.state == JobState::Succeeded)
    });
    fleet.set("a", Health::Up);
    let events = app.until(|event| is_over(event, run));

    assert!(succeeded(&events), "{events:#?}");
    assert_eq!(fallbacks(&events), [] as [&Fallback; 0]);
    assert_eq!(fleet.sent(), ["a", "b", "a", "a"], "it made its own");
}
