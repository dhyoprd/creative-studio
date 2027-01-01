//! Tickets #192 to #194, #334 and #335: the Set Viewport shows the selected Shot's virtual camera
//! from outside or through the lens, over a strip of Shot-local time. Looking
//! is no change: nothing of it reaches the engine. In the view from outside the
//! pointer moves and turns the camera itself, and on the strip its keys.

mod common;

use common::ui::UiHarness;
use egui::accesskit::Toggled;
use egui::{Key, Modifiers, Pos2, Rect, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use studio_core::api::{Command, Reply};
use studio_core::{
    AssetId, Camera, CameraKey, CameraMove, CameraPath, Color, Environment, EnvironmentKind,
    LightKind, LightSettings, Millionths, MoveDirection, ProjectId, Rational, SetHolder, ShotId,
    SimpleShape, Transform,
};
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

    // Away from the camera and its handles.
    let from = area.left_bottom() + vec2(20.0, -20.0);
    ui.drag_between(from, from + vec2(90.0, -30.0));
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

/// The ring that lies level pans. It is 75 points wide to either side, and the
/// view looks down on it by some 20 degrees, so it goes through this point.
#[test]
fn a_ring_turns_the_camera_where_it_stands() {
    let (mut ui, project, shot) = open();
    let still = key(Rational::ZERO, 0.0, 3.0);
    set_camera(&mut ui, project, shot, vec![still]);

    let middle = shown(&ui, still.camera.position);
    let end = middle + vec2(45.0, 22.0);
    hold(&mut ui, middle + vec2(70.5, 9.0), end);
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

fn times(path: &CameraPath) -> Vec<Rational> {
    path.keys().iter().map(|key| key.time).collect()
}

/// Adds the Move that the menu is filled in for by `fill`.
fn add_move(ui: &mut UiHarness, fill: impl FnOnce(&mut UiHarness)) {
    ui.click("Add Move");
    fill(ui);
    ui.click("Add");
    assert!(!ui.has("Pedestal"), "the menu has closed");
}

/// Types `text` into the field labelled `label`.
fn fill(ui: &mut UiHarness, label: &str, text: &str) {
    ui.click(label);
    ui.harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    ui.harness.event(egui::Event::Text(text.to_owned()));
    ui.harness.run_ok();
    ui.harness.key_press(Key::Enter);
    ui.settle();
}

/// A dolly over the first three seconds, and a pan that starts before it ends.
#[test]
fn the_menu_adds_moves_that_overlap() {
    let (mut ui, project, shot) = open();
    let start = CameraPath::default();
    add_move(&mut ui, |ui| ui.click("Dolly"));
    let dolly = CameraMove {
        direction: MoveDirection::DollyIn,
        amount: Millionths::ONE,
        start: Rational::ZERO,
        end: seconds(3, 1),
    };
    let dollied = start.with_moves(&[dolly]).unwrap();
    assert_eq!(camera(&ui, project, shot), dollied);
    // The next one starts at its end by default.
    assert_eq!(playhead(&ui), "00:00:03:00");

    let (_, at) = strip(&ui);
    ui.click_at(at(1.0 / 3.0));
    assert_eq!(playhead(&ui), "00:00:01:00");
    add_move(&mut ui, |ui| {
        ui.click("Pan");
        ui.click("Right");
        fill(ui, "by", "30");
        fill(ui, "for", "4");
    });
    let pan = CameraMove {
        direction: MoveDirection::PanRight,
        amount: Millionths::new(30.0).unwrap(),
        start: seconds(1, 1),
        end: seconds(5, 1),
    };
    let both = dollied.with_moves(&[pan]).unwrap();
    assert_eq!(camera(&ui, project, shot), both);
    assert_eq!(times(&both).len(), 4);

    ui.command(Key::Z);
    assert_eq!(camera(&ui, project, shot), dollied);
    ui.command(Key::Z);
    assert_eq!(camera(&ui, project, shot), start);
}

#[test]
fn a_key_is_dragged_to_another_time_but_not_onto_another_key() {
    let (mut ui, project, shot) = open();
    let keys = [0, 1, 4].map(|at| key(seconds(at, 1), at as f64, 4.0));
    set_camera(&mut ui, project, shot, keys.to_vec());
    let before = ui.root.snapshot(project).revision;
    let on = |ui: &UiHarness, time: &str| ui.rect(&format!("Camera key at {time}")).center();
    let (_, at) = strip(&ui);
    let height = on(&ui, "00:00:01:00").y;
    let to = |share: f32| Pos2::new(at(share).x, height);

    // Past the last key, which stays where the pointer has it.
    let from = on(&ui, "00:00:01:00");
    hold(&mut ui, from, to(0.5));
    assert_eq!(playhead(&ui), "00:00:02:00");
    assert!(ui.has("Camera key at 00:00:02:00"));
    assert_eq!(ui.root.snapshot(project).revision, before, "not sent yet");
    let_go(&mut ui, to(0.5));
    let retimed = camera(&ui, project, shot);
    let expected = CameraKey {
        time: seconds(2, 1),
        ..keys[1]
    };
    assert_eq!(retimed.keys(), [keys[0], expected, keys[2]]);

    // Onto another it isn't let go, and the strip says why.
    let from = on(&ui, "00:00:02:00");
    hold(&mut ui, from, to(1.0));
    assert!(ui.has("Another key is at 00:00:04:00 already"));
    let_go(&mut ui, to(1.0));
    assert!(ui.has("Another key is at 00:00:04:00 already"));
    assert_eq!(camera(&ui, project, shot), retimed);
    assert_eq!(playhead(&ui), "00:00:02:00", "it is back");

    // Escape gives a drag up.
    hold(&mut ui, from, to(0.75));
    ui.harness.key_press(Key::Escape);
    ui.harness.run_ok();
    let_go(&mut ui, to(0.75));
    assert_eq!(camera(&ui, project, shot), retimed);
    assert_eq!(playhead(&ui), "00:00:02:00");
    assert!(!ui.mentions("Another key is"));

    ui.command(Key::Z);
    assert_eq!(camera(&ui, project, shot).keys(), keys);
}

#[test]
fn keys_are_moved_and_deleted_from_the_keyboard() {
    let (mut ui, project, shot) = open();
    let keys = [0, 1, 4].map(|at| key(seconds(at, 1), at as f64, 4.0));
    set_camera(&mut ui, project, shot, keys.to_vec());
    let press = |ui: &mut UiHarness, modifiers, key| {
        ui.harness.key_press_modifiers(modifiers, key);
        ui.settle();
    };
    ui.harness.get_by_label("Camera key at 00:00:01:00").focus();
    ui.settle();

    press(&mut ui, Modifiers::NONE, Key::ArrowRight);
    press(&mut ui, Modifiers::NONE, Key::ArrowRight);
    let nudged = seconds(26, 24);
    assert_eq!(times(&camera(&ui, project, shot))[1], nudged);
    press(&mut ui, Modifiers::SHIFT, Key::ArrowRight);
    press(&mut ui, Modifiers::SHIFT, Key::ArrowRight);
    press(&mut ui, Modifiers::SHIFT, Key::ArrowRight);
    // Past the last key, and still the one the keyboard has.
    let path = camera(&ui, project, shot);
    assert_eq!(times(&path)[1..], [seconds(4, 1), seconds(98, 24)]);
    assert_eq!(path.keys()[2].camera, keys[1].camera);
    press(&mut ui, Modifiers::NONE, Key::ArrowLeft);
    press(&mut ui, Modifiers::NONE, Key::ArrowLeft);
    assert!(ui.has("Another key is at 00:00:04:00 already"));

    press(&mut ui, Modifiers::NONE, Key::Delete);
    let left = camera(&ui, project, shot);
    assert_eq!(left.keys(), [keys[0], keys[2]]);
    assert!(!ui.mentions("Another key is"));
    ui.command(Key::Z);
    assert_eq!(camera(&ui, project, shot).keys().len(), 3);
    ui.command_shift(Key::Z);

    // The last one stays, and the strip says why.
    ui.click("Camera key at 00:00:04:00");
    ui.click("Delete Key");
    ui.click("Camera key at 00:00:00:00");
    assert!(!ui.is_enabled("Delete Key"));
    press(&mut ui, Modifiers::NONE, Key::Delete);
    assert!(ui.has("A camera's last key can't be deleted"));
    assert_eq!(camera(&ui, project, shot).keys(), [keys[0]]);
}

#[test]
fn the_camera_is_reset_or_copied_from_another_shot() {
    let (mut ui, project, shot) = open();
    let keys = [0, 4].map(|at| key(seconds(at, 1), at as f64, 4.0));
    set_camera(&mut ui, project, shot, keys.to_vec());
    ui.click("Harbour");
    assert_eq!(playhead(&ui), "00:00:00:00");

    ui.click("Camera");
    ui.click("Copy From");
    let others = ui.harness.query_all_by_label("Lighthouse").count();
    assert_eq!(others, 2, "in the Storyboard and in the menu");
    let nodes = ui.harness.query_all_by_label("Lighthouse");
    let entry = nodes.max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()));
    let at = entry.unwrap().rect().center();
    ui.click_at(at);
    let snapshot = ui.root.snapshot(project);
    let shots = &snapshot.project.storyboard.unplaced;
    assert_eq!(shots[1].set.camera.keys(), keys);
    assert!(ui.has("Camera key at 00:00:04:00"));

    ui.click("Camera");
    ui.click("Reset");
    let harbour = shots[1].id;
    assert_eq!(camera(&ui, project, harbour), CameraPath::default());
    assert_eq!(camera(&ui, project, shot).keys(), keys);
    ui.command(Key::Z);
    assert_eq!(camera(&ui, project, harbour).keys(), keys);
}

/// Adds `shape` to the project.
fn add_shape(ui: &UiHarness, project: ProjectId, shape: SimpleShape) -> AssetId {
    match ui.root.send(Command::AddSimpleShape { project, shape }) {
        Ok(Reply::AssetKept { asset, .. }) => asset,
        other => panic!("expected AssetKept, got {other:?}"),
    }
}

/// Places `asset` in `shot`, `x` metres beside the person.
fn place(ui: &mut UiHarness, project: ProjectId, shot: ShotId, asset: AssetId, x: f64) {
    let number = |value| Millionths::new(value).unwrap();
    let place = Command::PlaceSetPiece {
        project,
        holder: SetHolder::Shot(shot),
        asset,
        name: None,
        transform: Transform {
            position: [x, 0.0, 0.0].map(number),
            ..Transform::default()
        },
    };
    ui.root.send(place).unwrap();
    ui.settle();
}

/// How light the picture is at `point`, if it is grey there, as shapes are.
fn grey_at(ui: &mut UiHarness, point: Pos2) -> Option<u8> {
    let frame = ui.harness.render().expect("a rendered frame");
    let at = (point.to_vec2() * ui.harness.ctx.pixels_per_point()).round();
    let [r, g, b, _] = frame.get_pixel(at.x as u32, at.y as u32).0;
    (r.abs_diff(g) < 6 && g.abs_diff(b) < 6).then_some(r)
}

#[test]
fn what_is_placed_in_the_shot_is_seen_there() {
    let (mut ui, project, shot) = open();
    let cube = add_shape(&ui, project, SimpleShape::Box);
    let middle = [3.0, 0.5, 0.0].map(|number| Millionths::new(number).unwrap());
    let at = shown(&ui, middle);
    let is_shape = |ui: &mut UiHarness| grey_at(ui, at).is_some_and(|light| light > 120);
    assert!(!is_shape(&mut ui));

    place(&mut ui, project, shot, cube, 3.0);
    ui.wait_until("the box to be seen", is_shape);
    assert!(!ui.mentions("can't be shown"));

    // It is gone with the step that placed it.
    ui.root.undo(project).unwrap();
    ui.settle();
    assert!(!is_shape(&mut ui));

    // And the other Shot never had it.
    ui.root.redo(project).unwrap();
    ui.settle();
    ui.wait_until("the box to be seen again", is_shape);
    ui.click("Harbour");
    assert!(!is_shape(&mut ui));
}

#[test]
fn what_cannot_be_drawn_is_named_with_the_reason() {
    let (mut ui, project, shot) = open();
    let ball = add_shape(&ui, project, SimpleShape::Ball);
    let file = match ui.root.send(Command::LocateAsset {
        project,
        asset: ball,
    }) {
        Ok(Reply::AssetLocated { file, .. }) => file,
        other => panic!("expected AssetLocated, got {other:?}"),
    };
    // Somebody else's program got at it.
    std::fs::remove_file(&file).unwrap();
    place(&mut ui, project, shot, ball, 3.0);
    ui.wait_until("the reason", |ui| ui.mentions("Ball can't be shown: "));
    // The view is worked as before.
    let area = ui.rect(OUTSIDE);
    let before = of_the_person(&mut ui, area);
    assert!(before > 0);
}

const UNLIT: &str = "Nothing lights this Set, so it is lit evenly";

#[test]
fn it_is_said_when_nothing_lights_a_set() {
    let (mut ui, project, shot) = open();
    // There is nothing to be lit yet.
    assert!(!ui.has(UNLIT));
    let cube = add_shape(&ui, project, SimpleShape::Box);
    place(&mut ui, project, shot, cube, 3.0);
    assert!(ui.has(UNLIT));

    let number = |value| Millionths::new(value).unwrap();
    let light = Command::PlaceLight {
        project,
        holder: SetHolder::Shot(shot),
        name: None,
        settings: LightSettings {
            kind: LightKind::Directional {
                direction: [0.0, -1.0, 0.0].map(number),
            },
            color: Color::WHITE,
            brightness: Millionths::ONE,
        },
    };
    ui.root.send(light).unwrap();
    ui.settle();
    assert!(!ui.has(UNLIT));
}

/// A panorama that is as bright everywhere, in the Radiance format.
fn panorama(rgbe: [u8; 4]) -> Vec<u8> {
    let mut file = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 2 +X 4\n".to_vec();
    file.extend(rgbe.repeat(8));
    file
}

#[test]
fn the_environment_of_a_location_is_seen_around_its_shots() {
    let (mut ui, project, shot) = open();
    let scene = ui.root.create_scene(project, "Harbour").unwrap();
    let move_shot = Command::MoveShot {
        project,
        shot,
        scene: Some(scene),
        index: None,
    };
    ui.root.apply(move_shot).unwrap();
    let file = ui.root.bundles().join("sky.hdr");
    // A light of 0.25, 0.5 and 2, of which a screen shows 1.
    std::fs::write(&file, panorama([16, 32, 128, 130])).unwrap();
    let asset = ui.root.import(project, file);
    let environment = Some(Environment {
        kind: EnvironmentKind::Picture {
            asset,
            turn: Millionths::ZERO,
        },
        brightness: Millionths::ONE,
    });
    let set = Command::SetEnvironment {
        project,
        scene,
        environment,
    };
    ui.root.send(set).unwrap();
    ui.settle();

    // High above where the camera and the person are.
    let area = ui.rect(OUTSIDE);
    let sky = area.left_top() + vec2(20.0, 20.0);
    let is_sky = |ui: &mut UiHarness| {
        let frame = ui.harness.render().expect("a rendered frame");
        let at = (sky.to_vec2() * ui.harness.ctx.pixels_per_point()).round();
        let [r, g, b, _] = frame.get_pixel(at.x as u32, at.y as u32).0;
        r.abs_diff(137) < 4 && g.abs_diff(188) < 4 && b == 255
    };
    ui.wait_until("the sky", is_sky);

    let hide = Command::HideEnvironment { project, shot };
    ui.root.send(hide).unwrap();
    ui.settle();
    assert!(!is_sky(&mut ui));
}
