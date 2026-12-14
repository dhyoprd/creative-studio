//! Ticket #50: a Run behaves well when things go wrong or overlap
//! (ADR-0006, ADR-0019), through the in-process Command/Event API of the
//! test composition root with the real test Provider.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use common::shot::{Shot, outcomes, submitted, until_finished, yielded};
use common::{TestRoot, blob, files_under};
use studio_core::api::{Command, Event, NodeOutcome, Reply, RunOutcome};
use studio_core::{
    CostClass, Error, ExecCtx, ExecError, Executor, NodeTypeDescriptor, NodeTypeId, NodeVersion,
    PortDecl, PortType, RunId, TakeId, Value, Values,
};
use studio_ml::test_provider::FAIL_MARKER;

const EXECUTED: NodeOutcome = NodeOutcome::Executed;
const MEMORY_HIT: NodeOutcome = NodeOutcome::MemoryHit;
const DISK_HIT: NodeOutcome = NodeOutcome::DiskHit;
const SKIPPED: NodeOutcome = NodeOutcome::Skipped;

/// A Node type that takes video, which no M1 Node type does, so the
/// Text-to-video Node can have a descendant.
const VIDEO_NAME: &str = "video_name";

/// Puts the blob hash of its video on its `text` output.
struct VideoName;

impl Executor for VideoName {
    fn execute(&self, _: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let video = inputs
            .get("video")
            .and_then(Value::as_media)
            .ok_or_else(|| ExecError::failed("no video"))?;
        let name = Value::Text(video.blob.to_hex());
        Ok(Values::from([("text".to_owned(), name)]))
    }
}

/// The test composition root, with [`VIDEO_NAME`] registered beside the M1
/// Node types.
fn root_with_video_name() -> TestRoot {
    TestRoot::with_services(|services| {
        let mut node_types = studio_app::nodes::node_types();
        node_types
            .register(
                NodeTypeDescriptor {
                    id: NodeTypeId::new(VIDEO_NAME),
                    version: NodeVersion::Native(1),
                    inputs: vec![PortDecl::new("video", PortType::Video)],
                    outputs: vec![PortDecl::new("text", PortType::Text)],
                    params: BTreeMap::new(),
                    cost: CostClass::Cheap,
                    capability: None,
                },
                Arc::new(VideoName),
            )
            .unwrap();
        services.node_types = Arc::new(node_types);
    })
}

#[test]
fn a_failed_node_skips_its_descendants_while_independent_branches_run_and_cache() {
    let root = root_with_video_name();
    let shot = Shot::new(&root);
    let (other_prompt, other_video) = shot.add_branch("A harbour at night");
    let name = shot.feed_video_into(VIDEO_NAME);
    shot.set_text(shot.prompt, &format!("A lighthouse {FAIL_MARKER}"));

    let (_, events) = shot.run_to_end();

    let outcome = outcomes(&events);
    assert!(
        matches!(&outcome[&shot.video], NodeOutcome::Failed { reason } if reason.contains(FAIL_MARKER)),
        "{outcome:?}"
    );
    assert_eq!(outcome[&name], SKIPPED);
    assert_eq!(outcome[&other_prompt], EXECUTED);
    assert_eq!(outcome[&other_video], EXECUTED);
    assert!(
        matches!(
            events.last(),
            Some(Event::RunFinished {
                outcome: RunOutcome::Failed { .. },
                take: None,
                ..
            })
        ),
        "{events:#?}"
    );

    shot.set_text(shot.prompt, "A lighthouse at dawn");
    let (_, retry) = shot.run_to_end();

    assert_eq!(
        outcomes(&retry),
        BTreeMap::from([
            (shot.prompt, EXECUTED),
            (shot.video, EXECUTED),
            (name, EXECUTED),
            (other_prompt, MEMORY_HIT),
            (other_video, DISK_HIT),
        ])
    );
    assert_eq!(submitted(&retry), [shot.video]);
    yielded(&retry);
}

/// How long the test Provider's Jobs take in the tests that need one still
/// running while they act.
const JOB_LATENCY: Duration = Duration::from_secs(2);

fn root_with_slow_jobs() -> TestRoot {
    TestRoot::with_config(|config| config.providers.test_provider.latency = JOB_LATENCY)
}

/// Every event up to the first Job submission, which it includes.
fn until_submitted(events: &Receiver<Event>) -> Vec<Event> {
    let mut seen = Vec::new();
    while submitted(&seen).is_empty() {
        let event = events
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("no Job was submitted; saw {seen:#?}"));
        seen.push(event);
    }
    seen
}

/// Waits until the disk cache holds an entry: the only sign that a result
/// nobody is waiting for has arrived.
fn until_cached(root: &TestRoot) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let entries = root.cache_dir().join("nodes");
    while !files_under(&entries)
        .iter()
        .any(|file| file.extension().is_some_and(|e| e == "json"))
    {
        assert!(Instant::now() < deadline, "the result was never cached");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn cancel(shot: &Shot<'_>, run: RunId) -> Result<Reply, Error> {
    shot.root.send(Command::CancelRun {
        project: shot.project,
        run,
    })
}

#[test]
fn a_cancelled_run_finishes_as_cancelled_and_its_late_job_result_is_cached() {
    let root = root_with_slow_jobs();
    let shot = Shot::new(&root);
    let events = root.engine.subscribe();
    let run = shot.run().unwrap();
    until_submitted(&events);

    let cancelled_at = Instant::now();
    assert_eq!(cancel(&shot, run), Ok(Reply::CancelRequested { run }));
    let rest = until_finished(&events, run);

    assert!(
        cancelled_at.elapsed() < JOB_LATENCY,
        "the Run waited for its Job"
    );
    assert!(
        matches!(
            rest.last(),
            Some(Event::RunFinished {
                outcome: RunOutcome::Cancelled,
                take: None,
                ..
            })
        ),
        "{rest:#?}"
    );
    assert_eq!(shot.takes().0, []);

    until_cached(&root);
    let (_, next) = shot.run_to_end();

    assert_eq!(submitted(&next), []);
    assert_eq!(outcomes(&next)[&shot.video], DISK_HIT);
    yielded(&next);
}

#[test]
fn two_concurrent_runs_that_need_the_same_key_submit_one_job_between_them() {
    let root = root_with_slow_jobs();
    let shot = Shot::new(&root);
    let events = root.engine.subscribe();

    let first = shot.run().unwrap();
    let mut seen = until_submitted(&events);
    let second = shot.run().unwrap();
    while finished(&seen).len() < 2 {
        seen.push(events.recv_timeout(Duration::from_secs(60)).unwrap());
    }

    assert_eq!(submitted(&seen), [shot.video], "{seen:#?}");
    let takes = shot.takes().0;
    assert_eq!(takes.len(), 1);
    assert_eq!(
        finished(&seen),
        BTreeMap::from([(first, Some(takes[0].id)), (second, Some(takes[0].id))])
    );
}

/// Each finished Run's Take.
fn finished(events: &[Event]) -> BTreeMap<RunId, Option<TakeId>> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::RunFinished { run, take, .. } => Some((*run, *take)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_shared_execution_gives_each_project_its_own_copy_of_the_result() {
    let root = root_with_slow_jobs();
    let pilot = Shot::new(&root);
    let (sequel, sequel_bundle, _) = root.create("Sequel", "");
    let sequel_shot = Shot::in_project(&root, sequel);
    let events = root.engine.subscribe();

    let first = pilot.run().unwrap();
    let mut seen = until_submitted(&events);
    let second = sequel_shot.run().unwrap();
    while finished(&seen).len() < 2 {
        seen.push(events.recv_timeout(Duration::from_secs(60)).unwrap());
    }

    assert_eq!(submitted(&seen), [pilot.video], "{seen:#?}");
    let takes = finished(&seen);
    assert!(
        takes[&first].is_some() && takes[&second].is_some(),
        "{seen:#?}"
    );
    let assets = root.snapshot(sequel).project.assets;
    assert_eq!(assets.len(), 1);
    assert!(blob(&sequel_bundle, &assets[0].blob.to_hex()).is_file());
}
