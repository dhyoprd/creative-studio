//! Ticket #48: Running a Shot submits a Job to the test Provider through the
//! Job layer and yields a Take, through the in-process Command/Event API of
//! the test composition root.

mod common;

use common::shot::{Shot, yielded};
use common::{TestRoot, blob, files_under};
use studio_core::api::{Command, Event, Mutation, Reply};
use studio_core::{BlobHash, Error, MediaKind, ParamValue, Rational, Revision};

const TEST_ENDPOINT: &str = "test/text-to-video";

/// A short name for each event, to assert on their order.
fn names(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .map(|event| match event {
            Event::Changed { what, .. } => format!("changed:{what:?}"),
            Event::RunStarted { .. } => "run_started".to_owned(),
            Event::FallbackUsed { node, .. } => format!("fallback_used:{node}"),
            Event::JobSubmitted { node, .. } => format!("job_submitted:{node}"),
            Event::JobUpdated { .. } => "job_updated".to_owned(),
            Event::NodeProgress { node, .. } => format!("node_progress:{node}"),
            Event::NodeFinished { node, outcome, .. } => {
                format!("node_finished:{node}:{outcome:?}")
            }
            Event::Preview { node, .. } => format!("preview:{node}"),
            Event::TakeSelected { .. } => "take_selected".to_owned(),
            Event::RunFinished { .. } => "run_finished".to_owned(),
            Event::ExportProgress { .. } => "export_progress".to_owned(),
            Event::ExportFinished { .. } => "export_finished".to_owned(),
            Event::WaveformReady { .. } => "waveform_ready".to_owned(),
            Event::AnalysisStarted { .. } => "analysis_started".to_owned(),
            Event::AnalysisProgress { .. } => "analysis_progress".to_owned(),
            Event::AnalysisFinished { .. } => "analysis_finished".to_owned(),
            Event::PlaybackStarted { .. } => "playback_started".to_owned(),
            Event::PlaybackPosition { .. } => "playback_position".to_owned(),
            Event::PlaybackSound { .. } => "playback_sound".to_owned(),
            Event::PlaybackPaused { .. } => "playback_paused".to_owned(),
            Event::PlaybackStopped { .. } => "playback_stopped".to_owned(),
            Event::VoiceCloningFinished { .. } => "voice_cloning_finished".to_owned(),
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
    // The ledger's events are the project's, so they come between the Run's
    // own in no fixed order. `durable_jobs.rs` checks them.
    names.retain(|name| name != "job_updated");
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
                owner,
                est_cost_usd,
            } => {
                assert_eq!(
                    (*project, *r, *owner),
                    (shot.project, run, shot.shot.into())
                );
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
        owner: shot.shot.into(),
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
        owner: shot.shot.into(),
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
        owner: shot.shot.into(),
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
            owner: shot.shot.into(),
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

    let reopened = root
        .send(Command::ListTakes {
            project,
            owner: shot.into(),
        })
        .unwrap();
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

/// The bytes the test Provider renders for the Shot's request, by driving
/// it directly.
fn provider_output() -> Vec<u8> {
    use studio_core::{EditRate, Format, JobRequest, Provider};
    use studio_ml::TestProviderConfig;
    use studio_ml::test_provider::TestProvider;

    let provider = TestProvider::new(TestProviderConfig::default());
    let endpoint = provider.endpoints().remove(0);
    let request = JobRequest::TextToVideo {
        audio: None,
        controls: Vec::new(),
        characters: Vec::new(),
        prompt: "A lighthouse at dusk".to_owned(),
        duration: Rational::new(1, 2).unwrap(),
        frame_size: Format::new(1080, 1920).unwrap(),
        resolution: None,
        rate: EditRate::new(24, 1).unwrap(),
        camera: None,
        seed: 0,
    };
    let workspace = common::jobs::Workspace::new();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let statuses = runtime.block_on(common::jobs::run(
        &provider, &endpoint, &request, &workspace,
    ));
    std::fs::read(&common::jobs::outputs(&statuses)[0]).unwrap()
}
