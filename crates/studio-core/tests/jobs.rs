//! What the Job layer makes of what a Provider reports, through the engine's
//! public API with a fake Provider that does one scripted thing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use studio_core::api::{Command, Event, NodeOutcome, Reply, Request, RunOutcome};
use studio_core::{
    BlobHash, CancelOutcome, Capability, CostClass, EditRate, EndpointDescriptor, Engine, ExecCtx,
    ExecError, Executor, FailureKind, Format, ImageSpec, JobFailure, JobHandle, JobId, JobNode,
    JobOutput, JobPhase, JobRequest, JobStatus, JobWorkspace, MediaRef, MediaSpec, NodeRegistry,
    NodeTypeDescriptor, NodeTypeId, NodeVersion, PortDecl, PortType, Provider, ProviderError,
    ProviderFuture, ProviderId, ProviderRegistry, Rational, Services, Value, Values,
};

type Poll = fn(&JobWorkspace) -> Result<JobStatus, ProviderError>;

/// A Provider that takes every Job and answers its polls with `poll`. It
/// keeps the workspace of every Job for good, as an adapter may.
struct Scripted {
    poll: Poll,
    kept: Mutex<Vec<JobWorkspace>>,
    /// The Jobs it was told to forget.
    forgotten: Mutex<Vec<JobId>>,
}

impl Scripted {
    fn new(poll: Poll) -> Arc<Scripted> {
        Arc::new(Scripted {
            poll,
            kept: Mutex::default(),
            forgotten: Mutex::default(),
        })
    }
}

impl Provider for Scripted {
    fn id(&self) -> ProviderId {
        ProviderId("scripted".to_owned())
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        vec![EndpointDescriptor {
            local: true,
            est_cost_usd: 0.5,
            quality: 0.5,
            ..EndpointDescriptor::new(
                "scripted/text-to-video",
                "scripted",
                "scripted",
                "scripted-1",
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
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobHandle, ProviderError>> {
        self.kept.lock().unwrap().push(workspace.clone());
        Box::pin(async { Ok(JobHandle::new(JobId("job-1".to_owned()), ())) })
    }

    fn poll<'a>(
        &'a self,
        _: &'a JobHandle,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobStatus, ProviderError>> {
        Box::pin(async move { (self.poll)(workspace) })
    }

    fn cancel<'a>(
        &'a self,
        _: &'a JobHandle,
    ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>> {
        Box::pin(async { Ok(CancelOutcome::NotHonoured) })
    }

    fn forget(&self, job: &JobHandle) {
        self.forgotten.lock().unwrap().push(job.id.clone());
    }
}

/// Puts the text it is given on its `text` output.
struct Echo;

impl Executor for Echo {
    fn execute(&self, _: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        Ok(inputs.clone())
    }
}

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
    let text = |name: &str| PortDecl::new(name, PortType::Text);
    let analyse = NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new("analyse"),
        version: NodeVersion::Native(1),
        inputs: Vec::new(),
        outputs: vec![text("text")],
        params: BTreeMap::new(),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::TextToVideo),
    };
    let echo = NodeTypeDescriptor {
        id: NodeTypeId::new("echo"),
        inputs: vec![text("text")],
        cost: CostClass::Cheap,
        capability: None,
        ..analyse.clone()
    };
    let mut registry = NodeRegistry::default();
    registry
        .register(analyse, Arc::new(JobNode::new(request, &["text"])))
        .unwrap();
    registry.register(echo, Arc::new(Echo)).unwrap();
    registry
}

fn send(engine: &Engine, command: Command) -> Reply {
    engine.request(Request::new(command)).unwrap()
}

/// Every event of a Run of an `analyse` Node, whose one Job is polled with
/// `poll`, feeding an `echo` Node.
fn run(poll: Poll) -> Vec<Event> {
    run_on(&Scripted::new(poll)).0
}

/// [`run`] with `provider`. Also returns the Jobs it was told to forget by
/// the end of the Run. The project is closed after that.
fn run_on(provider: &Arc<Scripted>) -> (Vec<Event>, Vec<JobId>) {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let engine = engine(cache.path(), provider.clone());
    let Reply::Opened { project, .. } = send(
        &engine,
        Command::CreateProject {
            path: dir.path().to_owned(),
            name: "Pilot".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(2, 2).unwrap(),
        },
    ) else {
        panic!("expected Opened");
    };
    let Reply::ShotCreated { shot, .. } = send(
        &engine,
        Command::CreateShot {
            project,
            name: "Lighthouse".to_owned(),
            scene: None,
            index: None,
        },
    ) else {
        panic!("expected ShotCreated");
    };
    let [analyse, echo] = ["analyse", "echo"].map(|node_type| {
        let added = send(
            &engine,
            Command::AddNode {
                project,
                owner: shot.into(),
                node_type: NodeTypeId::new(node_type),
                params: BTreeMap::new(),
            },
        );
        let Reply::NodeAdded { node, .. } = added else {
            panic!("expected NodeAdded, got {added:?}");
        };
        node
    });
    send(
        &engine,
        Command::Connect {
            project,
            owner: shot.into(),
            from: studio_core::PortRef::new(analyse, "text"),
            to: studio_core::PortRef::new(echo, "text"),
        },
    );
    let events = engine.subscribe();
    send(
        &engine,
        Command::Run {
            project,
            owner: shot.into(),
            targets: None,
            acceptance: None,
        },
    );
    let mut seen = Vec::new();
    while !matches!(seen.last(), Some(Event::RunFinished { .. })) {
        let event = events
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("the Run never finished; saw {seen:#?}"));
        seen.push(event);
    }
    let forgotten = provider.forgotten.lock().unwrap().clone();
    (seen, forgotten)
}

fn engine(cache: &Path, provider: Arc<Scripted>) -> Engine {
    Engine::new(Services {
        node_types: Arc::new(node_types()),
        providers: Arc::new(ProviderRegistry::new(vec![provider])),
        ..Services::bare(cache.to_owned())
    })
}

fn outcome(events: &[Event]) -> &RunOutcome {
    match events.last() {
        Some(Event::RunFinished { outcome, .. }) => outcome,
        other => panic!("expected RunFinished, got {other:?}"),
    }
}

/// Why the Run failed.
fn failure(events: &[Event]) -> (&str, Option<FailureKind>) {
    match outcome(events) {
        RunOutcome::Failed { reason, failure } => (reason, *failure),
        other => panic!("expected a failed Run, got {other:?}"),
    }
}

#[test]
fn an_analysis_value_reaches_the_nodes_the_job_feeds() {
    let events = run(|_| {
        Ok(JobStatus::Succeeded {
            outputs: vec![JobOutput::Value(Value::Text("two people".to_owned()))],
        })
    });

    assert_eq!(outcome(&events), &RunOutcome::Succeeded, "{events:#?}");
    let executed = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                Event::NodeFinished {
                    outcome: NodeOutcome::Executed,
                    ..
                }
            )
        })
        .count();
    assert_eq!(executed, 2, "{events:#?}");
}

#[test]
fn media_reported_by_value_fails_the_node() {
    let events = run(|_| {
        let media = MediaRef {
            blob: BlobHash::of(b"elsewhere"),
            spec: MediaSpec::Image(ImageSpec {
                width: 2,
                height: 2,
                codec: "png".to_owned(),
            }),
        };
        Ok(JobStatus::Succeeded {
            outputs: vec![JobOutput::Value(Value::Media(media))],
        })
    });

    let (reason, kind) = failure(&events);
    assert!(reason.contains("by reference"), "{reason}");
    assert_eq!(kind, None);
}

#[test]
fn a_failed_poll_gives_the_run_its_kind_as_a_failed_job_does() {
    let polled = run(|_| {
        let failure = JobFailure::new(FailureKind::BadKey, "401");
        Err(ProviderError::Failed(failure))
    });
    let ended = run(|_| {
        let failure = JobFailure::new(FailureKind::RefusedContent, "flagged");
        Ok(JobStatus::Failed(failure))
    });

    assert_eq!(failure(&polled).1, Some(FailureKind::BadKey));
    assert_eq!(failure(&ended).1, Some(FailureKind::RefusedContent));
    assert!(failure(&ended).0.contains("flagged"));
}

/// What a Provider holds of a Job may be large, or biometric data. A Job whose
/// Provider can't be asked for now isn't over, though its Run is.
#[test]
fn a_provider_is_told_to_forget_a_job_once_it_is_over_and_not_before() {
    let over: [Poll; 4] = [
        |_| {
            Ok(JobStatus::Succeeded {
                outputs: vec![JobOutput::Value(Value::Text("two people".to_owned()))],
            })
        },
        |_| Ok(JobStatus::Failed(JobFailure::other("no result"))),
        |_| Ok(JobStatus::Cancelled),
        |_| panic!("a scripted panic"),
    ];
    let job = [JobId("job-1".to_owned())];
    for poll in over {
        let (events, forgotten) = run_on(&Scripted::new(poll));
        assert_eq!(forgotten, job, "{events:#?}");
    }

    let waiting = Scripted::new(|_| {
        let failure = JobFailure::new(FailureKind::BadKey, "401");
        Err(ProviderError::Failed(failure))
    });
    let (events, forgotten) = run_on(&waiting);
    assert_eq!(failure(&events).1, Some(FailureKind::BadKey));
    assert_eq!(forgotten, []);
    assert_eq!(
        *waiting.forgotten.lock().unwrap(),
        job,
        "the project closed"
    );
}

/// The engine asks for no cancel, so this is news, not a cancelled Run.
#[test]
fn a_job_its_provider_cancelled_fails_the_node() {
    let events = run(|_| Ok(JobStatus::Cancelled));

    let (reason, kind) = failure(&events);
    assert!(reason.contains("cancelled at the Provider"), "{reason}");
    assert_eq!(kind, None);
}

/// Even though the Provider still holds the workspace, and with it the ways
/// to report on the Job.
#[test]
fn a_provider_that_panics_fails_the_node() {
    let events = run(|workspace| {
        workspace.phases.enter(JobPhase::Running);
        panic!("a scripted panic")
    });

    let (reason, _) = failure(&events);
    assert!(reason.contains("without a result"), "{reason}");
}
