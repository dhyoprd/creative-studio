//! The Timeline panel of the desktop workspace (#81): seeding a first cut,
//! placing, moving, trimming, pinning and removing Clips. Every gesture is
//! driven through the headless UI, and its result is read back from the
//! engine through the API snapshot.

mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use common::TestRoot;
use common::shot::{Shot, until_finished, yielded};
use common::ui::UiHarness;
use egui::{Pos2, pos2, vec2};
use egui_kittest::kittest::Queryable;
use studio_core::api::{Command, Event, Reply};
use studio_core::{
    Clip, ClipId, ClipSource, ParamValue, ProjectId, Rational, ShotId, TakeId, Timeline, TrackId,
    TrackKind,
};

/// The zoom the panel opens at, in points per second: 4 a frame at 24 fps.
const ZOOM: f32 = 96.0;

fn r(num: i64, den: u32) -> Rational {
    Rational::new(num, den).unwrap()
}

/// Opens a project in the Edit layout after `setup` has built it through the
/// engine, as a project the user made earlier.
fn open_project<'a>(setup: impl FnOnce(&TestRoot, ProjectId)) -> UiHarness<'a> {
    let mut ui = UiHarness::open();
    let (project, bundle, _) = ui.root.create("Pilot", "");
    setup(&ui.root, project);
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    ui.click("Edit");
    ui
}

/// A Shot named `name` in a Scene, with a selected half-second Take.
fn shot_with_take<'a>(root: &'a TestRoot, project: ProjectId, name: &str) -> Shot<'a> {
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

fn add_track(root: &TestRoot, project: ProjectId) -> TrackId {
    match root.send(Command::AddTrack {
        project,
        kind: TrackKind::Video,
    }) {
        Ok(Reply::TrackAdded { track, .. }) => track,
        other => panic!("expected TrackAdded, got {other:?}"),
    }
}

/// Places all of a half-second Take of `shot` on `track` at `start`.
fn place(
    root: &TestRoot,
    project: ProjectId,
    track: TrackId,
    shot: ShotId,
    start: Rational,
) -> ClipId {
    match root.send(Command::PlaceClip {
        project,
        track,
        source: follow(shot),
        start,
        in_point: Rational::ZERO,
        out_point: r(1, 2),
        with_sound: false,
    }) {
        Ok(Reply::ClipPlaced { clip, .. }) => clip,
        other => panic!("expected ClipPlaced, got {other:?}"),
    }
}

fn follow(shot: ShotId) -> ClipSource {
    ClipSource::Shot {
        shot,
        pinned_take: None,
        output: None,
    }
}

/// Focuses the Timeline and leaves its playback paused at 0, so selecting a
/// Clip does not start playback that moves the playhead while a test drags.
fn focus_paused_timeline(ui: &mut UiHarness) {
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

/// A project whose one Track holds Clip 1 from 0 and Clip 2 from 2 s, each
/// half a second long, as it is when just opened: nothing plays yet.
fn open_two_clips<'a>() -> UiHarness<'a> {
    open_project(|root, project| {
        let shot = shot_with_take(root, project, "Lighthouse");
        let track = add_track(root, project);
        place(root, project, track, shot.shot, r(0, 1));
        place(root, project, track, shot.shot, r(2, 1));
    })
}

/// [`open_two_clips`], with the Timeline's playback paused at 0.
fn two_clips<'a>() -> UiHarness<'a> {
    let mut ui = open_two_clips();
    focus_paused_timeline(&mut ui);
    ui
}

fn timeline(ui: &UiHarness) -> Timeline {
    ui.engine_project().1.project.timeline
}

/// Clip `id` as the engine holds it.
fn clip(ui: &UiHarness, id: u64) -> Clip {
    let timeline = timeline(ui);
    let (_, clip) = timeline.clip(ClipId(id)).expect("the Clip");
    clip.clone()
}

/// The box of Clip `id` on screen.
fn clip_rect(ui: &UiHarness, id: u64) -> egui::Rect {
    ui.harness
        .get_by_label_contains(&format!("Clip {id}:"))
        .rect()
}

/// Where Timeline time `seconds` is in the lane of the Track named `track`.
fn at(ui: &UiHarness, track: &str, seconds: f32) -> Pos2 {
    let lane = ui.rect(&format!("Lane of {track}"));
    pos2(lane.left() + seconds * ZOOM, lane.center().y)
}

/// Drags what is at `from` sideways by `points`.
fn drag_by(ui: &mut UiHarness, from: Pos2, points: f32) {
    ui.drag_between(from, from + vec2(points, 0.0));
}

#[test]
fn seeding_makes_a_first_cut_says_what_it_skipped_and_undoes_in_one_step() {
    let mut shots = Vec::new();
    let mut ui = open_project(|root, project| {
        shots.push(shot_with_take(root, project, "Lighthouse").shot);
        let scene = root.storyboard(project).scenes[0].id;
        root.create_shot(project, Some(scene), "Unmade").unwrap();
        shots.push(shot_with_take(root, project, "Harbour").shot);
    });

    ui.click("Seed Timeline");

    let seeded = timeline(&ui);
    let [track] = &seeded.tracks[..] else {
        panic!("expected one Track, got {seeded:?}");
    };
    let cut: Vec<_> = track
        .clips
        .iter()
        .map(|clip| (clip.source.clone(), clip.start))
        .collect();
    assert_eq!(
        cut,
        [(follow(shots[0]), r(0, 1)), (follow(shots[1]), r(1, 2)),]
    );
    assert!(ui.mentions("no Take yet: “Unmade”"));
    assert!(ui.mentions("Clip 1: Lighthouse, Take 1"));
    assert!(ui.mentions("Clip 2: Harbour, Take 2"));

    ui.command(egui::Key::Z);

    assert_eq!(timeline(&ui), Timeline::default());
    assert!(ui.has("No Clips yet"));
}

/// A Shot of the first Scene named "Narrated", whose Take is only audio.
fn narrated(root: &TestRoot, project: ProjectId) -> ShotId {
    let tone = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures")
        .join("tone.wav");
    let asset = ParamValue::Asset(root.import(project, tone));
    let scene = root.storyboard(project).scenes[0].id;
    let shot = root.create_shot(project, Some(scene), "Narrated").unwrap();
    let source = root.add_node(project, shot, "asset_source", [("asset", asset)]);
    root.set_output(project, shot, source);
    let events = root.engine.subscribe();
    let run = root.run(project, shot, None).unwrap();
    yielded(&until_finished(&events, run));
    shot
}

#[test]
fn seeding_says_which_shots_it_skipped_for_being_only_audio() {
    let mut ui = open_project(|root, project| {
        shot_with_take(root, project, "Lighthouse");
        let scene = root.storyboard(project).scenes[0].id;
        root.create_shot(project, Some(scene), "Unmade").unwrap();
        narrated(root, project);
    });

    ui.click("Seed Timeline");

    assert_eq!(timeline(&ui).tracks[0].clips.len(), 1);
    assert!(ui.mentions("Skipped, with no Take yet: “Unmade”."));
    assert!(ui.mentions("Skipped, as audio can't be placed on the Timeline yet: “Narrated”."));
}

#[test]
fn audio_let_go_over_a_track_is_refused_with_the_reason() {
    let mut ui = open_project(|root, project| {
        shot_with_take(root, project, "Lighthouse");
        narrated(root, project);
        add_track(root, project);
    });
    ui.click("Storyboard");

    let to = at(&ui, "Video 1", 1.0);
    ui.drag_to("Narrated", to);

    assert!(timeline(&ui).tracks[0].clips.is_empty());
    assert!(ui.mentions("holds only audio, which has no picture to place on the Timeline"));
}

#[test]
fn a_dragged_clip_lands_on_a_frame() {
    let mut ui = two_clips();

    // 50¼ frames' worth.
    let from = clip_rect(&ui, 2).center();
    drag_by(&mut ui, from, 201.0);

    // 2 s and 50 frames.
    assert_eq!(clip(&ui, 2).start, r(49, 12));
}

#[test]
fn a_clip_dragged_near_another_clips_edge_lands_against_it() {
    let mut ui = two_clips();

    // Its start would be 5 points past Clip 1's end.
    let from = clip_rect(&ui, 2).center();
    drag_by(&mut ui, from, -1.5 * ZOOM + 5.0);

    assert_eq!(clip(&ui, 2).start, r(1, 2));
}

#[test]
fn a_clip_dragged_near_the_playhead_lands_on_it() {
    let mut ui = two_clips();
    let ruler = ui.rect("Timeline ruler");
    ui.click_at(pos2(ruler.left() + 1.25 * ZOOM, ruler.center().y));
    assert!(ui.has("Playhead 00:00:01:06"));

    let from = clip_rect(&ui, 2).center();
    drag_by(&mut ui, from, -0.75 * ZOOM + 5.0);

    assert_eq!(clip(&ui, 2).start, r(5, 4));
}

/// As when the Timeline plays while the Clip is held, which taking hold of a
/// Clip can start.
#[test]
fn a_trim_does_not_catch_on_a_playhead_that_moved_while_it_was_held() {
    let mut ui = two_clips();
    let head = clip_rect(&ui, 1).left_center() + vec2(2.0, 0.0);
    let to = head + vec2(5.0 * ZOOM / 24.0, 0.0);

    ui.harness.hover_at(head);
    ui.harness.run_ok();
    ui.harness.drag_at(head);
    ui.harness.run_ok();
    ui.harness.hover_at(to);
    ui.harness.run_ok();
    // One frame past where it is held.
    for _ in 0..6 {
        ui.harness.key_press(egui::Key::ArrowRight);
        ui.settle();
    }
    ui.wait_until("the playhead to move", |ui| ui.has("Playhead 00:00:00:06"));
    ui.harness.drop_at(to);
    ui.harness.run_ok();
    ui.settle();

    assert_eq!(clip(&ui, 1).in_point, r(5, 24));
}

#[test]
fn a_clip_clicked_after_the_timeline_ended_plays_it_from_the_start() {
    let mut ui = open_two_clips();
    ui.click_at(clip_rect(&ui, 1).center());
    ui.wait_until("the Timeline to play", |ui| {
        ui.harness.state().playback_stream().is_some()
    });
    ui.wait_until("the Timeline to end", |ui| {
        ui.harness.state().playback_stream().is_none()
    });

    let events = ui.root.engine.subscribe();
    ui.click_at(clip_rect(&ui, 2).center());
    let mut position = None;
    ui.wait_until("playback to say where it is", |_| {
        position = position.or_else(|| {
            std::iter::from_fn(|| events.try_recv().ok()).find_map(|event| match event {
                Event::PlaybackPosition { pts, .. } => Some(pts),
                _ => None,
            })
        });
        position.is_some()
    });

    assert_eq!(position, Some(Rational::ZERO));
}

#[test]
fn a_move_that_would_overlap_snaps_back_and_says_why() {
    let mut ui = two_clips();
    let (before, rect) = (timeline(&ui), clip_rect(&ui, 2));

    drag_by(&mut ui, rect.center(), -1.75 * ZOOM);

    assert_eq!(timeline(&ui), before);
    assert_eq!(clip_rect(&ui, 2), rect);
    assert!(ui.mentions("Moving the Clip failed"));
    assert!(ui.mentions("overlap"));
}

#[test]
fn a_clip_is_dragged_to_another_track_without_leaving_its_time() {
    let mut ui = two_clips();
    ui.click("Add Track");
    let top = timeline(&ui).tracks[1].id;

    let from = clip_rect(&ui, 2).center();
    let to = at(&ui, "Video 2", 0.0);
    ui.drag_between(from, pos2(from.x, to.y));

    let timeline = timeline(&ui);
    let (track, moved) = timeline.clip(ClipId(2)).unwrap();
    assert_eq!((track, moved.start), (top, r(2, 1)));
}

#[test]
fn dragging_an_edge_trims_the_clip_where_it_starts() {
    let mut ui = two_clips();

    let tail = clip_rect(&ui, 2).right_center() - vec2(2.0, 0.0);
    // 4¼ frames' worth, landing on the fourth.
    drag_by(&mut ui, tail, -17.0);
    let head = clip_rect(&ui, 1).left_center() + vec2(2.0, 0.0);
    drag_by(&mut ui, head, 16.0);

    // Four frames off each.
    let (first, second) = (clip(&ui, 1), clip(&ui, 2));
    assert_eq!(
        (second.start, second.in_point, second.out_point),
        (r(2, 1), r(0, 1), r(1, 3))
    );
    assert_eq!(
        (first.start, first.in_point, first.out_point),
        (r(0, 1), r(1, 6), r(1, 2))
    );
}

#[test]
fn a_drag_of_one_frame_moves_the_clip_one_frame() {
    let mut ui = two_clips();

    let from = clip_rect(&ui, 2).center();
    drag_by(&mut ui, from, ZOOM / 24.0);

    assert_eq!(clip(&ui, 2).start, r(49, 24));
}

/// The one linked with it has the same edges, and comes along.
#[test]
fn a_linked_clip_does_not_catch_on_the_one_it_is_linked_with() {
    let mut ui = open_project(|root, project| {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures");
        let asset = root.import(project, fixtures.join("counter-sound.webm"));
        let track = add_track(root, project);
        let placed = root.send(Command::PlaceClip {
            project,
            track,
            source: ClipSource::Asset { asset },
            start: r(2, 1),
            in_point: Rational::ZERO,
            out_point: r(1, 1),
            with_sound: true,
        });
        let sound = matches!(placed, Ok(Reply::ClipPlaced { sound: Some(_), .. }));
        assert!(sound, "{placed:?}");
    });
    focus_paused_timeline(&mut ui);

    let from = clip_rect(&ui, 1).center();
    drag_by(&mut ui, from, ZOOM / 24.0);

    let starts = [1, 2].map(|id| clip(&ui, id).start);
    assert_eq!(starts, [r(49, 24); 2]);
}

#[test]
fn a_clip_let_go_outside_the_timeline_stays_where_it_was() {
    let mut ui = two_clips();
    let (before, revision) = (timeline(&ui), ui.engine_project().1.revision);

    let from = clip_rect(&ui, 2).center();
    let elsewhere = ui.rect("Inspector").center() + vec2(0.0, 150.0);
    ui.drag_between(from, elsewhere);

    assert_eq!(timeline(&ui), before);
    assert_eq!(ui.engine_project().1.revision, revision);
}

#[test]
fn a_trimmed_edge_near_the_playhead_lands_on_it() {
    let mut ui = two_clips();
    let ruler = ui.rect("Timeline ruler");
    ui.click_at(pos2(ruler.left() + 2.25 * ZOOM, ruler.center().y));

    let tail = clip_rect(&ui, 2).right_center() - vec2(2.0, 0.0);
    drag_by(&mut ui, tail, -0.25 * ZOOM + 5.0);

    assert_eq!(clip(&ui, 2).out_point, r(1, 4));
}

#[test]
fn a_trimmed_edge_near_another_clips_edge_lands_on_it() {
    let mut ui = two_clips();

    // Clip 1's end, taken up to where Clip 2 starts.
    let tail = clip_rect(&ui, 1).right_center() - vec2(2.0, 0.0);
    drag_by(&mut ui, tail, 1.5 * ZOOM - 5.0);

    assert_eq!(clip(&ui, 1).out_point, r(2, 1));
}

#[test]
fn seeding_with_nothing_to_place_says_so_and_changes_nothing() {
    let mut ui = open_project(|_, _| {});
    let revision = ui.engine_project().1.revision;

    ui.click("Seed Timeline");

    assert!(ui.mentions("Nothing to seed: no Shot in a Scene is waiting"));
    assert_eq!(ui.engine_project().1.revision, revision);
}

#[test]
fn a_refused_trim_says_why_and_changes_nothing() {
    let mut ui = two_clips();
    let before = timeline(&ui);

    // Before the start of its media.
    let head = clip_rect(&ui, 2).left_center() + vec2(2.0, 0.0);
    drag_by(&mut ui, head, -16.0);

    assert_eq!(timeline(&ui), before);
    assert!(ui.mentions("Trimming the Clip failed"));
}

#[test]
fn a_selected_clip_is_pinned_to_the_take_it_shows_and_unpinned() {
    let mut ui = two_clips();
    ui.click_at(clip_rect(&ui, 1).center());

    ui.click("Pin Clip");

    let pinned = ClipSource::Shot {
        shot: ShotId(1),
        pinned_take: Some(TakeId(1)),
        output: None,
    };
    assert_eq!(clip(&ui, 1).source, pinned);
    assert!(ui.mentions("Clip 1: Lighthouse, Take 1, pinned"));

    ui.click("Unpin Clip");

    assert_eq!(clip(&ui, 1).source, follow(ShotId(1)));
}

#[test]
fn a_selected_clip_is_removed_by_the_button_or_the_delete_key() {
    let mut ui = two_clips();

    ui.click_at(clip_rect(&ui, 1).center());
    ui.click("Remove Clip");
    ui.click_at(clip_rect(&ui, 2).center());
    ui.harness.key_press(egui::Key::Delete);
    ui.settle();

    assert!(timeline(&ui).tracks[0].clips.is_empty());
}

/// Types `text` over what the Inspector's box named `label` holds, and lets
/// go of it.
fn enter(ui: &mut UiHarness, label: &str, text: &str) {
    ui.click(label);
    ui.harness.get_by_label(label).type_text(text);
    ui.settle();
    ui.harness.key_press(egui::Key::Enter);
    ui.settle();
}

#[test]
fn the_inspector_edits_a_selected_clips_times_in_timecode() {
    let mut ui = two_clips();
    ui.click_at(clip_rect(&ui, 2).center());
    assert_eq!(ui.harness.state().selection().shot(), None);
    assert!(ui.has("Clip 2 · Lighthouse"));

    enter(&mut ui, "Clip start", "00:00:03:12");
    enter(&mut ui, "Clip in", "3");
    enter(&mut ui, "Clip out", "9");

    let edited = clip(&ui, 2);
    assert_eq!(
        (edited.start, edited.in_point, edited.out_point),
        (r(7, 2), r(1, 8), r(3, 8))
    );

    enter(&mut ui, "Clip out", "soon");

    assert_eq!(clip(&ui, 2).out_point, r(3, 8));
    assert!(ui.mentions("is not a timecode"));
}

#[test]
fn the_inspector_pins_a_clip_to_any_of_its_shots_takes() {
    let mut ui = two_clips();
    ui.click_at(clip_rect(&ui, 1).center());

    ui.click("Clip Take");
    ui.click("Pin to Take 1");

    assert_eq!(
        clip(&ui, 1).source,
        ClipSource::Shot {
            shot: ShotId(1),
            pinned_take: Some(TakeId(1)),
            output: None
        }
    );

    ui.click("Clip Take");
    ui.click("Follows the selected Take");

    assert_eq!(clip(&ui, 1).source, follow(ShotId(1)));
}

#[test]
fn a_shot_dropped_from_the_storyboard_is_placed_where_it_lands() {
    let mut ui = open_project(|root, project| {
        shot_with_take(root, project, "Lighthouse");
    });
    ui.click("Add Track");
    ui.click("Storyboard");

    let to = at(&ui, "Video 1", 1.0);
    ui.drag_to("Lighthouse", to);

    let [placed] = &timeline(&ui).tracks[0].clips[..] else {
        panic!("expected one Clip");
    };
    assert_eq!(placed.source, follow(ShotId(1)));
    assert_eq!(
        (placed.start, placed.in_point, placed.out_point),
        (r(1, 1), r(0, 1), r(1, 2))
    );
    // It stayed in its Scene.
    assert_eq!(
        ui.engine_project().1.project.storyboard.scenes[0]
            .shots
            .len(),
        1
    );
}

/// As when the Timeline plays while the Shot is held.
#[test]
fn a_shot_does_not_catch_on_a_playhead_that_moved_while_it_was_held() {
    let mut ui = two_clips();
    ui.click("Storyboard");
    let card = ui.rect("Lighthouse").center();
    let to = at(&ui, "Video 1", 25.0 / 24.0);

    ui.harness.hover_at(card);
    ui.harness.run_ok();
    ui.harness.drag_at(card);
    ui.harness.run_ok();
    ui.harness.hover_at(to);
    ui.harness.run_ok();
    // One frame short of where it is held.
    for _ in 0..24 {
        ui.harness.key_press(egui::Key::ArrowRight);
        ui.settle();
    }
    ui.wait_until("the playhead to move", |ui| ui.has("Playhead 00:00:01:00"));
    ui.harness.drop_at(to);
    ui.harness.run_ok();
    ui.settle();

    assert_eq!(clip(&ui, 3).start, r(25, 24));
}

#[test]
fn an_asset_dropped_from_the_assets_panel_is_placed_where_it_lands() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures/quadrants.png");
    let mut ui = open_project(|root, project| {
        root.import(project, fixture);
    });
    ui.click("Add Track");

    let to = at(&ui, "Video 1", 0.5);
    ui.drag_to("quadrants.png", to);

    let [placed] = &timeline(&ui).tracks[0].clips[..] else {
        panic!("expected one Clip");
    };
    assert!(matches!(placed.source, ClipSource::Asset { .. }));
    // A still is placed for five seconds.
    assert_eq!((placed.start, placed.out_point), (r(1, 2), r(5, 1)));
    assert!(ui.mentions("Clip 1: quadrants.png, Asset"));
}

#[test]
fn a_clip_longer_than_its_take_shows_where_the_gap_begins() {
    let mut ui = open_project(|root, project| {
        let shot = shot_with_take(root, project, "Lighthouse");
        let track = add_track(root, project);
        place(root, project, track, shot.shot, r(0, 1));
        root.apply(Command::SetParam {
            project,
            owner: shot.shot.into(),
            node: shot.video,
            name: "duration".to_owned(),
            value: Some(ParamValue::Rational(r(1, 4))),
        })
        .unwrap();
        yielded(&shot.run_to_end().1);
    });

    assert!(ui.mentions("Clip 1: Lighthouse, Take 2, gap from 00:00:00:06"));
    assert_eq!(clip(&ui, 1).out_point, r(1, 2), "its points stand");

    ui.click_at(clip_rect(&ui, 1).center());
    ui.click("Clip Take");
    ui.click("Pin to Take 1");

    assert!(!ui.mentions("gap from"));
}

#[test]
fn zooming_changes_how_wide_time_is_drawn_and_not_the_project() {
    let mut ui = two_clips();
    let revision = ui.engine_project().1.revision;
    let before = clip_rect(&ui, 1);
    let width = before.width();
    assert_eq!(width, 0.5 * ZOOM);

    ui.click("Zoom in");

    // The playhead, at 0 where Clip 1 starts, stays where it was.
    let zoomed = clip_rect(&ui, 1);
    assert_eq!(
        (zoomed.left(), zoomed.width()),
        (before.left(), 1.5 * width)
    );
    ui.click("Zoom out");
    assert_eq!(clip_rect(&ui, 1).width(), width);
    assert_eq!(ui.engine_project().1.revision, revision);
}
