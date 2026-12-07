//! Runs through the engine's public API, with fake Node types and a fake
//! Provider injected as the composition root would inject real ones.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use studio_core::api::{Command, Event, NodeOutcome, Reply, Request, RunOutcome};
use studio_core::{
    Capability, CostClass, EditRate, EndpointDescriptor, EndpointId, Engine, ExecCtx, ExecError,
    Executor, Format, FrameRequest, FrameStream, JobId, JobNode, JobRequest, JobStatus,
    JobWorkspace, MediaError, MediaReader, MediaSpec, ModelId, NodeId, NodeRegistry,
    NodeTypeDescriptor, NodeTypeId, NodeVersion, PortDecl, PortType, ProjectId, Provider,
    ProviderError, ProviderFuture, ProviderId, ProviderRegistry, Rational, RunId, Services, ShotId,
    Value, Values, VideoSpec, Workers,
};

/// A Provider whose Jobs run until their gate opens.
struct Gated {
    open: Arc<AtomicBool>,
}

impl Provider for Gated {
    fn id(&self) -> ProviderId {
        ProviderId("gated".to_owned())
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        vec![EndpointDescriptor {
            id: EndpointId("gated/text-to-video".to_owned()),
            provider: self.id(),
            model: ModelId("gated".to_owned()),
            model_hash: "gated-1".to_owned(),
            capabilities: vec![Capability::TextToVideo],
            local: true,
            est_cost_usd: 0.5,
            quality: 0.5,
        }]
    }

    fn submit<'a>(
        &'a self,
        _: &'a EndpointDescriptor,
        _: &'a JobRequest,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobId, ProviderError>> {
        let dir = workspace.dir.clone();
        Box::pin(async move { Ok(JobId(dir.to_string_lossy().into_owned())) })
    }

    fn poll<'a>(&'a self, job: &'a JobId) -> ProviderFuture<'a, Result<JobStatus, ProviderError>> {
        Box::pin(async move {
            if !self.open.load(Ordering::SeqCst) {
                return Ok(JobStatus::Running { progress: 0.0 });
            }
            let output = Path::new(&job.0).join("out.bin");
            std::fs::write(&output, b"video").unwrap();
            Ok(JobStatus::Succeeded {
                outputs: vec![output],
            })
        })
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

fn descriptor(id: &str, output: PortType, capability: Option<Capability>) -> NodeTypeDescriptor {
    NodeTypeDescriptor {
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
        cost: if capability.is_some() {
            CostClass::Expensive
        } else {
            CostClass::Cheap
        },
        capability,
    }
}

/// An engine with one CPU worker and one Job-wait worker, a `slow` Node
/// type whose Jobs wait on `gate`, and a `quick` CPU Node type.
fn engine(cache: &Path, gate: Arc<AtomicBool>) -> Engine {
    let mut node_types = NodeRegistry::default();
    let slow = JobNode::new(
        |ctx: &ExecCtx<'_>, _: &Values| {
            Ok(JobRequest::TextToVideo {
                prompt: "slow".to_owned(),
                duration: Rational::whole(1),
                frame_size: Format::new(2, 2).unwrap(),
                rate: EditRate::new(24, 1).unwrap(),
                seed: ctx.node.seed,
            })
        },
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
    let services = Services {
        node_types: Arc::new(node_types),
        providers: Arc::new(ProviderRegistry::new(vec![Arc::new(Gated { open: gate })])),
        media_reader: Arc::new(AnyVideo),
        workers: Workers {
            cpu: 1,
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
                    shot,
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
    let gate = Arc::new(AtomicBool::new(false));
    let engine = engine(cache.path(), gate.clone());
    // The slow Node is first, so it is dispatched first.
    let (project, shot, nodes) = shot_with(&engine, dir.path(), &["slow", "quick"]);
    let (slow, quick) = (nodes[0], nodes[1]);
    let events = engine.subscribe();

    let Reply::RunStarted { run } = send(&engine, Command::Run { project, shot }) else {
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
    gate.store(true, Ordering::SeqCst);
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
fn run_ids_are_distinct_within_a_session() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let engine = engine(cache.path(), Arc::new(AtomicBool::new(true)));
    let (project, shot, _) = shot_with(&engine, dir.path(), &["quick"]);
    let events = engine.subscribe();

    let runs: Vec<RunId> = (0..2)
        .map(|_| match send(&engine, Command::Run { project, shot }) {
            Reply::RunStarted { run } => {
                wait_for(
                    &events,
                    Duration::from_secs(10),
                    |event| matches!(event, Event::RunFinished { run: r, .. } if *r == run),
                );
                run
            }
            other => panic!("expected RunStarted, got {other:?}"),
        })
        .collect();

    assert_ne!(runs[0], runs[1]);
}

#[test]
fn closing_a_project_does_not_wait_for_its_runs_and_a_late_take_is_refused() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let gate = Arc::new(AtomicBool::new(false));
    let engine = engine(cache.path(), gate.clone());
    let (project, shot, nodes) = shot_with(&engine, dir.path(), &["slow"]);
    send(
        &engine,
        Command::SetOutputNode {
            project,
            shot,
            node: nodes[0],
            output: true,
        },
    );
    let events = engine.subscribe();
    let Reply::RunStarted { run } = send(&engine, Command::Run { project, shot }) else {
        panic!("expected RunStarted");
    };
    wait_for(&events, Duration::from_secs(10), |event| {
        matches!(event, Event::JobSubmitted { .. })
    });

    // Returns while the Run still waits on its Job.
    send(&engine, Command::CloseProject { project });
    gate.store(true, Ordering::SeqCst);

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
