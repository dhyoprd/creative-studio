//! Ticket #82: playing the Timeline in the workspace. Selecting a Clip plays
//! the Timeline on the Preview Viewport; moving a Clip while it plays replans
//! the running session, and the keyboard pauses, homes, steps and seeks it
//! without changing the project's revision.
//!
//! The test Provider stamps every frame, so what the registry's ring holds
//! says which Take and frame the viewport is showing.

mod common;

use std::path::{Path, PathBuf};

use common::TestRoot;
use common::blob;
use common::shot::{Shot, yielded};
use common::ui::UiHarness;
use egui::{Key, pos2, vec2};
use egui_kittest::kittest::Queryable;
use studio_core::api::{Command, Reply};
use studio_core::{
    Clip, ClipId, ClipSource, EditRate, Format, FrameRequest, FrameStreamId, MediaReader,
    ParamValue, PixelFormat, ProjectId, Rational, Revision, ShotId, TakeId, Timeline, TrackId,
    TrackKind,
};
use studio_media::{Decoding, Reader};
use studio_ml::test_provider::{Stamp, read_stamp};
use studio_ui::Selection;

/// The primary Format of the project: small enough to decode quickly.
const WIDTH: u32 = 128;
const HEIGHT: u32 = 96;
/// The project's Edit Rate, in frames per second.
const FPS: u32 = 24;
/// Each Take's length in seconds: long enough that playback is still going
/// after the Timeline is edited while it plays.
const SECONDS: i64 = 4;
/// How many frames each Take holds.
const FRAMES: u32 = (SECONDS as u32) * FPS;
/// The zoom the Timeline panel opens at, in points per second: 4 a frame.
const ZOOM: f32 = 96.0;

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

/// A Shot named `name`, with a selected SECONDS-long Test Provider Take and
/// the seed stamped into its frames.
fn shot_with_take(
    root: &TestRoot,
    bundle: &Path,
    project: ProjectId,
    name: &str,
    reroll: bool,
) -> (ShotId, u64) {
    let shot = Shot::in_project(root, project);
    // `Shot::in_project` names its Shot "Lighthouse".
    if name != "Lighthouse" {
        root.apply(Command::RenameShot {
            project,
            shot: shot.shot,
            name: name.to_owned(),
        })
        .unwrap();
    }
    if reroll {
        root.apply(Command::Reroll {
            project,
            owner: shot.shot.into(),
            node: shot.video,
        })
        .unwrap();
    }
    root.apply(Command::SetParam {
        project,
        owner: shot.shot.into(),
        node: shot.video,
        name: "duration".to_owned(),
        value: Some(ParamValue::Rational(r(SECONDS, 1))),
    })
    .unwrap();
    let (_, events) = shot.run_to_end();
    let take = yielded(&events);
    let (_, selected) = shot.takes();
    assert_eq!(selected, Some(take), "the Run's Take is selected");
    let seed = seed_of(root, bundle, project, shot.shot, take);
    (shot.shot, seed)
}

fn add_track(root: &TestRoot, project: ProjectId) -> TrackId {
    match root.send(Command::AddTrack {
        project,
        kind: TrackKind::Video,
    }) {
        Ok(Reply::TrackAdded { track, .. }) => track,
        other => panic!("expected TrackAdded, got {other:?}"),
    }
}

/// Places `shot`'s Take on `track` at `start`, for `out_point` seconds.
fn place(
    root: &TestRoot,
    project: ProjectId,
    track: TrackId,
    shot: ShotId,
    start: Rational,
    out_point: Rational,
) -> ClipId {
    match root.send(Command::PlaceClip {
        project,
        track,
        source: ClipSource::Shot {
            shot,
            pinned_take: None,
            output: None,
        },
        start,
        in_point: Rational::ZERO,
        out_point,
        with_sound: false,
    }) {
        Ok(Reply::ClipPlaced { clip, .. }) => clip,
        other => panic!("expected ClipPlaced, got {other:?}"),
    }
}

fn revision(ui: &UiHarness) -> Revision {
    ui.engine_project().1.revision
}

fn timeline(ui: &UiHarness) -> Timeline {
    ui.engine_project().1.project.timeline
}

/// Clip `id` as the engine holds it.
fn clip(ui: &UiHarness, id: ClipId) -> Clip {
    let timeline = timeline(ui);
    let (_, clip) = timeline.clip(id).expect("the Clip");
    clip.clone()
}

/// The box of Clip `id` on screen.
fn clip_rect(ui: &UiHarness, id: ClipId) -> egui::Rect {
    ui.harness
        .get_by_label_contains(&format!("Clip {id}:"))
        .rect()
}

/// The time shown on `stream`'s ring and the stamp of its frame, if the
/// registry holds both.
fn shown_stamp(ui: &UiHarness, stream: FrameStreamId) -> Option<(Rational, Stamp)> {
    let frame = ui.root.previews.read_back(stream)?;
    let stamp = read_stamp(&frame)?;
    Some((frame.pts, stamp))
}

/// The Take's frame showing at `time` seconds into it.
fn frame_at(time: Rational) -> Option<u32> {
    if time < Rational::ZERO {
        return None;
    }
    let frames = i128::from(time.num()) * i128::from(FPS) / i128::from(time.den());
    u32::try_from(frames).ok()
}

/// What the Timeline shows before the edit: Clip 1 from 0 to SECONDS, then
/// Clip 2 from SECONDS to 2 * SECONDS.
fn initial_stamp(pts: Rational, first_seed: u64, second_seed: u64) -> Option<Stamp> {
    let length = r(SECONDS, 1);
    let (seed, into) = if pts < length {
        (first_seed, pts)
    } else {
        let into = pts.checked_sub(length)?;
        if into >= length {
            return None;
        }
        (second_seed, into)
    };
    Some(Stamp {
        seed,
        frame: frame_at(into)?,
    })
}

#[test]
fn moving_a_clip_while_the_timeline_plays_replans_it_and_paused_seeks_show_the_moved_clip() {
    let mut ui = UiHarness::open();
    let (project, bundle) = create(&ui.root);
    let (first_shot, first_seed) = shot_with_take(&ui.root, &bundle, project, "Lighthouse", false);
    let (second_shot, second_seed) = shot_with_take(&ui.root, &bundle, project, "Harbour", true);
    assert_ne!(
        first_seed, second_seed,
        "the two Takes must be distinguishable by their stamps"
    );

    let track = add_track(&ui.root, project);
    let whole = r(SECONDS, 1);
    let first_clip = place(&ui.root, project, track, first_shot, Rational::ZERO, whole);
    let second_clip = place(&ui.root, project, track, second_shot, whole, whole);

    // Reopen the bundle in the workspace, as the user who made it would.
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    ui.click("Edit");
    assert!(
        ui.mentions("Clip 1:"),
        "the Timeline is not visible in the Edit preset"
    );
    assert!(ui.mentions("Clip 2:"), "Clip 2 is not on the Timeline");

    let before = revision(&ui);

    // Selecting Clip 1 starts playing the Timeline from its playhead.
    ui.click_at(clip_rect(&ui, first_clip).center());
    assert_eq!(
        ui.harness.state().selection(),
        Selection::Clip(first_clip),
        "clicking Clip 1 selects it"
    );
    ui.wait_until("Timeline playback to show a stamped frame", |ui| {
        ui.harness.state().playback_stream().is_some_and(|stream| {
            shown_stamp(ui, stream).is_some_and(|(pts, stamp)| {
                initial_stamp(pts, first_seed, second_seed) == Some(stamp)
            })
        })
    });
    let stream = ui
        .harness
        .state()
        .playback_stream()
        .expect("the Timeline's playback stream");
    let (_, stamp) = shown_stamp(&ui, stream).expect("the showing frame");
    assert!(
        stamp.frame < FRAMES,
        "frame {} is outside the Take's {FRAMES} frames",
        stamp.frame
    );
    assert_eq!(
        revision(&ui),
        before,
        "starting Timeline playback bumps no revision"
    );

    // Move Clip 2 two seconds later while the Timeline plays.
    let from = clip_rect(&ui, second_clip).center();
    ui.drag_between(from, from + vec2(2.0 * ZOOM, 0.0));
    let moved_start = r(SECONDS + 2, 1);
    assert_eq!(
        clip(&ui, second_clip).start,
        moved_start,
        "Clip 2 did not land where it was dragged"
    );
    let after_move = Revision(before.0 + 1);
    assert_eq!(
        revision(&ui),
        after_move,
        "only the MoveClip mutation bumps the revision"
    );
    assert_eq!(
        ui.harness.state().playback_stream(),
        Some(stream),
        "editing the Timeline keeps the playing stream"
    );

    // Space pauses playback.
    ui.harness.key_press(Key::Space);
    ui.settle();
    assert_eq!(revision(&ui), after_move, "pausing bumps no revision");

    // Home seeks the paused Timeline back to Clip 1's first frame.
    let first_frame = Stamp {
        seed: first_seed,
        frame: 0,
    };
    ui.harness.key_press(Key::Home);
    ui.settle();
    ui.wait_until("Home to show Clip 1's first frame", |ui| {
        shown_stamp(ui, stream)
            .is_some_and(|(pts, stamp)| pts == Rational::ZERO && stamp == first_frame)
    });
    assert_eq!(revision(&ui), after_move, "seeking Home bumps no revision");

    // ArrowRight steps one frame into Clip 1.
    let one_frame = r(1, FPS);
    let second_frame = Stamp {
        seed: first_seed,
        frame: 1,
    };
    ui.harness.key_press(Key::ArrowRight);
    ui.settle();
    ui.wait_until("ArrowRight to show Clip 1's second frame", |ui| {
        shown_stamp(ui, stream)
            .is_some_and(|(pts, stamp)| pts == one_frame && stamp == second_frame)
    });
    assert_eq!(revision(&ui), after_move, "stepping bumps no revision");

    // Clicking the ruler seeks to a frame of the moved Clip 2.
    let frame_into_clip: u32 = 5;
    let target = moved_start
        .checked_add(r(i64::from(frame_into_clip), FPS))
        .unwrap();
    let target_stamp = Stamp {
        seed: second_seed,
        frame: frame_into_clip,
    };
    let ruler = ui.rect("Timeline ruler");
    let x =
        ruler.left() + (SECONDS + 2) as f32 * ZOOM + frame_into_clip as f32 * (ZOOM / FPS as f32);
    ui.click_at(pos2(x, ruler.center().y));
    ui.wait_until("the ruler seek to show Clip 2's moved frame", |ui| {
        shown_stamp(ui, stream).is_some_and(|(pts, stamp)| pts == target && stamp == target_stamp)
    });
    assert_eq!(
        revision(&ui),
        after_move,
        "seeking with the ruler bumps no revision"
    );

    // End seeks to the Timeline's last frame, which is the moved Clip 2's last.
    let timeline_end = r(SECONDS * 2 + 2, 1);
    let last = timeline_end.checked_sub(r(1, FPS)).unwrap();
    let last_stamp = Stamp {
        seed: second_seed,
        frame: FRAMES - 1,
    };
    ui.harness.key_press(Key::End);
    ui.settle();
    ui.wait_until("End to show the Timeline's last frame", |ui| {
        shown_stamp(ui, stream).is_some_and(|(pts, stamp)| pts == last && stamp == last_stamp)
    });
    assert_eq!(revision(&ui), after_move, "End bumps no revision");
}
