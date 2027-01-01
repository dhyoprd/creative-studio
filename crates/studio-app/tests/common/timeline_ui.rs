//! The Timeline panel as a user sees it: a project made through the engine,
//! opened in the Edit layout, and where things are on its Timeline.

use std::path::Path;
use std::time::{Duration, Instant};

use egui::{Pos2, Rect, Shape, pos2, vec2};
use egui_kittest::kittest::Queryable;
use studio_core::api::{Command, Reply};
use studio_core::{
    AssetId, Clip, ClipId, ClipSource, NodeId, Owner, ParamValue, ProjectId, Rational, ShotId,
    SoundLayout, Timeline, TrackId, TrackKind, TrackSound,
};

use super::TestRoot;
use super::shot::{Shot, until_finished, yielded};
use super::sounds::{self, RATE};
use super::ui::UiHarness;

/// The zoom the panel opens at, in points per second: 4 a frame at 24 fps.
pub const ZOOM: f32 = 96.0;

pub fn r(num: i64, den: u32) -> Rational {
    Rational::new(num, den).unwrap()
}

/// Opens a project in the Edit layout after `setup` has built it through the
/// engine, as a project the user made earlier.
pub fn open_project<'a>(setup: impl FnOnce(&TestRoot, ProjectId)) -> UiHarness<'a> {
    open_project_in(UiHarness::open(), setup)
}

/// [`open_project`] in the workspace that is `ui`.
pub fn open_project_in<'a>(
    mut ui: UiHarness<'a>,
    setup: impl FnOnce(&TestRoot, ProjectId),
) -> UiHarness<'a> {
    let (project, bundle, _) = ui.root.create("Pilot", "");
    setup(&ui.root, project);
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    ui.click("Edit");
    ui
}

/// A Shot named `name` in a Scene, with a selected half-second Take.
pub fn shot_with_take<'a>(root: &'a TestRoot, project: ProjectId, name: &str) -> Shot<'a> {
    let shot = Shot::in_project(root, project);
    let (_, events) = shot.run_to_end();
    yielded(&events);
    let scene = root
        .storyboard(project)
        .scenes
        .first()
        .map(|scene| scene.id)
        .unwrap_or_else(|| root.create_scene(project, "Cold open").unwrap());
    for command in [
        Command::MoveShot {
            project,
            shot: shot.shot,
            scene: Some(scene),
            index: None,
        },
        Command::RenameShot {
            project,
            shot: shot.shot,
            name: name.to_owned(),
        },
    ] {
        root.apply(command).unwrap();
    }
    shot
}

/// A Shot of the first Scene named "Narrated", whose Take is only audio.
pub fn narrated(root: &TestRoot, project: ProjectId) -> ShotId {
    let tone = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures")
        .join("tone.wav");
    let asset = root.import(project, tone);
    let scene = root.storyboard(project).scenes[0].id;
    let shot = root.create_shot(project, Some(scene), "Narrated").unwrap();
    take_of(root, project, shot.into(), asset, None);
    shot
}

/// Gives `owner` a Take of `asset` by way of `source`, its Asset source, or a new
/// one.
pub fn take_of(
    root: &TestRoot,
    project: ProjectId,
    owner: Owner,
    asset: AssetId,
    source: Option<NodeId>,
) -> NodeId {
    let asset = ParamValue::Asset(asset);
    let source = match source {
        Some(node) => {
            root.apply(Command::SetParam {
                project,
                owner,
                node,
                name: "asset".to_owned(),
                value: Some(asset),
            })
            .unwrap();
            node
        }
        None => {
            let source = root.add_node(project, owner, "asset_source", [("asset", asset)]);
            root.set_output(project, owner, source);
            source
        }
    };
    let events = root.engine.subscribe();
    let run = root.run(project, owner, None).unwrap();
    yielded(&until_finished(&events, run));
    source
}

pub fn add_track(root: &TestRoot, project: ProjectId) -> TrackId {
    add_track_of(root, project, TrackKind::Video)
}

pub fn add_track_of(root: &TestRoot, project: ProjectId, kind: TrackKind) -> TrackId {
    match root.send(Command::AddTrack { project, kind }) {
        Ok(Reply::TrackAdded { track, .. }) => track,
        other => panic!("expected TrackAdded, got {other:?}"),
    }
}

pub fn follow(shot: ShotId) -> ClipSource {
    ClipSource::Shot {
        shot,
        pinned_take: None,
        output: None,
    }
}

/// Places all of a half-second Take of `shot` on `track` at `start`.
pub fn place(
    root: &TestRoot,
    project: ProjectId,
    track: TrackId,
    shot: ShotId,
    start: Rational,
) -> ClipId {
    place_first(root, project, track, follow(shot), (start, r(1, 2)), false)
}

/// Places the first of `source` on `track`: when it starts there and for how
/// long, and whether it brings its sound.
pub fn place_first(
    root: &TestRoot,
    project: ProjectId,
    track: TrackId,
    source: ClipSource,
    (start, length): (Rational, Rational),
    with_sound: bool,
) -> ClipId {
    match root.send(Command::PlaceClip {
        project,
        track,
        source,
        start,
        in_point: Rational::ZERO,
        out_point: length,
        with_sound,
    }) {
        Ok(Reply::ClipPlaced { clip, .. }) => clip,
        other => panic!("expected ClipPlaced, got {other:?}"),
    }
}

/// Focuses the Timeline and leaves its playback paused at 0, so selecting a
/// Clip does not start playback that moves the playhead while a test drags.
pub fn focus_paused_timeline(ui: &mut UiHarness) {
    let ruler = ui.rect("Timeline ruler");
    ui.click_at(pos2(ruler.left() + ZOOM, ruler.center().y));
    let deadline = Instant::now() + Duration::from_secs(30);
    while ui.harness.state().playback_stream().is_none() {
        ui.settle();
        assert!(
            Instant::now() < deadline,
            "the Timeline playback never started"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    ui.harness.key_press(egui::Key::Space);
    ui.settle();
    ui.harness.key_press(egui::Key::Home);
    ui.settle();
    assert!(ui.has("Playhead 00:00:00:00"));
}

pub fn timeline(ui: &UiHarness) -> Timeline {
    ui.engine_project().1.project.timeline
}

/// Clip `id` as the engine holds it.
pub fn clip(ui: &UiHarness, id: u64) -> Clip {
    let timeline = timeline(ui);
    let (_, clip) = timeline.clip(ClipId(id)).expect("the Clip");
    clip.clone()
}

/// The box of Clip `id` on screen.
pub fn clip_rect(ui: &UiHarness, id: u64) -> egui::Rect {
    ui.harness
        .get_by_label_contains(&format!("Clip {id}:"))
        .rect()
}

/// Where Timeline time `seconds` is in the lane of the Track named `track`.
pub fn at(ui: &UiHarness, track: &str, seconds: f32) -> Pos2 {
    let lane = ui.rect(&format!("Lane of {track}"));
    pos2(lane.left() + seconds * ZOOM, lane.center().y)
}

/// Drags what is at `from` sideways by `points`.
pub fn drag_by(ui: &mut UiHarness, from: Pos2, points: f32) {
    ui.drag_between(from, from + vec2(points, 0.0));
}

/// How many slanted lines are painted within `area`, as over a gap.
pub fn hatching(ui: &UiHarness, area: Rect) -> usize {
    let shapes = ui.harness.output().shapes.iter();
    shapes
        .filter(|clipped| {
            let is_slanted = matches!(&clipped.shape, Shape::LineSegment { points: [a, b], .. }
                if a.x != b.x && a.y != b.y);
            is_slanted && area.expand(1.0).contains_rect(clipped.clip_rect)
        })
        .count()
}

/// Imports a sound of four seconds, named "speech.wav".
pub fn speech(root: &TestRoot, project: ProjectId) -> AssetId {
    sound(root, project, "speech.wav", 4 * RATE)
}

pub fn sound(root: &TestRoot, project: ProjectId, name: &str, samples: u32) -> AssetId {
    let file = root.bundles().join(name);
    let samples: Vec<f32> = (0..samples)
        .map(|at| 0.5 * (at as f32 * 0.05).sin())
        .collect();
    sounds::write(&file, SoundLayout::Mono, &samples);
    root.import(project, file)
}

pub fn add_audio_track(root: &TestRoot, project: ProjectId) -> TrackId {
    add_track_of(root, project, TrackKind::Audio(TrackSound::default()))
}

/// Places the first second of `asset` on `track`.
pub fn place_asset(
    root: &TestRoot,
    project: ProjectId,
    track: TrackId,
    asset: AssetId,
    start: Rational,
    with_sound: bool,
) {
    let source = ClipSource::Asset { asset };
    place_first(root, project, track, source, (start, r(1, 1)), with_sound);
}
