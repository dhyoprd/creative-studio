//! Ticket #48: Running a Shot submits a Job to the test Provider through the
//! Job layer and yields a Take, through the in-process Command/Event API of
//! the test composition root.

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use common::TestRoot;
use studio_core::api::{Command, Event, Mutation, Reply, RunOutcome};
use studio_core::{
    BlobHash, Error, MediaKind, NodeId, NodeTypeId, ParamValue, PortRef, ProjectId, Rational,
    Revision, RunId, ShotId, Take, TakeId,
};

const TEST_ENDPOINT: &str = "test/text-to-video";

/// An unplaced Shot whose Node Graph is a prompt feeding a half-second
/// Text-to-video Output Node.
struct Shot<'a> {
    root: &'a TestRoot,
    project: ProjectId,
    shot: ShotId,
    prompt: NodeId,
    video: NodeId,
}

impl<'a> Shot<'a> {
    fn new(root: &'a TestRoot) -> Self {
        let (project, _, _) = root.create("Pilot", "");
        Self::in_project(root, project)
    }

    fn in_project(root: &'a TestRoot, project: ProjectId) -> Self {
        let shot = root.create_shot(project, None, "Lighthouse").unwrap();
        let add = |node_type: &str, params: BTreeMap<String, ParamValue>| match root
            .send(Command::AddNode {
                project,
                shot,
                node_type: NodeTypeId::new(node_type),
                params,
            })
            .unwrap()
        {
            Reply::NodeAdded { node, .. } => node,
            other => panic!("expected NodeAdded, got {other:?}"),
        };
        let prompt = add(
            "prompt",
            BTreeMap::from([(
                "text".to_owned(),
                ParamValue::Text("A lighthouse at dusk".to_owned()),
            )]),
        );
        let video = add(
            "text_to_video",
            BTreeMap::from([(
                "duration".to_owned(),
                ParamValue::Rational(Rational::new(1, 2).unwrap()),
            )]),
        );
        root.apply(Command::Connect {
            project,
            shot,
            from: PortRef::new(prompt, "text"),
            to: PortRef::new(video, "prompt"),
        })
        .unwrap();
        root.apply(Command::SetOutputNode {
            project,
            shot,
            node: video,
            output: true,
        })
        .unwrap();
        Shot {
            root,
            project,
            shot,
            prompt,
            video,
        }
    }

    fn run(&self) -> Result<RunId, Error> {
        match self.root.send(Command::Run {
            project: self.project,
            shot: self.shot,
        })? {
            Reply::RunStarted { run } => Ok(run),
            other => panic!("expected RunStarted, got {other:?}"),
        }
    }

    /// Runs the Shot and returns every event up to its Run finishing.
    fn run_to_end(&self) -> (RunId, Vec<Event>) {
        let events = self.root.engine.subscribe();
        let run = self.run().unwrap();
        (run, until_finished(&events, run))
    }

    fn takes(&self) -> (Vec<Take>, Option<TakeId>) {
        match self
            .root
            .send(Command::ListTakes {
                project: self.project,
                shot: self.shot,
            })
            .unwrap()
        {
            Reply::Takes { takes, selected } => (takes, selected),
            other => panic!("expected Takes, got {other:?}"),
        }
    }

    fn select(&self, take: TakeId) -> Result<Reply, Error> {
        self.root.send(Command::SelectTake {
            project: self.project,
            shot: self.shot,
            take,
        })
    }
}

/// Every event up to and including `run`'s `run_finished`.
fn until_finished(events: &Receiver<Event>, run: RunId) -> Vec<Event> {
    let mut seen = Vec::new();
    loop {
        let event = events
            .recv_timeout(Duration::from_secs(60))
            .unwrap_or_else(|_| panic!("the Run never finished; saw {seen:#?}"));
        let done = matches!(&event, Event::RunFinished { run: r, .. } if *r == run);
        seen.push(event);
        if done {
            return seen;
        }
    }
}

/// The Take a finished Run yielded.
fn yielded(events: &[Event]) -> TakeId {
    match events.last() {
        Some(Event::RunFinished {
            outcome: RunOutcome::Succeeded,
            take: Some(take),
            ..
        }) => *take,
        other => panic!("expected a Run that yielded a Take, got {other:?}"),
    }
}

/// A short name for each event, to assert on their order.
fn names(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .map(|event| match event {
            Event::Changed { what, .. } => format!("changed:{what:?}"),
            Event::RunStarted { .. } => "run_started".to_owned(),
            Event::JobSubmitted { node, .. } => format!("job_submitted:{node}"),
            Event::NodeProgress { node, .. } => format!("node_progress:{node}"),
            Event::NodeFinished { node, outcome, .. } => {
                format!("node_finished:{node}:{outcome:?}")
            }
            Event::TakeSelected { .. } => "take_selected".to_owned(),
            Event::RunFinished { .. } => "run_finished".to_owned(),
        })
        .collect()
}

#[test]
fn running_a_shot_emits_its_events_in_order_and_yields_the_selected_take() {
    let root = TestRoot::with_provider_steps(2);
    let shot = Shot::new(&root);
    let before = root.snapshot(shot.project).revision;

    let (run, events) = shot.run_to_end();

    let mut names = names(&events);
    // How many progress events a Job reports is the Provider's business.
    names.dedup();
    let (prompt, video) = (shot.prompt, shot.video);
    assert_eq!(
        names,
        [
            "run_started".to_owned(),
            format!("node_finished:{prompt}:Executed"),
            format!("job_submitted:{video}"),
            format!("node_progress:{video}"),
            format!("node_finished:{video}:Executed"),
            "changed:AddTake".to_owned(),
            "take_selected".to_owned(),
            "run_finished".to_owned(),
        ]
    );
    for event in &events {
        match event {
            Event::RunStarted {
                project,
                run: r,
                shot: s,
                est_cost_usd,
            } => {
                assert_eq!((*project, *r, *s), (shot.project, run, shot.shot));
                assert!(*est_cost_usd > 0.0);
            }
            Event::JobSubmitted { endpoint, .. } => assert_eq!(endpoint.0, TEST_ENDPOINT),
            Event::NodeProgress { progress, .. } => assert!((0.0..=1.0).contains(progress)),
            Event::Changed { revision, .. } => assert_eq!(revision.0, before.0 + 1),
            _ => {}
        }
    }
    let take = yielded(&events);
    let (takes, selected) = shot.takes();
    assert_eq!(selected, Some(take));
    assert_eq!(takes.len(), 1);
    assert_eq!(takes[0].id, take);
    assert_eq!(root.snapshot(shot.project).revision.0, before.0 + 1);
}

#[test]
fn a_takes_assets_are_the_output_nodes_media_ingested_byte_exact_into_the_bundle() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");
    let shot = Shot::in_project(&root, project);

    let (_, events) = shot.run_to_end();

    let take = yielded(&events);
    let (takes, _) = shot.takes();
    let take = takes.iter().find(|t| t.id == take).unwrap();
    assert_eq!(take.outputs.len(), 1);
    assert_eq!(take.outputs[0].node, shot.video);
    let snapshot = root.snapshot(project);
    let asset = snapshot
        .project
        .assets
        .iter()
        .find(|a| a.id == take.outputs[0].asset)
        .expect("the Take's Asset is one of the project's");
    assert_eq!(asset.kind(), MediaKind::Video);
    // Byte-exact: the blob holds exactly the bytes its name hashes.
    let bytes = std::fs::read(blob(&bundle, &asset.blob.to_hex())).unwrap();
    assert_eq!(BlobHash::of(&bytes), asset.blob);
    // What the Provider rendered is what was kept: the same request, run
    // again outside the engine, gives the same bytes.
    assert_eq!(bytes, provider_output());
}

#[test]
fn the_providers_output_is_in_the_bundle_by_the_time_its_node_finishes() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");
    let shot = Shot::in_project(&root, project);
    let video = shot.video;
    let (seen_tx, seen_rx) = std::sync::mpsc::channel();
    let blobs = bundle.join("blobs");
    root.engine.subscribe_with(move |event| {
        if let Event::NodeFinished { node, .. } = event
            && *node == video
        {
            let _ = seen_tx.send(files_under(&blobs));
            return false;
        }
        true
    });

    let (_, events) = shot.run_to_end();

    let take = yielded(&events);
    let in_bundle_then = seen_rx.recv().unwrap();
    let asset = shot
        .takes()
        .0
        .into_iter()
        .find(|t| t.id == take)
        .unwrap()
        .outputs[0]
        .asset;
    let snapshot = root.snapshot(project);
    let hash = snapshot
        .project
        .assets
        .iter()
        .find(|a| a.id == asset)
        .unwrap()
        .blob
        .to_hex();
    assert!(
        in_bundle_then.contains(&blob(&bundle, &hash)),
        "{in_bundle_then:?}"
    );
}

#[test]
fn a_new_take_becomes_the_selected_take() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let first = yielded(&shot.run_to_end().1);
    // A different prompt is a different request, so a different Take.
    root.apply(Command::SetParam {
        project: shot.project,
        shot: shot.shot,
        node: shot.prompt,
        name: "text".to_owned(),
        value: Some(ParamValue::Text("A lighthouse at dawn".to_owned())),
    })
    .unwrap();

    let second = yielded(&shot.run_to_end().1);

    assert_ne!(first, second);
    let (takes, selected) = shot.takes();
    assert_eq!(
        takes.iter().map(|t| t.id).collect::<Vec<_>>(),
        [first, second]
    );
    assert_eq!(selected, Some(second));
}

#[test]
fn selecting_a_take_emits_take_selected_and_is_undoable_and_redoable() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let first = yielded(&shot.run_to_end().1);
    root.apply(Command::SetParam {
        project: shot.project,
        shot: shot.shot,
        node: shot.prompt,
        name: "text".to_owned(),
        value: Some(ParamValue::Text("A lighthouse at dawn".to_owned())),
    })
    .unwrap();
    let second = yielded(&shot.run_to_end().1);
    let events = root.engine.subscribe();
    let before = root.snapshot(shot.project).revision;

    let reply = shot.select(first).unwrap();

    let selected_at = Revision(before.0 + 1);
    assert_eq!(
        reply,
        Reply::Applied {
            revision: selected_at
        }
    );
    let take_selected = |take| Event::TakeSelected {
        project: shot.project,
        shot: shot.shot,
        take: Some(take),
    };
    assert_eq!(
        events.try_iter().collect::<Vec<_>>(),
        [
            Event::Changed {
                project: shot.project,
                revision: selected_at,
                what: Mutation::SelectTake,
            },
            take_selected(first),
        ]
    );
    assert_eq!(shot.takes().1, Some(first));

    root.undo(shot.project).unwrap();
    assert_eq!(shot.takes().1, Some(second));
    assert_eq!(events.try_iter().last(), Some(take_selected(second)));

    root.redo(shot.project).unwrap();
    assert_eq!(shot.takes().1, Some(first));
    assert_eq!(events.try_iter().last(), Some(take_selected(first)));
}

#[test]
fn selecting_a_take_the_shot_does_not_have_is_refused() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let other = Shot::in_project(&root, shot.project);
    let others = yielded(&other.run_to_end().1);
    let before = root.snapshot(shot.project).revision;

    let refused = shot.select(others);

    assert_eq!(
        refused,
        Err(Error::TakeNotFound {
            shot: shot.shot,
            take: others
        })
    );
    assert_eq!(root.snapshot(shot.project).revision, before);
}

#[test]
fn takes_survive_closing_and_reopening_the_bundle() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");
    let (shot, take, listed) = {
        let shot = Shot::in_project(&root, project);
        let take = yielded(&shot.run_to_end().1);
        (shot.shot, take, shot.takes())
    };
    let assets = root.snapshot(project).project.assets;

    let root = root.restart();
    let (project, _) = root.open(&bundle).unwrap();

    let reopened = root.send(Command::ListTakes { project, shot }).unwrap();
    assert_eq!(
        reopened,
        Reply::Takes {
            takes: listed.0,
            selected: listed.1
        }
    );
    assert_eq!(listed.1, Some(take));
    assert_eq!(root.snapshot(project).project.assets, assets);
}

/// Where the blob with `hash` lives in `bundle`.
fn blob(bundle: &Path, hash: &str) -> std::path::PathBuf {
    bundle.join("blobs").join(&hash[..2]).join(hash)
}

fn files_under(dir: &Path) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flat_map(|entry| {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files_under(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

/// The bytes the test Provider renders for the Shot's request, by driving
/// it directly.
fn provider_output() -> Vec<u8> {
    use studio_core::{EditRate, Format, JobRequest, Provider};
    use studio_ml::TestProviderConfig;
    use studio_ml::test_provider::TestProvider;

    let provider = TestProvider::new(TestProviderConfig::default());
    let endpoint = provider.endpoints().remove(0);
    let request = JobRequest::TextToVideo {
        prompt: "A lighthouse at dusk".to_owned(),
        duration: Rational::new(1, 2).unwrap(),
        frame_size: Format::new(1080, 1920).unwrap(),
        rate: EditRate::new(24, 1).unwrap(),
        seed: 0,
    };
    let workspace = common::jobs::Workspace::new();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let statuses = runtime.block_on(common::jobs::run(
        &provider, &endpoint, &request, &workspace,
    ));
    std::fs::read(&common::jobs::outputs(&statuses)[0]).unwrap()
}
