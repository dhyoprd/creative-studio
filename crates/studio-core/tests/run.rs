//! Runs through the engine's public API, with fake Node types and a fake
//! Provider injected as the composition root would inject real ones.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use studio_core::api::{Command, Event, NodeOutcome, Reply, Request, RunOutcome};
use studio_core::{
    CancelOutcome, Capability, CostClass, EditRate, EndpointDescriptor, Engine, Error, Estimate,
    ExecCtx, ExecError, Executor, Format, FrameRequest, FrameStream, JobHandle, JobId, JobNode,
    JobOutput, JobRequest, JobStatus, JobWorkspace, MediaError, MediaReader, MediaSpec, NodeId,
    NodeRegistry, NodeTypeDescriptor, NodeTypeId, NodeVersion, PortDecl, PortRef, PortType,
    ProjectId, Provider, ProviderError, ProviderFuture, ProviderId, ProviderRegistry, Rational,
    Reuse, RunId, Services, ShotId, Usd, Value, Values, VideoSpec, Workers,
};

/// A Provider whose Jobs run until their gate opens.
struct Gated {
    open: Arc<AtomicBool>,
    /// How many Jobs were submitted.
    jobs: Arc<AtomicUsize>,
}

impl Provider for Gated {
    fn id(&self) -> ProviderId {
        ProviderId("gated".to_owned())
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        vec![EndpointDescriptor {
            local: true,
            est_cost_usd: 0.5,
            quality: 0.5,
            ..EndpointDescriptor::new(
                "gated/text-to-video",
                "gated",
                "gated",
                "gated-1",
                &[Capability::TextToVideo],
            )
        }]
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
        self.jobs.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { Ok(JobHandle::new(JobId("gated-1".to_owned()), ())) })
    }

    fn poll<'a>(
        &'a self,
        _: &'a JobHandle,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobStatus, ProviderError>> {
        Box::pin(async move {
            if !self.open.load(Ordering::SeqCst) {
                return Ok(JobStatus::Running { progress: 0.0 });
            }
            let output = workspace.dir.join("out.bin");
            std::fs::write(&output, b"video").unwrap();
            Ok(JobStatus::Succeeded {
                outputs: vec![JobOutput::File(output)],
            })
        })
    }

    fn cancel<'a>(
        &'a self,
        _: &'a JobHandle,
    ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>> {
        Box::pin(async { Ok(CancelOutcome::NotHonoured) })
    }
}

/// A reader that probes every file as a one-frame video.
struct AnyVideo;

impl MediaReader for AnyVideo {
    fn probe(&self, _: &Path) -> Result<MediaSpec, MediaError> {
        Ok(MediaSpec::Video(VideoSpec {
            width: 2,
            height: 2,
            codec: "fake".to_owned(),
            frame_rate: Rational::whole(24),
            frames: 1,
            duration: Rational::new(1, 24).unwrap(),
            sound: None,
        }))
    }

    fn open(&self, _: &Path, _: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
        Err(MediaError::Unsupported {
            reason: "fake".to_owned(),
        })
    }
}

/// A CPU Node that outputs text at once.
struct Quick;

impl Executor for Quick {
    fn execute(&self, _: &ExecCtx<'_>, _: &Values) -> Result<Values, ExecError> {
        Ok(Values::from([(
            "text".to_owned(),
            Value::Text("done".to_owned()),
        )]))
    }
}

/// A CPU Node that says what its optional `text` input held.
struct Told;

impl Executor for Told {
    fn execute(&self, _: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        Ok(Values::from([(
            "text".to_owned(),
            Value::Text(what_came(inputs)),
        )]))
    }
}

/// What the optional `text` input held, in words.
fn what_came(inputs: &Values) -> String {
    match inputs.get("text") {
        Some(Value::Text(text)) => format!("told {text:?}"),
        Some(other) => format!("told {other:?}"),
        None => "told nothing".to_owned(),
    }
}

/// What a test sees of, and does to, the engine's fake executors and Jobs.
#[derive(Clone, Default)]
struct Probe {
    /// Opens the gate that Jobs and the `patient` Node wait on.
    gate: Arc<AtomicBool>,
    jobs: Arc<AtomicUsize>,
    started: Arc<AtomicUsize>,
    /// How many `patient` executors stopped because they were cancelled.
    stopped: Arc<AtomicUsize>,
    /// The prompt of each Job of a `told_job` Node.
    prompts: Arc<Mutex<Vec<String>>>,
}

/// A CPU Node that runs until the gate opens. Cancelled, it stops and hands
/// back half a result, as a careless executor might.
struct Patient(Probe);

impl Executor for Patient {
    fn execute(&self, ctx: &ExecCtx<'_>, _: &Values) -> Result<Values, ExecError> {
        self.0.started.fetch_add(1, Ordering::SeqCst);
        let mut text = "done";
        while !self.0.gate.load(Ordering::SeqCst) {
            if ctx.is_cancelled() {
                self.0.stopped.fetch_add(1, Ordering::SeqCst);
                text = "half";
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(Values::from([(
            "text".to_owned(),
            Value::Text(text.to_owned()),
        )]))
    }
}

/// Waits until `condition` holds, failing after ten seconds.
fn until(what: &str, condition: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(std::time::Instant::now() < deadline, "never {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn descriptor(id: &str, output: PortType, capability: Option<Capability>) -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(id),
        version: NodeVersion::Native(1),
        inputs: Vec::new(),
        outputs: vec![PortDecl::new(
            if capability.is_some() {
                "video"
            } else {
                "text"
            },
            output,
        )],
        params: BTreeMap::new(),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: if capability.is_some() {
            CostClass::Expensive
        } else {
            CostClass::Cheap
        },
        capability,
    }
}

fn text_to_video(prompt: &str, seed: u64) -> JobRequest {
    JobRequest::TextToVideo {
        audio: None,
        controls: Vec::new(),
        characters: Vec::new(),
        prompt: prompt.to_owned(),
        duration: Rational::whole(1),
        frame_size: Format::new(2, 2).unwrap(),
        resolution: None,
        rate: EditRate::new(24, 1).unwrap(),
        camera: None,
        seed,
    }
}

/// An engine with two CPU workers and one Job-wait worker, a `slow` Node
/// type whose Jobs wait on the gate, a `quick` CPU Node type and a
/// `patient` one that also waits on the gate.
fn engine(cache: &Path, probe: &Probe) -> Engine {
    let mut node_types = NodeRegistry::default();
    let slow = JobNode::new(
        |ctx: &ExecCtx<'_>, _: &Values| Ok(text_to_video("slow", ctx.node.seed)),
        &["video"],
    );
    node_types
        .register(
            descriptor("slow", PortType::Video, Some(Capability::TextToVideo)),
            Arc::new(slow),
        )
        .unwrap();
    node_types
        .register(descriptor("quick", PortType::Text, None), Arc::new(Quick))
        .unwrap();
    // Expensive, so a cached result of it would reach the disk cache.
    let patient = NodeTypeDescriptor {
        cost: CostClass::Expensive,
        ..descriptor("patient", PortType::Text, None)
    };
    node_types
        .register(patient, Arc::new(Patient(probe.clone())))
        .unwrap();
    let told = NodeTypeDescriptor {
        inputs: vec![PortDecl::optional("text", PortType::Text)],
        ..descriptor("told", PortType::Text, None)
    };
    node_types.register(told, Arc::new(Told)).unwrap();
    let told_job = NodeTypeDescriptor {
        inputs: vec![PortDecl::optional("text", PortType::Text)],
        ..descriptor("told_job", PortType::Video, Some(Capability::TextToVideo))
    };
    let prompts = probe.prompts.clone();
    let request = move |ctx: &ExecCtx<'_>, inputs: &Values| {
        prompts.lock().unwrap().push(what_came(inputs));
        Ok(text_to_video(&what_came(inputs), ctx.node.seed))
    };
    node_types
        .register(told_job, Arc::new(JobNode::new(request, &["video"])))
        .unwrap();
    let services = Services {
        node_types: Arc::new(node_types),
        providers: Arc::new(ProviderRegistry::new(vec![Arc::new(Gated {
            open: probe.gate.clone(),
            jobs: probe.jobs.clone(),
        })])),
        media_reader: Arc::new(AnyVideo),
        workers: Workers {
            cpu: 2,
            job_waits: 1,
        },
        ..Services::bare(cache.to_owned())
    };
    Engine::new(services)
}

fn send(engine: &Engine, command: Command) -> Reply {
    engine.request(Request::new(command)).unwrap()
}

/// A project with one Shot holding a Node of each type in `types`, in order.
fn shot_with(engine: &Engine, dir: &Path, types: &[&str]) -> (ProjectId, ShotId, Vec<NodeId>) {
    let Reply::Opened { project, .. } = send(
        engine,
        Command::CreateProject {
            path: dir.to_owned(),
            name: "Pilot".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(2, 2).unwrap(),
        },
    ) else {
        panic!("expected Opened");
    };
    let Reply::ShotCreated { shot, .. } = send(
        engine,
        Command::CreateShot {
            project,
            name: "Lighthouse".to_owned(),
            scene: None,
            index: None,
        },
    ) else {
        panic!("expected ShotCreated");
    };
    let nodes = types
        .iter()
        .map(|node_type| {
            let reply = send(
                engine,
                Command::AddNode {
                    project,
                    owner: shot.into(),
                    node_type: NodeTypeId::new(node_type),
                    params: BTreeMap::new(),
                },
            );
            let Reply::NodeAdded { node, .. } = reply else {
                panic!("expected NodeAdded, got {reply:?}");
            };
            node
        })
        .collect();
    (project, shot, nodes)
}

/// Waits for the next event matching `wanted`, failing after `timeout`.
fn wait_for(events: &Receiver<Event>, timeout: Duration, wanted: impl Fn(&Event) -> bool) -> Event {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match events.recv_timeout(left) {
            Ok(event) if wanted(&event) => return event,
            Ok(_) => {}
            Err(_) => panic!("no matching event within {timeout:?}"),
        }
    }
}

#[test]
fn a_slow_job_does_not_block_cpu_executors() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let probe = Probe::default();
    let engine = engine(cache.path(), &probe);
    // The slow Node is first, so it is dispatched first.
    let (project, shot, nodes) = shot_with(&engine, dir.path(), &["slow", "quick"]);
    let (slow, quick) = (nodes[0], nodes[1]);
    let events = engine.subscribe();

    let Reply::RunStarted { run } = send(
        &engine,
        Command::Run {
            project,
            owner: shot.into(),
            targets: None,
            acceptance: None,
        },
    ) else {
        panic!("expected RunStarted");
    };

    // The quick Node finishes while the slow Node's Job is still running,
    // whichever of the two happens first.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let (mut submitted, mut quick_done) = (false, false);
    while !(submitted && quick_done) {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let event = events
            .recv_timeout(left)
            .expect("the quick Node and the slow Job's submission within 10s");
        match event {
            Event::JobSubmitted { node, .. } if node == slow => submitted = true,
            Event::NodeFinished {
                node,
                outcome: NodeOutcome::Executed,
                ..
            } if node == quick => quick_done = true,
            Event::NodeFinished { node, .. } if node == slow => {
                panic!("the gated Job finished before its gate opened")
            }
            _ => {}
        }
    }
    probe.gate.store(true, Ordering::SeqCst);
    let finished = wait_for(
        &events,
        Duration::from_secs(10),
        |event| matches!(event, Event::RunFinished { run: r, .. } if *r == run),
    );
    assert!(
        matches!(
            finished,
            Event::RunFinished {
                outcome: RunOutcome::Succeeded,
                ..
            }
        ),
        "{finished:?}"
    );
}

#[test]
fn a_node_is_told_nothing_on_an_optional_input_that_is_not_connected() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let probe = Probe::default();
    probe.gate.store(true, Ordering::SeqCst);
    let engine = engine(cache.path(), &probe);
    // The first Job says what the `told` Node was told, the second what it
    // was told itself.
    let types = ["told", "told_job", "told_job"];
    let (project, shot, nodes) = shot_with(&engine, dir.path(), &types);
    send(
        &engine,
        Command::Connect {
            project,
            owner: shot.into(),
            from: PortRef::new(nodes[0], "text"),
            to: PortRef::new(nodes[1], "text"),
        },
    );
    let events = engine.subscribe();

    let run = start(&engine, project, shot);

    assert_eq!(outcome(&to_end(&events, run)), RunOutcome::Succeeded);
    let mut prompts = probe.prompts.lock().unwrap().clone();
    prompts.sort();
    let expected = [r#"told "told nothing""#, "told nothing"];
    assert_eq!(prompts, expected);
}

#[test]
fn run_ids_are_distinct_within_a_session() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let probe = Probe::default();
    probe.gate.store(true, Ordering::SeqCst);
    let engine = engine(cache.path(), &probe);
    let (project, shot, _) = shot_with(&engine, dir.path(), &["quick"]);
    let events = engine.subscribe();

    let runs: Vec<RunId> = (0..2)
        .map(|_| {
            match send(
                &engine,
                Command::Run {
                    project,
                    owner: shot.into(),
                    targets: None,
                    acceptance: None,
                },
            ) {
                Reply::RunStarted { run } => {
                    wait_for(
                        &events,
                        Duration::from_secs(10),
                        |event| matches!(event, Event::RunFinished { run: r, .. } if *r == run),
                    );
                    run
                }
                other => panic!("expected RunStarted, got {other:?}"),
            }
        })
        .collect();

    assert_ne!(runs[0], runs[1]);
}

#[test]
fn closing_a_project_does_not_wait_for_its_runs_and_a_late_take_is_refused() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let probe = Probe::default();
    let engine = engine(cache.path(), &probe);
    let (project, shot, nodes) = shot_with(&engine, dir.path(), &["slow"]);
    send(
        &engine,
        Command::SetOutputNode {
            project,
            owner: shot.into(),
            node: nodes[0],
            output: true,
        },
    );
    let events = engine.subscribe();
    let Reply::RunStarted { run } = send(
        &engine,
        Command::Run {
            project,
            owner: shot.into(),
            targets: None,
            acceptance: None,
        },
    ) else {
        panic!("expected RunStarted");
    };
    wait_for(&events, Duration::from_secs(10), |event| {
        matches!(event, Event::JobSubmitted { .. })
    });

    // Returns while the Run still waits on its Job.
    send(&engine, Command::CloseProject { project });
    probe.gate.store(true, Ordering::SeqCst);

    let finished = wait_for(
        &events,
        Duration::from_secs(10),
        |event| matches!(event, Event::RunFinished { run: r, .. } if *r == run),
    );
    assert!(
        matches!(
            finished,
            Event::RunFinished {
                outcome: RunOutcome::Failed { .. },
                take: None,
                ..
            }
        ),
        "{finished:?}"
    );
}

fn start(engine: &Engine, project: ProjectId, shot: ShotId) -> RunId {
    match send(
        engine,
        Command::Run {
            project,
            owner: shot.into(),
            targets: None,
            acceptance: None,
        },
    ) {
        Reply::RunStarted { run } => run,
        other => panic!("expected RunStarted, got {other:?}"),
    }
}

fn cancel(engine: &Engine, project: ProjectId, run: RunId) -> Result<Reply, Error> {
    engine.request(Request::new(Command::CancelRun { project, run }))
}

/// Every event up to `run` finishing.
fn to_end(events: &Receiver<Event>, run: RunId) -> Vec<Event> {
    let mut seen = Vec::new();
    loop {
        let event = events
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("the Run never finished; saw {seen:#?}"));
        let done = matches!(&event, Event::RunFinished { run: r, .. } if *r == run);
        seen.push(event);
        if done {
            return seen;
        }
    }
}

fn outcome(events: &[Event]) -> RunOutcome {
    match events.last() {
        Some(Event::RunFinished { outcome, .. }) => outcome.clone(),
        other => panic!("expected RunFinished, got {other:?}"),
    }
}

fn node_outcome(events: &[Event], wanted: NodeId) -> Option<NodeOutcome> {
    events.iter().find_map(|event| match event {
        Event::NodeFinished { node, outcome, .. } if *node == wanted => Some(outcome.clone()),
        _ => None,
    })
}

#[test]
fn cancelling_a_run_stops_its_executors_and_never_caches_what_they_return() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let probe = Probe::default();
    let engine = engine(cache.path(), &probe);
    let (project, shot, nodes) = shot_with(&engine, dir.path(), &["patient"]);
    let events = engine.subscribe();
    let run = start(&engine, project, shot);
    until("started", || probe.started.load(Ordering::SeqCst) == 1);

    cancel(&engine, project, run).unwrap();

    assert_eq!(outcome(&to_end(&events, run)), RunOutcome::Cancelled);
    until("stopped", || probe.stopped.load(Ordering::SeqCst) == 1);
    probe.gate.store(true, Ordering::SeqCst);
    let next = start(&engine, project, shot);
    let seen = to_end(&events, next);
    assert_eq!(node_outcome(&seen, nodes[0]), Some(NodeOutcome::Executed));
    assert_eq!(probe.started.load(Ordering::SeqCst), 2);
}

#[test]
fn cancelling_a_run_submits_no_job_that_was_still_waiting_its_turn() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let probe = Probe::default();
    // One Job-wait worker, so the second Job waits for the first.
    let engine = engine(cache.path(), &probe);
    let (project, shot, nodes) = shot_with(&engine, dir.path(), &["slow", "slow"]);
    // A seed of its own, or the two would share one Job.
    send(
        &engine,
        Command::Reroll {
            project,
            owner: shot.into(),
            node: nodes[1],
        },
    );
    let events = engine.subscribe();
    let run = start(&engine, project, shot);
    wait_for(&events, Duration::from_secs(10), |event| {
        matches!(event, Event::JobSubmitted { .. })
    });

    cancel(&engine, project, run).unwrap();
    assert_eq!(outcome(&to_end(&events, run)), RunOutcome::Cancelled);

    let next = start(&engine, project, shot);
    wait_for(
        &events,
        Duration::from_secs(10),
        |event| matches!(event, Event::JobSubmitted { run, .. } if *run == next),
    );
    probe.gate.store(true, Ordering::SeqCst);
    assert_eq!(outcome(&to_end(&events, next)), RunOutcome::Succeeded);
    // The cancelled Run submitted only its first Job. That one was given up,
    // so the next Run submitted both of its own.
    assert_eq!(probe.jobs.load(Ordering::SeqCst), 3);
}

#[test]
fn cancelling_one_of_two_runs_leaves_their_shared_execution_running_for_the_other() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let probe = Probe::default();
    let engine = engine(cache.path(), &probe);
    let (project, shot, nodes) = shot_with(&engine, dir.path(), &["patient", "quick"]);
    let events = engine.subscribe();
    let first = start(&engine, project, shot);
    until("started", || probe.started.load(Ordering::SeqCst) == 1);
    let second = start(&engine, project, shot);
    // Nodes start in order, so once the second Run is past `quick` it
    // listens to `patient` too.
    let mut seen = vec![wait_for(
        &events,
        Duration::from_secs(10),
        |event| matches!(event, Event::NodeFinished { run, .. } if *run == second),
    )];

    cancel(&engine, project, first).unwrap();
    to_end(&events, first);
    probe.gate.store(true, Ordering::SeqCst);
    seen.extend(to_end(&events, second));

    assert_eq!(outcome(&seen), RunOutcome::Succeeded);
    assert_eq!(probe.stopped.load(Ordering::SeqCst), 0);
    assert_eq!(probe.started.load(Ordering::SeqCst), 1);
    assert!(
        seen.iter().any(|event| matches!(
            event,
            Event::NodeFinished { run, node, .. } if *run == second && *node == nodes[0]
        )),
        "{seen:#?}"
    );
}

#[test]
fn only_a_run_in_progress_of_the_project_can_be_cancelled() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let probe = Probe::default();
    let engine = engine(cache.path(), &probe);
    let (project, shot, _) = shot_with(&engine, dir.path(), &["patient"]);
    let not_running = |run| Err(Error::RunNotRunning { run });
    assert_eq!(cancel(&engine, project, RunId(7)), not_running(RunId(7)));
    let events = engine.subscribe();
    let run = start(&engine, project, shot);

    assert_eq!(cancel(&engine, ProjectId(99), run), not_running(run));
    let revision = studio_core::Revision::INITIAL;
    let expecting = Request::new(Command::CancelRun { project, run }).expecting(revision);
    assert!(matches!(
        engine.request(expecting),
        Err(Error::InvalidRequest { .. })
    ));
    probe.gate.store(true, Ordering::SeqCst);
    assert_eq!(outcome(&to_end(&events, run)), RunOutcome::Succeeded);
    assert_eq!(cancel(&engine, project, run), not_running(run));
}

#[test]
fn editor_metadata_never_re_bills_a_run_after_it_hits_the_cache_on_every_node() {
    use studio_core::api::NodeEditorUpdate;
    use studio_core::{EditorPosition, NodeEditor};

    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let probe = Probe::default();
    probe.gate.store(true, Ordering::SeqCst);
    let engine = engine(cache.path(), &probe);
    let (project, shot, nodes) = shot_with(&engine, dir.path(), &["slow", "quick", "patient"]);
    send(
        &engine,
        Command::SetOutputNode {
            project,
            owner: shot.into(),
            node: nodes[0],
            output: true,
        },
    );
    let events = engine.subscribe();
    let first = start(&engine, project, shot);
    let first_run = to_end(&events, first);
    assert_eq!(outcome(&first_run), RunOutcome::Succeeded);
    assert_eq!(probe.jobs.load(Ordering::SeqCst), 1, "the first Run paid");

    send(
        &engine,
        Command::SetNodeEditor {
            project,
            owner: shot.into(),
            nodes: nodes
                .iter()
                .enumerate()
                .map(|(i, node)| NodeEditorUpdate {
                    node: *node,
                    editor: NodeEditor {
                        position: EditorPosition {
                            x: 1000 + i as i32,
                            y: -40,
                        },
                        collapsed: true,
                        comment: Some("tidied".to_owned()),
                    },
                })
                .collect(),
        },
    );
    let second = start(&engine, project, shot);
    let second_run = to_end(&events, second);

    assert_eq!(outcome(&second_run), RunOutcome::Succeeded);
    for node in &nodes {
        assert!(
            matches!(
                node_outcome(&second_run, *node),
                Some(NodeOutcome::MemoryHit | NodeOutcome::DiskHit)
            ),
            "{node} was not a cache hit: {:?}",
            node_outcome(&second_run, *node)
        );
    }
    assert!(
        !second_run
            .iter()
            .any(|event| matches!(event, Event::JobSubmitted { .. })),
        "a Job was submitted"
    );
    assert_eq!(
        probe.jobs.load(Ordering::SeqCst),
        1,
        "nothing was paid again"
    );
}

/// What a Run of the Shot would find made or being made, and newly cost.
fn reuse(engine: &Engine, project: ProjectId, shot: ShotId) -> Reuse {
    match send(
        engine,
        Command::Compile {
            project,
            owner: shot.into(),
        },
    ) {
        Reply::Compiled { reuse, .. } => reuse,
        other => panic!("expected Compiled, got {other:?}"),
    }
}

/// Another Run would join the Job, so it is not paid for again; and once it
/// is done, its result is cached.
#[test]
fn a_job_in_flight_is_left_out_of_the_new_cost() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let probe = Probe::default();
    let engine = engine(cache.path(), &probe);
    let (project, shot, nodes) = shot_with(&engine, dir.path(), &["slow"]);
    let events = engine.subscribe();
    let half_a_dollar = Estimate::exactly(Usd::from_cents(50));
    let nothing = Estimate::exactly(Usd::ZERO);

    let before = reuse(&engine, project, shot);
    assert_eq!(
        (&before.in_flight, before.new_cost),
        (&vec![], half_a_dollar)
    );

    let targets = None;
    send(
        &engine,
        Command::Run {
            project,
            owner: shot.into(),
            targets,
            acceptance: None,
        },
    );
    wait_for(&events, Duration::from_secs(10), |event| {
        matches!(event, Event::JobSubmitted { .. })
    });
    let during = reuse(&engine, project, shot);
    assert_eq!((&during.in_flight, during.new_cost), (&nodes, nothing));

    probe.gate.store(true, Ordering::SeqCst);
    wait_for(&events, Duration::from_secs(10), |event| {
        matches!(event, Event::RunFinished { .. })
    });
    let after = reuse(&engine, project, shot);
    assert_eq!((&after.cached, after.new_cost), (&nodes, nothing));
    assert!(after.in_flight.is_empty());
}
