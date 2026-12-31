//! Ticket #192: the Set Viewport shows the selected Shot's virtual camera
//! from outside or through the lens, over a strip of Shot-local time. Looking
//! is no change: nothing of it reaches the engine.

mod common;

use common::ui::UiHarness;
use egui::accesskit::Toggled;
use egui::{Key, Modifiers, Rect, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use studio_core::api::Command;
use studio_core::{Camera, CameraKey, Millionths, ProjectId, Rational, ShotId};

const OUTSIDE: &str = "The Set of Lighthouse from outside";
const LENS: &str = "What the camera of Lighthouse films";
const TIME: &str = "Camera time";

fn seconds(num: i64, den: u32) -> Rational {
    Rational::new(num, den).unwrap()
}

/// A key at `time` of a camera a metre above the ground that looks along the
/// ground at the person from `z` metres away, `x` metres aside.
fn key(time: Rational, x: f64, z: f64) -> CameraKey {
    let number = |value| Millionths::new(value).unwrap();
    CameraKey {
        time,
        camera: Camera {
            position: [x, 1.0, z].map(number),
            rotation: [0.0, 0.0, 0.0, 1.0].map(number),
            ..Camera::default()
        },
    }
}

/// The workspace with a project of the Shots "Lighthouse" and "Harbour" open,
/// the first of them selected, and the Set Viewport in front.
fn open() -> (UiHarness<'static>, ProjectId, ShotId) {
    let mut ui = UiHarness::open();
    let (project, bundle, _) = ui.root.create("Pilot", "");
    let shot = ui.root.create_shot(project, None, "Lighthouse").unwrap();
    ui.root.create_shot(project, None, "Harbour").unwrap();
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    let project = ui.engine_project().0;
    ui.click("Set Viewport");
    assert!(ui.has("No Shot selected"));
    ui.click("Lighthouse");
    (ui, project, shot)
}

fn set_camera(ui: &mut UiHarness, project: ProjectId, shot: ShotId, keys: Vec<CameraKey>) {
    let keys = Some(keys);
    let set = Command::SetCamera {
        project,
        shot,
        keys,
    };
    ui.root.apply(set).unwrap();
    ui.settle();
}

/// The playhead, as the strip says it for a screen reader.
fn playhead(ui: &UiHarness) -> String {
    let strip = ui.harness.get_by_label_contains(TIME);
    let name = strip.accesskit_node().label().unwrap();
    name.strip_prefix("Camera time ").unwrap().to_owned()
}

/// The strip's rectangle, and the x of a share of its time.
fn strip(ui: &UiHarness) -> (Rect, impl Fn(f32) -> egui::Pos2 + use<>) {
    let area = ui.harness.get_by_label_contains(TIME).rect();
    let room = area.shrink2(vec2(8.0, 0.0));
    let at = move |share: f32| egui::pos2(room.left() + share * room.width(), area.top() + 6.0);
    (area, at)
}

/// How many pixels of `area` have the person's colour, which nothing else
/// there does.
fn of_the_person(ui: &mut UiHarness, area: Rect) -> usize {
    let frame = ui.harness.render().expect("a rendered frame");
    let scale = ui.harness.ctx.pixels_per_point();
    let inside = |(x, y, _): &(u32, u32, &_)| {
        area.contains(egui::pos2(*x as f32 / scale, *y as f32 / scale))
    };
    let pixels = frame.enumerate_pixels().filter(inside);
    let of_them = pixels.filter(|(_, _, pixel)| {
        let [r, g, b, _] = pixel.0;
        (90..200).contains(&r) && r > g && g > b && (9..45).contains(&(r - b))
    });
    of_them.count()
}

#[test]
fn a_shots_set_is_seen_from_outside_and_through_the_lens() {
    let (mut ui, project, shot) = open();
    // Before the person, and far beside them at 2 s.
    let keys = vec![key(Rational::ZERO, 0.0, 4.0), key(seconds(2, 1), 30.0, 4.0)];
    set_camera(&mut ui, project, shot, keys);
    assert!(ui.is_enabled(OUTSIDE));
    let area = ui.rect(OUTSIDE);
    assert!(of_the_person(&mut ui, area) > 100);

    ui.click("Lens");
    assert!(!ui.has(OUTSIDE));
    let area = ui.rect(LENS);
    assert!(of_the_person(&mut ui, area) > 300);

    // At its end the camera films nobody.
    let (_, at) = strip(&ui);
    ui.click_at(at(1.0));
    assert_eq!(playhead(&ui), "00:00:02:00");
    assert_eq!(of_the_person(&mut ui, area), 0);

    ui.click("Outside");
    assert!(ui.has(OUTSIDE));
}

#[test]
fn the_strip_scrubs_through_shot_local_time() {
    let (mut ui, project, shot) = open();
    // Nobody has directed it: five seconds, and a key at the start.
    let (_, at) = strip(&ui);
    assert_eq!(playhead(&ui), "00:00:00:00");
    ui.click_at(at(1.0));
    assert_eq!(playhead(&ui), "00:00:05:00");
    ui.drag_between(at(1.0), at(0.4));
    assert_eq!(playhead(&ui), "00:00:02:00");

    // As long as the last key, on which the playhead catches though it is
    // between two Frames.
    let late = seconds(1003, 1000);
    let keys = vec![
        key(Rational::ZERO, 0.0, 4.0),
        key(late, 0.0, 3.0),
        key(seconds(4, 1), 0.0, 2.0),
    ];
    set_camera(&mut ui, project, shot, keys);
    let (_, at) = strip(&ui);
    ui.click_at(at(0.255));
    assert_eq!(playhead(&ui), "00:00:01:00");
    let here = ui.harness.get_by_label("Camera key at 00:00:01:00");
    assert_eq!(here.accesskit_node().toggled(), Some(Toggled::True));

    // A key takes the playhead to itself.
    ui.click("Camera key at 00:00:04:00");
    assert_eq!(playhead(&ui), "00:00:04:00");

    // The arrows step a Frame, Home and End go to the ends.
    ui.click_at(at(0.5));
    for (key, expected) in [
        (Key::ArrowRight, "00:00:02:01"),
        (Key::ArrowLeft, "00:00:02:00"),
        (Key::ArrowLeft, "00:00:01:23"),
        (Key::End, "00:00:04:00"),
        (Key::ArrowRight, "00:00:04:00"),
        (Key::Home, "00:00:00:00"),
    ] {
        ui.harness.key_press(key);
        ui.settle();
        assert_eq!(playhead(&ui), expected, "{key:?}");
    }
}

/// Neither what is looked at nor from where is a change of the project, so
/// undo has nothing to take back but what was one.
#[test]
fn looking_around_changes_nothing_of_the_project() {
    let (mut ui, project, _) = open();
    let before = ui.root.snapshot(project);
    let area = ui.rect(OUTSIDE);
    let looks = |ui: &mut UiHarness| ui.harness.render().expect("a rendered frame");
    let first = looks(&mut ui);
    assert!(!ui.is_enabled("Reset view"));

    ui.drag_between(area.center(), area.center() + vec2(90.0, 30.0));
    let turned = looks(&mut ui);
    assert!(turned != first, "a drag turns the view");
    ui.harness
        .key_press_modifiers(Modifiers::SHIFT, Key::ArrowRight);
    ui.settle();
    let moved = looks(&mut ui);
    assert!(moved != turned, "Shift and an arrow move it");
    ui.harness.key_press(Key::Plus);
    ui.settle();
    assert!(looks(&mut ui) != moved, "plus comes nearer");
    let (_, at) = strip(&ui);
    ui.drag_between(at(0.0), at(0.7));
    ui.click("Lens");
    ui.click("Outside");
    ui.click("Reset view");
    assert!(!ui.is_enabled("Reset view"));

    let after = ui.root.snapshot(project);
    assert_eq!(after.revision, before.revision);
    assert_eq!(after.project, before.project);
}

/// The strip of the Timeline and that of a Shot are two.
#[test]
fn scrubbing_a_camera_leaves_the_timeline_alone() {
    let (mut ui, _, _) = open();
    let (_, at) = strip(&ui);
    ui.click_at(at(0.6));
    assert_eq!(playhead(&ui), "00:00:03:00");
    ui.click("Timeline");
    assert!(ui.has("Playhead 00:00:00:00"));
}

#[test]
fn the_view_follows_what_any_client_does_to_the_camera() {
    let (mut ui, project, shot) = open();
    ui.click("Lens");
    let area = ui.rect(LENS);
    let front = vec![key(Rational::ZERO, 0.0, 4.0)];
    set_camera(&mut ui, project, shot, front);
    assert!(of_the_person(&mut ui, area) > 300);

    let aside = vec![key(Rational::ZERO, 0.0, 4.0), key(seconds(3, 1), 30.0, 4.0)];
    set_camera(&mut ui, project, shot, aside);
    assert!(ui.has("Camera key at 00:00:03:00"));
    let (_, at) = strip(&ui);
    ui.click_at(at(1.0));
    assert_eq!(of_the_person(&mut ui, area), 0);

    // The playhead was at the last key, which is gone: 3 of the 5 seconds.
    ui.command(Key::Z);
    assert!(!ui.has("Camera key at 00:00:03:00"));
    assert_eq!(playhead(&ui), "00:00:03:00");
    assert!(of_the_person(&mut ui, area) > 300);
    ui.command_shift(Key::Z);
    assert!(ui.has("Camera key at 00:00:03:00"));
    assert_eq!(of_the_person(&mut ui, area), 0);

    // Another Shot starts at its own start.
    ui.click("Harbour");
    assert!(ui.has("What the camera of Harbour films"));
    assert_eq!(playhead(&ui), "00:00:00:00");
}
