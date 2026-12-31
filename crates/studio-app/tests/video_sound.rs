//! Ticket #247: a video knows its sound, through the Command/Event API of the
//! test composition root.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::shot::{until_finished, yielded};
use common::{TestRoot, database_in};
use studio_core::api::{Command, Event, Mutation};
use studio_core::{
    Asset, AudioSpec, MediaSpec, ParamValue, ProjectId, Rational, Revision, VideoSound,
};

const PATIENCE: Duration = Duration::from_secs(30);

/// The MediaReader contract suite's fixtures, shared with `studio-media`.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures")
        .join(name)
}

fn assets(root: &TestRoot, project: ProjectId) -> Vec<Asset> {
    root.snapshot(project).project.assets
}

fn sound_of(asset: &Asset) -> Option<VideoSound> {
    match &asset.spec {
        MediaSpec::Video(video) => video.sound.clone(),
        other => panic!("expected a video, got {other:?}"),
    }
}

/// What `counter-sound.webm` has.
fn a_tone() -> VideoSound {
    VideoSound::Heard(AudioSpec {
        codec: "opus".to_owned(),
        sample_rate: 48_000,
        channels: 1,
        duration: Rational::new(3, 2).unwrap(),
    })
}

/// A closed project that holds each of `videos`, whose sound it doesn't know
/// of, as M4 left them.
fn project_of_m4(root: &TestRoot, videos: &[PathBuf]) -> PathBuf {
    let (project, bundle, _) = root.create("Pilot", "");
    for video in videos {
        root.import(project, video.clone());
    }
    root.send(Command::CloseProject { project }).unwrap();
    let [database] = database_in(&bundle).try_into().expect("one database");
    let conn = rusqlite::Connection::open(database).unwrap();
    let forgotten = conn
        .execute("UPDATE asset SET spec = json_remove(spec, '$.sound')", [])
        .unwrap();
    assert_eq!(forgotten, videos.len());
    bundle
}

/// The Assets of `project` once `done` says so.
fn until(root: &TestRoot, project: ProjectId, done: impl Fn(&[Asset]) -> bool) -> Vec<Asset> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let assets = assets(root, project);
        if done(&assets) {
            return assets;
        }
        assert!(Instant::now() < deadline, "never: {assets:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn are_measured(assets: &[Asset]) -> bool {
    assets.iter().all(|asset| sound_of(asset).is_some())
}

#[test]
fn an_imported_video_says_whether_it_has_sound() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");

    root.import(project, fixture("counter-sound.webm"));
    root.import(project, fixture("counter-vp9.webm"));

    let sounds: Vec<_> = assets(&root, project).iter().map(sound_of).collect();
    let silent = VideoSound::Silent { note: None };
    assert_eq!(sounds, [Some(a_tone()), Some(silent)]);
}

#[test]
fn a_video_a_run_yields_says_whether_it_has_sound() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    let scene = root.create_scene(project, "Cold open").unwrap();
    let shot = root.create_shot(project, Some(scene), "Harbour").unwrap();
    let prompt = [("text", ParamValue::Text("A harbour".to_owned()))];
    let prompt = root.add_node(project, shot, "prompt", prompt);
    let video = root.add_node(project, shot, "text_to_video", []);
    root.connect(project, shot, (prompt, "text"), (video, "prompt"));
    root.set_output(project, shot, video);
    let events = root.engine.subscribe();

    let run = root.run(project, shot, None).unwrap();
    yielded(&until_finished(&events, run));

    let [made] = &assets(&root, project)[..] else {
        panic!("expected one Asset");
    };
    assert_eq!(sound_of(made), Some(VideoSound::Silent { note: None }));
}

#[test]
fn the_videos_of_a_project_of_m4_are_measured_once() {
    let root = TestRoot::new();
    let videos = [fixture("counter-sound.webm"), fixture("counter-vp9.webm")];
    let bundle = project_of_m4(&root, &videos);
    let events = root.engine.subscribe();

    let (project, opened_at) = root.open(&bundle).unwrap();
    let measured = until(&root, project, are_measured);

    let sounds: Vec<_> = measured.iter().map(sound_of).collect();
    let silent = VideoSound::Silent { note: None };
    assert_eq!(sounds, [Some(a_tone()), Some(silent)]);
    let once = Revision(opened_at.0 + 1);
    assert_eq!(root.snapshot(project).revision, once, "in one change");
    let told = std::iter::from_fn(|| events.recv_timeout(Duration::from_secs(5)).ok())
        .any(|event| matches!(event, Event::Changed { revision, what: Mutation::MeasureSounds, .. } if revision == once));
    assert!(told, "clients hear of it");
    assert!(root.undo(project).is_err(), "it is nobody's edit to undo");

    root.send(Command::CloseProject { project }).unwrap();
    let (project, reopened_at) = root.open(&bundle).unwrap();
    root.send(Command::CloseProject { project }).unwrap();
    let (project, _) = root.open(&bundle).unwrap();

    assert_eq!(reopened_at, once);
    assert_eq!(root.snapshot(project).revision, once, "nothing to measure");
    assert_eq!(assets(&root, project), measured);
}

#[test]
fn a_project_of_m4_opens_with_a_video_whose_sound_cannot_be_read() {
    let root = TestRoot::new();
    let dir = tempfile::tempdir().unwrap();
    let mut bytes = std::fs::read(fixture("counter-sound.webm")).unwrap();
    // Another name for its sound's codec, which nothing decodes.
    let name = bytes.windows(6).position(|name| name == b"A_OPUS").unwrap();
    bytes[name..name + 6].copy_from_slice(b"A_NONE");
    let odd = dir.path().join("odd.webm");
    std::fs::write(&odd, bytes).unwrap();
    let bundle = project_of_m4(&root, &[odd, fixture("counter-sound.webm")]);

    let (project, _) = root.open(&bundle).unwrap();
    let measured = until(&root, project, are_measured);

    let sounds: Vec<_> = measured.iter().map(sound_of).collect();
    assert!(
        matches!(&sounds[0], Some(VideoSound::Silent { note: Some(_) })),
        "{sounds:?}"
    );
    assert_eq!(sounds[1], Some(a_tone()));
}
