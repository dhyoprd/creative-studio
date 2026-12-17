//! The Export dialog of the desktop workspace (#85): exporting the Timeline
//! to an AV1 or VP9 WebM through the dialog, and reading what it wrote back
//! frame stamp by frame stamp.

mod common;

use std::path::{Path, PathBuf};

use common::TestRoot;
use common::blob;
use common::shot::{Shot, yielded};
use common::ui::UiHarness;
use egui_kittest::kittest::Queryable;
use studio_core::api::{Command, Reply};
use studio_core::{
    EditRate, Format, FrameRequest, MediaReader, MediaSpec, PixelFormat, ProjectId, Rational,
    ShotId, TakeId, VideoSpec,
};
use studio_media::{Decoding, Reader};
use studio_ml::test_provider::{Stamp, read_stamp};

/// Small enough to encode quickly, and the test Provider renders at it.
const WIDTH: u32 = 128;
const HEIGHT: u32 = 96;
/// The project's Edit Rate, in frames per second.
const FPS: u32 = 24;
/// Frames in the Shot's half-second Take.
const FRAMES: u32 = 12;

fn r(num: i64, den: u32) -> Rational {
    Rational::new(num, den).unwrap()
}

/// Creates `<root>/Pilot.studio` with the small Format and Edit Rate.
fn create(root: &TestRoot) -> (ProjectId, PathBuf) {
    match root
        .send(Command::CreateProject {
            path: root.bundles().to_owned(),
            name: "Pilot".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(FPS, 1).unwrap(),
            primary_format: Format::new(WIDTH, HEIGHT).unwrap(),
        })
        .unwrap()
    {
        Reply::Opened {
            project, bundle, ..
        } => (project, bundle),
        other => panic!("expected Opened, got {other:?}"),
    }
}

/// The seed stamped into the first frame of `take`'s media.
fn seed_of(root: &TestRoot, bundle: &Path, project: ProjectId, shot: ShotId, take: TakeId) -> u64 {
    let snapshot = root.snapshot(project);
    let shot = snapshot.project.storyboard.shot(shot).expect("the Shot");
    let take = shot
        .takes
        .iter()
        .find(|candidate| candidate.id == take)
        .expect("the Take");
    let asset = snapshot
        .project
        .assets
        .iter()
        .find(|asset| asset.id == take.outputs[0].asset)
        .expect("the Take's Asset");
    let file = blob(bundle, &asset.blob.to_hex());
    let reader = Reader::new(Decoding::Software);
    let mut stream = reader
        .open(&file, FrameRequest::new(PixelFormat::Nv12))
        .unwrap();
    let first = stream
        .next_frame()
        .unwrap()
        .expect("the Take's first Frame");
    let stamp = read_stamp(&first).expect("the test Provider's stamp");
    assert_eq!(stamp.frame, 0);
    stamp.seed
}

/// Opens a project with one Shot in a Scene, seeds the Timeline, and returns
/// the workspace and the seed stamped into every Take frame.
fn seeded_timeline<'a>() -> (UiHarness<'a>, u64) {
    let mut ui = UiHarness::open();
    let (project, bundle) = create(&ui.root);
    let (shot, take) = {
        let shot = Shot::in_project(&ui.root, project);
        let (_, events) = shot.run_to_end();
        (shot.shot, yielded(&events))
    };
    let scene = ui
        .root
        .storyboard(project)
        .scenes
        .first()
        .map(|scene| scene.id)
        .unwrap_or_else(|| ui.root.create_scene(project, "Cold open").unwrap());
    ui.root
        .apply(Command::MoveShot {
            project,
            shot,
            scene: Some(scene),
            index: None,
        })
        .unwrap();
    let seed = seed_of(&ui.root, &bundle, project, shot, take);

    // Reopen the bundle in the workspace, as the user who made it would.
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    ui.click("Edit");
    ui.click("Seed Timeline");

    let snapshot = ui.engine_project().1;
    let timeline = &snapshot.project.timeline;
    let [track] = &timeline.tracks[..] else {
        panic!("expected one Track, got {timeline:?}");
    };
    let [clip] = &track.clips[..] else {
        panic!("expected one Clip, got {track:?}");
    };
    assert_eq!(
        (clip.start, clip.in_point, clip.out_point),
        (Rational::ZERO, Rational::ZERO, r(i64::from(FRAMES), FPS))
    );
    (ui, seed)
}

/// Replaces what the Export dialog's box named `label` holds with `text`,
/// and lets go of it.
fn enter(ui: &mut UiHarness, label: &str, text: &str) {
    ui.harness.get_by_label(label).focus();
    ui.settle();
    ui.harness
        .key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    ui.settle();
    ui.harness.get_by_label(label).type_text(text);
    ui.settle();
    ui.harness.key_press(egui::Key::Enter);
    ui.settle();
}

/// The video in `file`: what a probe says and every frame's stamp.
fn decode(file: &Path) -> (VideoSpec, Vec<Option<Stamp>>) {
    let reader = Reader::new(Decoding::Software);
    let MediaSpec::Video(spec) = reader.probe(file).unwrap() else {
        panic!("{} is not a video", file.display());
    };
    let mut stream = reader
        .open(file, FrameRequest::new(PixelFormat::Nv12))
        .unwrap();
    let mut stamps = Vec::new();
    while let Some(frame) = stream.next_frame().unwrap() {
        stamps.push(read_stamp(&frame));
    }
    (spec, stamps)
}

/// Frame `frame` of the Take rendered with `seed`.
fn stamp(seed: u64, frame: u32) -> Option<Stamp> {
    Some(Stamp { seed, frame })
}

#[test]
fn whole_timeline_exports_vp9_frame_by_frame() {
    let (mut ui, seed) = seeded_timeline();
    let out = ui.root.bundles().join("whole.webm");
    let shown = out.display().to_string();
    let before = ui.engine_project().1.revision;
    ui.dialogs.answer_save(&out);

    ui.click("Export…");
    assert!(ui.has("Whole Timeline"));
    assert!(ui.has("VP9"));
    ui.click("Choose path…");
    assert!(ui.mentions(&shown), "the chosen path is not shown");
    ui.click("AV1");
    ui.click("VP9");
    ui.click("Start Export");
    ui.wait_until("Export succeeded", |ui| ui.mentions("Export succeeded"));

    assert_eq!(ui.engine_project().1.revision, before);
    let (spec, stamps) = decode(&out);
    assert_eq!(spec.codec, "vp9");
    assert_eq!((spec.width, spec.height), (WIDTH, HEIGHT));
    assert_eq!(spec.frame_rate, r(i64::from(FPS), 1));
    assert_eq!(spec.frames, u64::from(FRAMES));
    assert_eq!(spec.duration, r(i64::from(FRAMES), FPS));
    assert_eq!(stamps.len(), 12);
    let expected: Vec<_> = (0..FRAMES).map(|frame| stamp(seed, frame)).collect();
    assert_eq!(stamps, expected);
}

#[test]
fn an_in_out_range_exports_av1_frame_by_frame() {
    let (mut ui, seed) = seeded_timeline();
    let out = ui.root.bundles().join("range.webm");
    let shown = out.display().to_string();
    let before = ui.engine_project().1.revision;
    ui.dialogs.answer_save(&out);

    ui.click("Export…");
    ui.click("In/out range");
    enter(&mut ui, "In", "00:00:00:02");
    enter(&mut ui, "Out", "00:00:00:06");
    ui.click("AV1");
    ui.click("Choose path…");
    assert!(ui.mentions(&shown), "the chosen path is not shown");
    ui.click("Start Export");
    ui.wait_until("Export succeeded", |ui| ui.mentions("Export succeeded"));

    assert_eq!(ui.engine_project().1.revision, before);
    let (spec, stamps) = decode(&out);
    assert_eq!(spec.codec, "av1");
    assert_eq!((spec.width, spec.height), (WIDTH, HEIGHT));
    assert_eq!(spec.frame_rate, r(i64::from(FPS), 1));
    assert_eq!(spec.frames, 4);
    assert_eq!(spec.duration, r(4, FPS));
    let expected: Vec<_> = (2..6).map(|frame| stamp(seed, frame)).collect();
    assert_eq!(stamps, expected);
}

#[test]
fn a_failed_export_shows_the_failure_and_leaves_no_file() {
    let (mut ui, _) = seeded_timeline();
    let out = ui.root.bundles().join("missing").join("out.webm");
    let shown = out.display().to_string();
    let before = ui.engine_project().1.revision;
    ui.dialogs.answer_save(&out);

    ui.click("Export…");
    ui.click("Choose path…");
    assert!(ui.mentions(&shown), "the chosen path is not shown");
    ui.click("Start Export");
    ui.wait_until("the Export failed notice", |ui| {
        ui.mentions("Export failed")
    });

    assert!(!out.exists(), "a failed Export left {}", out.display());
    assert_eq!(ui.engine_project().1.revision, before);
}
