//! Tickets #192 and #193: the Set Viewport shows the selected Shot's virtual camera
//! from outside or through the lens, over a strip of Shot-local time. Looking
//! is no change: nothing of it reaches the engine. In the view from outside the
//! pointer moves and turns the camera itself.

mod common;

use common::ui::UiHarness;
use egui::accesskit::Toggled;
use egui::{Key, Modifiers, Pos2, Rect, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use studio_core::api::Command;
use studio_core::{Camera, CameraKey, CameraPath, Millionths, ProjectId, Rational, ShotId};
use studio_render::{Orbit, View};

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

/// The camera of `shot` as the engine has it.
fn camera(ui: &UiHarness, project: ProjectId, shot: ShotId) -> CameraPath {
    let snapshot = ui.root.snapshot(project);
    let shot = snapshot.project.storyboard.shot(shot).unwrap();
    shot.set.camera.clone()
}

/// Where the view from outside, as it is at first, shows `point`.
fn shown(ui: &UiHarness, point: [Millionths; 3]) -> Pos2 {
    let area = ui.rect(OUTSIDE);
    let aspect = f64::from(area.width() / area.height());
    let view = View::outside(&Orbit::default(), aspect);
    let [x, y] = view.seen(point.map(Millionths::value)).unwrap();
    area.center() + vec2(x as f32 * area.width(), -y as f32 * area.height()) / 2.0
}

/// Presses the first button at `from` and moves to `to`, without letting go.
fn hold(ui: &mut UiHarness, from: Pos2, to: Pos2) {
    ui.harness.hover_at(from);
    ui.harness.run_ok();
    ui.harness.drag_at(from);
    ui.harness.run_ok();
    ui.harness.hover_at(from.lerp(to, 0.5));
    ui.harness.run_ok();
    ui.harness.hover_at(to);
    ui.harness.run_ok();
}

fn let_go(ui: &mut UiHarness, at: Pos2) {
    ui.harness.drop_at(at);
    ui.harness.run_ok();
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

/// The circle at the middle of the handles goes where the pointer does.
#[test]
fn a_drag_moves_the_camera_at_the_playhead_in_one_undo_step() {
    let (mut ui, project, shot) = open();
    let from = key(Rational::ZERO, -2.0, 3.0);
    let mut to = key(seconds(4, 1), 2.0, 3.0);
    to.camera.focal_length = Millionths::new(70.0).unwrap();
    to.camera.f_stop = Millionths::new(2.8);
    set_camera(&mut ui, project, shot, vec![from, to]);
    let before = ui.root.snapshot(project).revision;

    // At a key it changes that key's position, and nothing else.
    let start = shown(&ui, from.camera.position);
    let end = start + vec2(60.0, -45.0);
    hold(&mut ui, start, end);
    assert_eq!(ui.root.snapshot(project).revision, before, "not sent yet");
    let_go(&mut ui, end);
    let path = camera(&ui, project, shot);
    let moved = path.keys()[0].camera;
    let off = shown(&ui, moved.position).distance(end);
    assert!(off < 1.0, "the camera is {off} points from the pointer");
    let position = moved.position;
    let expected = Camera {
        position,
        ..from.camera
    };
    assert_eq!(moved, expected);
    assert_eq!(path.keys()[1..], [to]);

    ui.command(Key::Z);
    assert_eq!(camera(&ui, project, shot).keys(), [from, to]);

    // Between two keys it writes one, with the lens as it was there.
    let (_, at) = strip(&ui);
    ui.click_at(at(0.5));
    assert_eq!(playhead(&ui), "00:00:02:00");
    let there = camera(&ui, project, shot).at(seconds(2, 1));
    let start = shown(&ui, there.position);
    let end = start + vec2(-40.0, -30.0);
    hold(&mut ui, start, end);
    // It is seen on the strip before it is one.
    assert!(ui.has("Camera key at 00:00:02:00"));
    assert_eq!(camera(&ui, project, shot).keys().len(), 2);
    let_go(&mut ui, end);
    let path = camera(&ui, project, shot);
    let [first, new, last] = path.keys() else {
        panic!("expected three keys, got {path:?}");
    };
    assert_eq!([*first, *last], [from, to]);
    assert_eq!(new.time, seconds(2, 1));
    let position = new.camera.position;
    assert!(shown(&ui, position).distance(end) < 1.0);
    let expected = Camera { position, ..there };
    assert_eq!(new.camera, expected);

    ui.command(Key::Z);
    assert_eq!(camera(&ui, project, shot).keys(), [from, to]);
}

/// The ring that lies level pans: its nearest and farthest to either side are
/// at the ends of what is level in the view.
#[test]
fn a_ring_turns_the_camera_where_it_stands() {
    let (mut ui, project, shot) = open();
    let still = key(Rational::ZERO, 0.0, 3.0);
    set_camera(&mut ui, project, shot, vec![still]);

    let middle = shown(&ui, still.camera.position);
    let end = middle + vec2(45.0, 22.0);
    hold(&mut ui, middle + vec2(75.0, 0.0), end);
    let_go(&mut ui, end);

    let path = camera(&ui, project, shot);
    let [key] = path.keys() else {
        panic!("expected one key, got {path:?}");
    };
    let rotation = key.camera.rotation;
    let expected = Camera {
        rotation,
        ..still.camera
    };
    assert_eq!(key.camera, expected, "only turned");
    let [right, up, _] = key.camera.axes();
    assert!(up[1] > 0.99999, "it is still level: {up:?}");
    assert!(right[0] < 0.95, "and has panned: {right:?}");

    ui.command(Key::Z);
    assert_eq!(camera(&ui, project, shot).keys(), [still]);
}

#[test]
fn escape_gives_a_drag_up() {
    let (mut ui, project, shot) = open();
    let still = key(Rational::ZERO, 0.0, 3.0);
    set_camera(&mut ui, project, shot, vec![still]);
    let before = ui.root.snapshot(project).revision;
    let start = shown(&ui, still.camera.position);
    ui.harness.hover_at(start);
    ui.settle();
    let first = ui.harness.render().expect("a rendered frame");

    hold(&mut ui, start, start + vec2(80.0, 20.0));
    assert!(ui.harness.render().expect("a rendered frame") != first);
    ui.harness.key_press(Key::Escape);
    ui.harness.run_ok();
    // The rest of the drag neither moves the camera nor turns the view.
    hold(&mut ui, start + vec2(80.0, 20.0), start);
    assert!(!ui.is_enabled("Reset view"));
    let_go(&mut ui, start);

    let after = ui.root.snapshot(project);
    assert_eq!(after.revision, before, "nothing was sent");
    assert!(!ui.is_enabled("Reset view"));
    // The next drag is one as before.
    hold(&mut ui, start, start + vec2(20.0, 20.0));
    let_go(&mut ui, start + vec2(20.0, 20.0));
    assert!(ui.root.snapshot(project).revision > before);
}
