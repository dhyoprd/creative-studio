//! Ticket #107: what a Provider says of a Job reaches the Run's events: its
//! phase, its Previews and what kind of failure ended it. The same checks run
//! in process and over JSON-RPC against the real `studio-app --headless`.

mod common;

use std::collections::BTreeMap;
use std::path::Path;

use common::TestRoot;
use common::headless::Headless;
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Event, NodeOutcome, Reply, Request, RunOutcome};
use studio_core::{
    EditRate, FailureKind, Format, JobPhase, NodeId, NodeTypeId, ParamValue, PortRef, ProjectId,
    Rational, ShotId,
};
use studio_ml::test_provider::{PREVIEW_MARKER, fail_marker, refuse_marker};

const STEPS: u32 = 3;

fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::with_provider_steps(STEPS);
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let steps = STEPS.to_string();
    let engine = Headless::start_with(
        tempfile::tempdir().unwrap(),
        &["--test-provider-progress-steps", &steps],
    );
    check(&mut engine.client(), &engine.bundles());
}

fn send(studio: &mut dyn Studio, command: Command) -> Reply {
    studio.request(Request::new(command)).unwrap()
}

/// A Shot with a prompt feeding a short Text-to-video Node.
struct Graph {
    project: ProjectId,
    shot: ShotId,
    prompt: NodeId,
    video: NodeId,
}

impl Graph {
    fn new(studio: &mut dyn Studio, bundles: &Path) -> Graph {
        let created = send(
            studio,
            Command::CreateProject {
                path: bundles.to_owned(),
                name: "Lighthouse".to_owned(),
                script: String::new(),
                edit_rate: EditRate::new(24, 1).unwrap(),
                primary_format: Format::new(128, 96).unwrap(),
            },
        );
        let Reply::Opened { project, .. } = created else {
            panic!("expected Opened, got {created:?}");
        };
        studio.watch(project);
        let created = send(
            studio,
            Command::CreateShot {
                project,
                name: "Lighthouse".to_owned(),
                scene: None,
                index: None,
            },
        );
        let Reply::ShotCreated { shot, .. } = created else {
            panic!("expected ShotCreated, got {created:?}");
        };
        let mut add = |node_type: &str, params| {
            let added = send(
                studio,
                Command::AddNode {
                    project,
                    owner: shot.into(),
                    node_type: NodeTypeId::new(node_type),
                    params,
                },
            );
            let Reply::NodeAdded { node, .. } = added else {
                panic!("expected NodeAdded, got {added:?}");
            };
            node
        };
        let prompt = add("prompt", BTreeMap::new());
        let half_second = ParamValue::Rational(Rational::new(1, 2).unwrap());
        let video = add(
            "text_to_video",
            BTreeMap::from([("duration".to_owned(), half_second)]),
        );
        send(
            studio,
            Command::Connect {
                project,
                owner: shot.into(),
                from: PortRef::new(prompt, "text"),
                to: PortRef::new(video, "prompt"),
            },
        );
        Graph {
            project,
            shot,
            prompt,
            video,
        }
    }

    /// Runs the Shot with `prompt`, and returns every event of the Run.
    fn run(&self, studio: &mut dyn Studio, prompt: &str) -> Vec<Event> {
        send(
            studio,
            Command::SetParam {
                project: self.project,
                owner: self.shot.into(),
                node: self.prompt,
                name: "text".to_owned(),
                value: Some(ParamValue::Text(prompt.to_owned())),
            },
        );
        send(
            studio,
            Command::Run {
                project: self.project,
                owner: self.shot.into(),
                targets: None,
                acceptance: None,
            },
        );
        let mut seen = Vec::new();
        while !matches!(seen.last(), Some(Event::RunFinished { .. })) {
            seen.push(studio.next_event());
        }
        seen
    }
}

fn phases_and_previews_are_events_of_the_run(studio: &mut dyn Studio, bundles: &Path) {
    let graph = Graph::new(studio, bundles);

    let events = graph.run(studio, &format!("A lighthouse {PREVIEW_MARKER}"));

    let mut progress = Vec::new();
    let mut phases = Vec::new();
    let mut previews = 0;
    for event in &events {
        match event {
            Event::NodeProgress {
                node,
                progress: far,
                phase,
                ..
            } => {
                assert_eq!(*node, graph.video);
                progress.push(*far);
                phases.extend(*phase);
            }
            Event::Preview { node, pts, .. } => {
                assert_eq!((*node, *pts), (graph.video, Rational::ZERO));
                previews += 1;
            }
            _ => {}
        }
    }
    phases.dedup();
    assert_eq!(
        phases,
        [JobPhase::Queued, JobPhase::Running, JobPhase::Saving],
        "{events:#?}"
    );
    assert!(progress.is_sorted(), "{progress:?}");
    assert_eq!(previews, 1, "{events:#?}");
}

fn a_failure_reaches_the_node_and_the_run_with_its_kind(studio: &mut dyn Studio, bundles: &Path) {
    let graph = Graph::new(studio, bundles);
    for kind in FailureKind::ALL {
        for marker in [fail_marker(kind), refuse_marker(kind)] {
            let events = graph.run(studio, &format!("A lighthouse {marker}"));

            let node = events.iter().find_map(|event| match event {
                Event::NodeFinished {
                    node,
                    outcome: NodeOutcome::Failed { failure, .. },
                    ..
                } => Some((*node, *failure)),
                _ => None,
            });
            assert_eq!(node, Some((graph.video, Some(kind))), "{events:#?}");
            let Some(Event::RunFinished {
                outcome: RunOutcome::Failed { reason, failure },
                take: None,
                ..
            }) = events.last()
            else {
                panic!("expected a failed Run, got {events:#?}");
            };
            assert_eq!(*failure, Some(kind));
            assert!(reason.contains(&marker), "the Provider's words: {reason}");
        }
    }
}

#[test]
fn phases_and_previews_reach_a_client_in_process() {
    in_process(phases_and_previews_are_events_of_the_run);
}

#[test]
fn phases_and_previews_reach_a_client_over_json_rpc() {
    over_json_rpc(phases_and_previews_are_events_of_the_run);
}

#[test]
fn a_typed_failure_reaches_a_client_in_process() {
    in_process(a_failure_reaches_the_node_and_the_run_with_its_kind);
}

#[test]
fn a_typed_failure_reaches_a_client_over_json_rpc() {
    over_json_rpc(a_failure_reaches_the_node_and_the_run_with_its_kind);
}
