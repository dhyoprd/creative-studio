//! Mixing in the Timeline panel (#260): gain, fades and crossfades on the Clip,
//! the controls of a Track beside it, exact values in the Inspector and the
//! level meter. Every gesture is driven through the headless UI, and its result
//! is read back from the engine through the API snapshot.

mod common;

use common::TestRoot;
use common::timeline_ui::{
    ZOOM, add_audio_track, clip, clip_rect, drag_by, focus_paused_timeline, open_project,
    open_project_in, place_asset, r, speech, timeline,
};
use common::ui::UiHarness;
use egui::{Key, pos2, vec2};
use egui_kittest::kittest::Queryable;
use studio_core::api::Command;
use studio_core::{
    ClipSoundChange, Gain, Pan, ProjectId, Rational, TrackId, TrackKind, TrackSound,
};
use studio_media::ManualDevice;

/// Two seconds of a sound on "Audio 1": Clip 1 and Clip 2, which touch.
fn touching(root: &TestRoot, project: ProjectId) {
    let asset = speech(root, project);
    let track = add_audio_track(root, project);
    place_asset(root, project, track, asset, r(0, 1), false);
    place_asset(root, project, track, asset, r(1, 1), false);
}

fn two_sounds<'a>() -> UiHarness<'a> {
    let mut ui = open_project(touching);
    focus_paused_timeline(&mut ui);
    // So that a fade can be drawn finely.
    ui.click("Zoom in");
    ui
}

/// Points per second after one step in.
const NEAR: f32 = 1.5 * ZOOM;

fn track_sound(ui: &UiHarness) -> TrackSound {
    match timeline(ui).tracks[0].kind {
        TrackKind::Audio(sound) => sound,
        TrackKind::Video => panic!("expected an audio Track"),
    }
}

fn gain(hundredths: i32) -> Gain {
    Gain::new(hundredths).unwrap()
}

/// Presses `key` on the widget labelled `label`.
fn press_on(ui: &mut UiHarness, label: &str, key: Key) {
    ui.harness.get_by_label(label).focus();
    ui.settle();
    ui.harness.key_press(key);
    ui.settle();
}

/// Presses the button at `from` and takes it `by` so much, without letting go.
fn hold(ui: &mut UiHarness, from: egui::Pos2, by: egui::Vec2) {
    ui.harness.hover_at(from);
    ui.harness.run_ok();
    ui.harness.drag_at(from);
    ui.harness.run_ok();
    ui.harness.hover_at(from + by);
    ui.harness.run_ok();
}

#[test]
fn a_fade_is_dragged_in_one_step_and_undone_in_one() {
    let mut ui = two_sounds();
    let revision = ui.engine_project().1.revision;

    let from = ui.rect("Fade in of Clip 1").center();
    drag_by(&mut ui, from, NEAR / 4.0);

    assert_eq!(clip(&ui, 1).sound.fade_in, r(1, 4));
    assert_eq!(ui.engine_project().1.revision.0, revision.0 + 1);
    let from = ui.rect("Fade out of Clip 2").center();
    drag_by(&mut ui, from, -NEAR / 2.0);
    assert_eq!(clip(&ui, 2).sound.fade_out, r(1, 2));

    ui.command(Key::Z);
    ui.command(Key::Z);

    assert!(clip(&ui, 1).sound.is_default());
    assert!(clip(&ui, 2).sound.is_default());
}

#[test]
fn a_fade_is_no_longer_than_there_is_room_for() {
    let mut ui = two_sounds();

    let from = ui.rect("Fade in of Clip 1").center();
    drag_by(&mut ui, from, NEAR / 2.0);
    let from = ui.rect("Fade out of Clip 1").center();
    drag_by(&mut ui, from, -3.0 * NEAR);

    let sound = clip(&ui, 1).sound;
    assert_eq!((sound.fade_in, sound.fade_out), (r(1, 2), r(1, 2)));
    assert!(!ui.mentions("failed"));
}

#[test]
fn escape_abandons_what_is_dragged() {
    let mut ui = two_sounds();
    let before = timeline(&ui);

    let handle = ui.rect("Fade in of Clip 1").center();
    let body = clip_rect(&ui, 1).left_top() + vec2(20.0, 8.0);
    let dial = ui.rect("Gain of Audio 1").center();
    for (from, by) in [
        (handle, vec2(NEAR / 4.0, 0.0)),
        (body, vec2(3.0 * NEAR, 0.0)),
        (dial, vec2(40.0, 0.0)),
    ] {
        hold(&mut ui, from, by);
        ui.harness.key_press(Key::Escape);
        ui.harness.run_ok();
        ui.harness.hover_at(from + 1.5 * by);
        ui.harness.run_ok();
        ui.harness.drop_at(from + 1.5 * by);
        ui.settle();
        assert_eq!(timeline(&ui), before, "from {from:?}");
    }
}

#[test]
fn a_crossfade_is_made_and_changed_at_the_cut() {
    let mut ui = two_sounds();
    assert!(!ui.has("Crossfade into Clip 1"), "nothing is before it");

    // A quarter of a second to either side.
    let from = ui.rect("Crossfade into Clip 2").center();
    drag_by(&mut ui, from, NEAR / 4.0);

    assert_eq!(clip(&ui, 2).sound.crossfade, r(1, 2));
    // There is no other fade at the cut then.
    assert!(!ui.has("Fade out of Clip 1"));
    assert!(!ui.has("Fade in of Clip 2"));

    let from = ui.rect("Crossfade into Clip 2").center();
    drag_by(&mut ui, from, -NEAR / 8.0);
    assert_eq!(clip(&ui, 2).sound.crossfade, r(1, 4));

    let from = ui.rect("Crossfade into Clip 2").center();
    drag_by(&mut ui, from, -NEAR);
    assert_eq!(clip(&ui, 2).sound.crossfade, Rational::ZERO);
}

#[test]
fn a_crossfade_takes_the_place_of_the_fades_at_its_cut() {
    let mut ui = two_sounds();
    let from = ui.rect("Fade out of Clip 1").center();
    drag_by(&mut ui, from, -NEAR / 4.0);
    let from = ui.rect("Fade in of Clip 2").center();
    drag_by(&mut ui, from, NEAR / 4.0);
    let before = timeline(&ui);

    let from = ui.rect("Crossfade into Clip 2").center();
    drag_by(&mut ui, from, NEAR / 8.0);

    assert!(clip(&ui, 1).sound.is_default());
    let sound = clip(&ui, 2).sound;
    assert_eq!((sound.fade_in, sound.crossfade), (Rational::ZERO, r(1, 4)));
    ui.command(Key::Z);
    assert_eq!(timeline(&ui), before);
}

#[test]
fn a_fade_over_the_whole_clip_can_be_made_shorter_again() {
    let mut ui = two_sounds();
    let from = ui.rect("Fade in of Clip 1").center();
    drag_by(&mut ui, from, 3.0 * NEAR);
    assert_eq!(clip(&ui, 1).sound.fade_in, r(1, 1));

    // The handle of the fade out is there too.
    let from = ui.rect("Fade in of Clip 1").center();
    drag_by(&mut ui, from, -NEAR / 2.0);

    let sound = clip(&ui, 1).sound;
    assert_eq!((sound.fade_in, sound.fade_out), (r(1, 2), Rational::ZERO));
}

#[test]
fn a_fade_beside_one_that_a_trim_shortened_can_still_be_dragged() {
    let mut ui = two_sounds();
    let from = ui.rect("Fade out of Clip 2").center();
    drag_by(&mut ui, from, -NEAR * 3.0 / 4.0);
    let project = ui.engine_project().0;
    let trim = Command::TrimClip {
        project,
        clip: clip(&ui, 2).id,
        in_point: Rational::ZERO,
        out_point: r(1, 2),
    };
    ui.root.apply(trim).unwrap();
    ui.settle();

    let from = ui.rect("Fade out of Clip 2").center();
    drag_by(&mut ui, from, NEAR / 4.0);
    let from = ui.rect("Fade in of Clip 2").center();
    drag_by(&mut ui, from, NEAR / 8.0);

    let sound = clip(&ui, 2).sound;
    assert_eq!((sound.fade_in, sound.fade_out), (r(1, 8), r(1, 4)));
    assert!(!ui.mentions("failed"));
}

#[test]
fn a_click_on_the_mix_selects_the_clip_and_opens_its_menu() {
    let mut ui = two_sounds();

    let line = ui.rect("Gain of Clip 2").center();
    ui.click_at(line);
    assert!(ui.has("Clip gain"), "the Inspector shows it");
    // Sideways is no change of the gain.
    ui.drag_between(line, line + vec2(40.0, 0.0));
    assert!(clip(&ui, 2).sound.is_default());

    let handle = ui.rect("Fade in of Clip 1").center();
    ui.secondary_click_at(handle);
    let removes = ui.harness.query_all_by_label("Remove Clip").count();
    assert_eq!(removes, 2, "in the toolbar and the menu");
}

#[test]
fn the_gain_line_is_dragged_and_lands_on_no_change_when_near_it() {
    let mut ui = two_sounds();
    let line = ui.rect("Gain of Clip 1");

    // 0.2 dB a point.
    ui.drag_between(line.center(), line.center() + vec2(0.0, 30.0));
    assert_eq!(clip(&ui, 1).sound.gain, gain(-600));
    let lower = ui.rect("Gain of Clip 1");
    assert!(lower.top() > line.top());

    ui.drag_between(lower.center(), lower.center() - vec2(0.0, 28.0));
    assert_eq!(clip(&ui, 1).sound.gain, Gain::NONE);
}

#[test]
fn the_arrow_keys_change_what_has_the_keyboard() {
    let mut ui = two_sounds();
    ui.click_at(clip_rect(&ui, 2).left_top() + vec2(20.0, 8.0));

    press_on(&mut ui, "Gain of Clip 2", Key::ArrowDown);
    press_on(&mut ui, "Fade out of Clip 2", Key::ArrowLeft);
    assert_eq!(clip(&ui, 2).sound.gain, gain(-50));
    assert_eq!(clip(&ui, 2).sound.fade_out, r(1, 24));

    press_on(&mut ui, "Crossfade into Clip 2", Key::ArrowRight);
    assert_eq!(clip(&ui, 2).sound.crossfade, r(1, 12));
}

#[test]
fn a_held_arrow_key_is_one_change() {
    let mut ui = two_sounds();
    ui.click_at(clip_rect(&ui, 2).left_top() + vec2(20.0, 8.0));
    ui.harness.get_by_label("Gain of Clip 2").focus();
    ui.settle();
    let revision = ui.engine_project().1.revision;

    for _ in 0..4 {
        ui.harness.key_down(Key::ArrowUp);
        ui.harness.step();
    }
    assert_eq!(ui.engine_project().1.revision, revision);
    ui.harness.key_up(Key::ArrowUp);
    ui.settle();

    assert_eq!(clip(&ui, 2).sound.gain, gain(200));
    assert_eq!(ui.engine_project().1.revision.0, revision.0 + 1);
}

#[test]
fn a_track_is_muted_and_its_gain_and_pan_set_beside_it() {
    let mut ui = two_sounds();

    ui.click("Mute Audio 1");
    assert!(track_sound(&ui).muted);
    ui.click("Mute Audio 1");
    assert!(!track_sound(&ui).muted);

    let revision = ui.engine_project().1.revision;
    let from = ui.rect("Gain of Audio 1").center();
    drag_by(&mut ui, from, -40.0);
    assert!(track_sound(&ui).gain < Gain::NONE);
    assert_eq!(ui.engine_project().1.revision.0, revision.0 + 1);

    type_over(&mut ui, "Gain of Audio 1", "-3.5");
    type_over(&mut ui, "Pan of Audio 1", "L30");
    assert_eq!(track_sound(&ui).gain, gain(-350));
    assert_eq!(track_sound(&ui).pan, Pan::new(-30).unwrap());

    type_over(&mut ui, "Pan of Audio 1", "middle");
    assert!(ui.mentions("Pan of Audio 1: “middle” is not"));
    assert_eq!(track_sound(&ui).pan, Pan::new(-30).unwrap());
}

/// Types `text` over what the box named `label` holds, and lets go of it.
fn type_over(ui: &mut UiHarness, label: &str, text: &str) {
    ui.click(label);
    let focused = ui.harness.get_by(|node| node.is_focused());
    focused.type_text(text);
    ui.settle();
    ui.harness.key_press(Key::Enter);
    ui.settle();
}

#[test]
fn the_exact_values_are_typed_in_the_inspector() {
    let mut ui = two_sounds();
    ui.click_at(clip_rect(&ui, 2).left_top() + vec2(20.0, 8.0));

    type_over(&mut ui, "Clip gain", "-3.25 dB");
    type_over(&mut ui, "Clip fade out", "00:00:00:06");
    type_over(&mut ui, "Clip crossfade", "0.2 s");
    let sound = clip(&ui, 2).sound;
    assert_eq!(sound.gain, gain(-325));
    assert_eq!((sound.fade_out, sound.crossfade), (r(1, 4), r(1, 5)));
    type_over(&mut ui, "Clip gain", "loud");
    assert!(ui.mentions("“loud” is not a gain"));

    ui.click("Audio 1");
    type_over(&mut ui, "Track gain", "2");
    type_over(&mut ui, "Track pan", "R100");
    ui.click("Muted");
    let track = track_sound(&ui);
    assert_eq!((track.gain, track.pan), (gain(200), Pan::RIGHT));
    assert!(track.muted);
}

#[test]
fn a_level_over_full_scale_stays_marked_until_it_is_cleared() {
    let device = ManualDevice::new();
    let ui = UiHarness::restored_in(TestRoot::heard_on(&device), None);
    let mut ui = open_project_in(ui, |root, project| {
        touching(root, project);
        let track: TrackId = root.snapshot(project).project.timeline.tracks[0].id;
        // Four times half of full scale, on the left alone.
        root.apply(Command::SetTrackSound {
            project,
            track,
            gain: Some(gain(1200)),
            pan: Some(Pan::LEFT),
            muted: None,
        })
        .unwrap();
        let clip = root.snapshot(project).project.timeline.tracks[0].clips[1].id;
        root.apply(Command::SetClipSound {
            project,
            clip,
            change: ClipSoundChange {
                gain: Some(gain(-2400)),
                ..ClipSoundChange::default()
            },
        })
        .unwrap();
    });
    assert!(ui.has("Level: nothing is heard"));
    let ruler = ui.rect("Timeline ruler");
    ui.click_at(pos2(ruler.left() + 1.0, ruler.center().y));

    ui.wait_until("the level", |ui| {
        device.play(480);
        ui.mentions("Level: left 6.0 dB, right silent")
    });
    assert!(ui.has("Clear over full scale: left"));

    // The second one is no louder than an eighth.
    ui.wait_until("the quiet Clip", |ui| {
        device.play(4800);
        ui.mentions("Level: left -18")
    });
    assert!(ui.has("Clear over full scale: left"));
    ui.click("Clear over full scale: left");
    assert!(!ui.mentions("over full scale"));

    // What plays instead of the Timeline isn't what the meter is for.
    ui.click("Assets");
    ui.click("Play speech.wav");
    assert!(ui.has("Level: nothing is heard"));
}
