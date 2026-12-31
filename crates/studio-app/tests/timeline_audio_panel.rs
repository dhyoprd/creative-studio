//! Sound in the Timeline panel (#259): audio Tracks and the waveforms of their
//! Clips, pictures that bring their sound, and linked Clips. Every gesture is
//! driven through the headless UI, and its result is read back from the engine
//! through the API snapshot.

mod common;

use std::path::Path;

use common::TestRoot;
use common::sounds::{self, RATE};
use common::timeline_ui::{
    ZOOM, add_track, add_track_of, at, clip, clip_rect, drag_by, focus_paused_timeline, hatching,
    narrated, open_project, place, place_first, r, shot_with_take, timeline,
};
use common::ui::UiHarness;
use egui::{Rect, Shape, vec2};
use studio_core::{
    AssetId, ClipId, ClipSource, ProjectId, Rational, SoundLayout, TrackId, TrackKind, TrackSound,
};

/// Imports a sound of four seconds, named "speech.wav".
fn speech(root: &TestRoot, project: ProjectId) -> AssetId {
    sound(root, project, "speech.wav", 4 * RATE)
}

fn sound(root: &TestRoot, project: ProjectId, name: &str, samples: u32) -> AssetId {
    let file = root.bundles().join(name);
    let samples: Vec<f32> = (0..samples)
        .map(|at| 0.5 * (at as f32 * 0.05).sin())
        .collect();
    sounds::write(&file, SoundLayout::Mono, &samples);
    root.import(project, file)
}

/// Imports a video of one second that has sound.
fn talking(root: &TestRoot, project: ProjectId) -> AssetId {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures");
    root.import(project, fixtures.join("counter-sound.webm"))
}

fn add_audio_track(root: &TestRoot, project: ProjectId) -> TrackId {
    add_track_of(root, project, TrackKind::Audio(TrackSound::default()))
}

/// Places the first second of `asset` on `track`.
fn place_asset(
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

/// A video at 2 s as Clip 1 on "Video 1", with its sound as Clip 2, linked
/// with it, on "Audio 1".
fn linked_pair<'a>() -> UiHarness<'a> {
    let mut ui = open_project(|root, project| {
        let asset = talking(root, project);
        let track = add_track(root, project);
        place_asset(root, project, track, asset, r(2, 1), true);
    });
    focus_paused_timeline(&mut ui);
    ui
}

fn starts(ui: &UiHarness) -> [Rational; 2] {
    [1, 2].map(|id| clip(ui, id).start)
}

fn links(ui: &UiHarness) -> [Option<ClipId>; 2] {
    [1, 2].map(|id| clip(ui, id).linked)
}

/// Where the bars of a waveform are painted within `area`.
fn waveform(ui: &UiHarness, area: Rect) -> Option<Rect> {
    let shapes = ui.harness.output().shapes.iter();
    let bars = shapes.filter_map(|clipped| match &clipped.shape {
        Shape::Mesh(mesh) if mesh.vertices.len() >= 4 * 20 => Some(mesh.calc_bounds()),
        _ => None,
    });
    bars.filter(|bars| area.expand(1.0).contains_rect(*bars))
        .reduce(Rect::union)
}

#[test]
fn an_audio_track_is_added_stereo_or_mono_below_the_video() {
    let mut ui = open_project(|_, _| {});

    ui.click("Add audio Track");
    ui.click("Mono");
    ui.click("Add Track");
    ui.click("Add audio Track");
    ui.click("Stereo");
    ui.click("Add Track");

    let kinds: Vec<_> = timeline(&ui)
        .tracks
        .iter()
        .map(|track| track.kind)
        .collect();
    let audio = |layout| TrackKind::Audio(TrackSound::plain(layout));
    assert_eq!(
        kinds,
        [
            audio(SoundLayout::Mono),
            TrackKind::Video,
            audio(SoundLayout::Stereo),
            TrackKind::Video,
        ]
    );
    let tops = ["Video 2", "Video 1", "Audio 1", "Audio 2"].map(|track| at(&ui, track, 0.0).y);
    assert!(tops.is_sorted(), "{tops:?}");
    assert!(ui.mentions("Mono"));
}

#[test]
fn a_sound_dropped_on_an_audio_track_is_placed_there_with_its_waveform() {
    let mut ui = open_project(|root, project| {
        speech(root, project);
        add_audio_track(root, project);
    });

    let to = at(&ui, "Audio 1", 1.0);
    ui.drag_to("speech.wav", to);

    let placed = clip(&ui, 1);
    assert_eq!((placed.start, placed.out_point), (r(1, 1), r(4, 1)));
    assert_eq!(placed.linked, None);
    assert!(ui.has("Clip 1: speech.wav, Asset"));
    ui.wait_until("the waveform", |ui| {
        waveform(ui, clip_rect(ui, 1)).is_some()
    });
}

#[test]
fn a_shot_that_is_only_audio_goes_on_an_audio_track() {
    let mut ui = open_project(|root, project| {
        shot_with_take(root, project, "Lighthouse");
        narrated(root, project);
        add_audio_track(root, project);
    });
    ui.click("Storyboard");

    let to = at(&ui, "Audio 1", 1.0);
    ui.drag_to("Narrated", to);

    assert_eq!(clip(&ui, 1).start, r(1, 1));
    assert!(ui.mentions("Clip 1: Narrated, Take"));
}

#[test]
fn the_waveform_follows_zoom_and_trim() {
    let mut ui = open_project(|root, project| {
        let asset = speech(root, project);
        let track = add_audio_track(root, project);
        place_asset(root, project, track, asset, r(0, 1), false);
    });
    focus_paused_timeline(&mut ui);
    let across = |ui: &mut UiHarness| {
        let mut found = None;
        ui.wait_until("a waveform as wide as the Clip", |ui| {
            let area = clip_rect(ui, 1);
            found = waveform(ui, area);
            found.is_some_and(|bars| (bars.width() - area.width()).abs() < 1.5)
        });
        found.unwrap().width()
    };
    assert_eq!(across(&mut ui).round(), ZOOM);

    ui.click("Zoom in");
    assert_eq!(across(&mut ui).round(), 1.5 * ZOOM);

    let tail = clip_rect(&ui, 1).right_center() - vec2(2.0, 0.0);
    drag_by(&mut ui, tail, 1.5 * ZOOM);
    assert_eq!(clip(&ui, 1).out_point, r(2, 1));
    assert_eq!(across(&mut ui).round(), 3.0 * ZOOM);
}

#[test]
fn a_picture_that_has_sound_brings_it_along_and_both_are_undone_at_once() {
    let mut ui = open_project(|root, project| {
        talking(root, project);
        add_track(root, project);
    });

    let to = at(&ui, "Video 1", 1.0);
    ui.drag_to("counter-sound.webm", to);

    assert_eq!(starts(&ui), [r(1, 1); 2]);
    assert_eq!(links(&ui), [Some(ClipId(2)), Some(ClipId(1))]);
    assert!(ui.mentions("Clip 1: counter-sound.webm, Asset, linked with Clip 2"));
    assert!(ui.mentions("Clip 2: counter-sound.webm, Asset, linked with Clip 1"));
    assert!(clip_rect(&ui, 2).top() > clip_rect(&ui, 1).bottom());

    ui.command(egui::Key::Z);

    let left = timeline(&ui).tracks;
    assert!(left.iter().all(|track| track.clips.is_empty()), "{left:?}");
}

#[test]
fn linked_clips_move_together_until_they_are_unlinked_and_again_once_that_is_undone() {
    let mut ui = linked_pair();
    let half = ZOOM / 2.0;

    let from = clip_rect(&ui, 2).center();
    drag_by(&mut ui, from, half);
    assert_eq!(starts(&ui), [r(5, 2); 2]);

    ui.secondary_click_at(clip_rect(&ui, 1).center());
    ui.click("Unlink from Clip 2");
    assert_eq!(links(&ui), [None; 2]);
    let from = clip_rect(&ui, 1).center();
    drag_by(&mut ui, from, half);
    assert_eq!(starts(&ui), [r(3, 1), r(5, 2)]);

    // The move, and then the unlinking.
    ui.command(egui::Key::Z);
    ui.command(egui::Key::Z);
    assert_eq!(links(&ui), [Some(ClipId(2)), Some(ClipId(1))]);
    let from = clip_rect(&ui, 1).center();
    drag_by(&mut ui, from, -half);
    assert_eq!(starts(&ui), [r(2, 1); 2]);
}

#[test]
fn an_edge_of_a_linked_clip_trims_both() {
    let mut ui = linked_pair();

    let tail = clip_rect(&ui, 1).right_center() - vec2(2.0, 0.0);
    drag_by(&mut ui, tail, -ZOOM / 2.0);

    let ends = [1, 2].map(|id| clip(&ui, id).out_point);
    assert_eq!(ends, [r(1, 2); 2]);
}

/// By the toolbar, whose menu the keyboard opens.
#[test]
fn clips_that_were_unlinked_are_linked_again_from_the_menu() {
    let mut ui = linked_pair();
    ui.click_at(clip_rect(&ui, 2).center());
    ui.click("Links");
    ui.click("Unlink from Clip 1");
    assert_eq!(links(&ui), [None; 2]);

    ui.click("Links");
    ui.click("Link with Clip 1, “counter-sound.webm”");

    assert_eq!(links(&ui), [Some(ClipId(2)), Some(ClipId(1))]);
}

#[test]
fn a_picture_placed_without_its_sound_is_given_it_from_its_menu() {
    let mut ui = open_project(|root, project| {
        let asset = talking(root, project);
        let track = add_track(root, project);
        place_asset(root, project, track, asset, r(1, 1), false);
    });

    ui.secondary_click_at(clip_rect(&ui, 1).center());
    assert!(ui.mentions("There is no sound to link it with"));
    ui.click("Add its sound");

    assert_eq!(starts(&ui), [r(1, 1); 2]);
    assert_eq!(links(&ui), [Some(ClipId(2)), Some(ClipId(1))]);
}

#[test]
fn a_picture_without_sound_is_offered_none() {
    let mut ui = open_project(|root, project| {
        let shot = shot_with_take(root, project, "Lighthouse");
        let track = add_track(root, project);
        place(root, project, track, shot.shot, r(0, 1));
    });

    ui.secondary_click_at(clip_rect(&ui, 1).center());

    assert!(!ui.is_enabled("Add its sound"));
}

#[test]
fn a_move_that_the_linked_clip_has_no_room_for_says_what_is_in_the_way() {
    let mut ui = open_project(|root, project| {
        let asset = talking(root, project);
        let track = add_track(root, project);
        place_asset(root, project, track, asset, r(0, 1), true);
        let sounds = root.snapshot(project).project.timeline.tracks[1].id;
        let speech = speech(root, project);
        place_asset(root, project, sounds, speech, r(2, 1), false);
    });
    focus_paused_timeline(&mut ui);
    let before = timeline(&ui);

    let from = clip_rect(&ui, 1).center();
    drag_by(&mut ui, from, 1.5 * ZOOM);

    assert_eq!(timeline(&ui), before);
    assert!(ui.mentions(
        "Moving the Clip failed: Clip 2, which is linked with it, would overlap Clip 3, “speech.wav”, which is on Audio 1 \
         from 00:00:02:00 to 00:00:03:00."
    ));
}

/// Where Clip 1 starts after `drag`, which gets where it is held.
fn start_after(mut ui: UiHarness, drag: impl FnOnce(&mut UiHarness, egui::Pos2)) -> Rational {
    let from = clip_rect(&ui, 1).center();
    drag(&mut ui, from);
    clip(&ui, 1).start
}

#[test]
fn a_switch_or_a_held_key_keeps_a_drag_from_landing_on_frames() {
    // 50¼ frames' worth from 2 s.
    let free = r(393, 96);

    let snapped = start_after(linked_pair(), |ui, from| drag_by(ui, from, 201.0));
    assert_eq!(snapped, r(49, 12));

    let switched = start_after(linked_pair(), |ui, from| {
        ui.click("Snap");
        drag_by(ui, from, 201.0);
    });
    assert_eq!(switched, free);

    let held = start_after(linked_pair(), |ui, from| {
        let alt = egui::Event::ModifiersChanged(egui::Modifiers::ALT);
        ui.harness.event(alt);
        drag_by(ui, from, 201.0);
    });
    assert_eq!(held, free);
}

#[test]
fn a_clip_without_a_take_is_hatched_and_named() {
    let ui = open_project(|root, project| {
        let scene = root.create_scene(project, "Cold open").unwrap();
        let shot = root.create_shot(project, Some(scene), "Unmade").unwrap();
        let track = add_audio_track(root, project);
        place(root, project, track, shot, r(0, 1));
        let speech = speech(root, project);
        place_asset(root, project, track, speech, r(1, 1), false);
    });

    assert!(ui.has("Clip 1: Unmade, No Take"));
    assert!(ui.shows_whole("No Take"));
    let hatched = [1, 2].map(|id| hatching(&ui, clip_rect(&ui, id)) > 0);
    assert_eq!(hatched, [true, false]);
}

#[test]
fn a_sound_that_was_trimmed_is_dragged_back_to_all_of_it() {
    // It ends between two frames.
    let samples = RATE + RATE / 100;
    let mut ui = open_project(|root, project| {
        let asset = sound(root, project, "cough.wav", samples);
        let track = add_audio_track(root, project);
        place_asset(root, project, track, asset, r(0, 1), false);
    });
    focus_paused_timeline(&mut ui);

    let tail = clip_rect(&ui, 1).right_center() - vec2(2.0, 0.0);
    drag_by(&mut ui, tail, ZOOM);

    assert_eq!(clip(&ui, 1).out_point, r(samples.into(), RATE));
    assert!(!ui.mentions("failed"));
}
