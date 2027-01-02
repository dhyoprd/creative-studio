//! Ticket #337: a Set is arranged by the pointer. What is clicked in the picture is
//! selected, its handles move it, and new things stand where they are let go.
//! Results are read back from the engine through the API.

mod common;

use common::pier::{CRATE, LAMP, LOCATION, Pier, millionths, open};
use egui::{Key, Pos2, pos2, vec2};
use studio_core::api::Command;
use studio_core::{
    Camera, CameraKey, Color, LightKind, LightSettings, Millionths, Rational, SetHolder, SetPiece,
    SetPieceChange, SimpleShape, Transform,
};
use studio_render::{Orbit, View};

const OUTSIDE: &str = "The Set of Arrival from outside";
const LENS: &str = "What the camera of Arrival films";
/// On the top of the crate, which is a metre to each side and stands where the world
/// begins. Nothing is before it in the view from outside, as it is at first.
const TOP: [f64; 3] = [0.1, 1.0, 0.1];
/// What the Inspector has of a Set Piece that is selected.
const PIECE_SELECTED: &str = "Set Piece position x";

impl Pier {
    /// Where the view from outside, as it is at first, shows `point`.
    fn shows(&self, point: [f64; 3]) -> Pos2 {
        let area = self.ui.rect(OUTSIDE);
        let aspect = f64::from(area.width() / area.height());
        let view = View::outside(&Orbit::default(), aspect);
        let [x, y] = view.seen(point).unwrap();
        area.center() + vec2(x as f32 * area.width(), -y as f32 * area.height()) / 2.0
    }

    fn click_on(&mut self, point: [f64; 3]) {
        let at = self.shows(point);
        self.ui.click_at(at);
    }

    /// Presses the first button at `from` and moves to `to`, without letting go.
    fn hold(&mut self, from: Pos2, to: Pos2) {
        let harness = &mut self.ui.harness;
        harness.hover_at(from);
        harness.run_ok();
        harness.drag_at(from);
        harness.run_ok();
        harness.hover_at(from.lerp(to, 0.5));
        harness.run_ok();
        harness.hover_at(to);
        harness.run_ok();
    }

    fn let_go(&mut self, at: Pos2) {
        self.ui.harness.drop_at(at);
        self.ui.harness.run_ok();
        self.ui.settle();
    }

    /// Drags the level ring of the handles at `middle` a part of its way around. It is 75 points
    /// from there where the view looks across it.
    fn pan(&mut self, middle: [f64; 3]) {
        let around = Orbit::default().around;
        let beside = |x: f64, z: f64| [middle[0] + x, middle[1], middle[2] + z];
        let metre = self.shows(beside(around.cos(), -around.sin()));
        let size = 75.0 / f64::from(metre.distance(self.shows(middle)));
        let ring = |turn: f64| {
            let (sin, cos) = (turn - around).sin_cos();
            self.shows(beside(size * cos, size * sin))
        };
        let (start, end) = (ring(0.2), ring(0.9));
        self.hold(start, end);
        self.let_go(end);
    }

    fn revision(&self) -> studio_core::Revision {
        self.ui.root.snapshot(self.project).revision
    }

    /// What the Shot has of its own.
    fn own(&self) -> Vec<SetPiece> {
        self.set(self.arrival).items.set_pieces
    }

    fn adds(&mut self, shape: SimpleShape, position: [f64; 3]) {
        let place = Command::PlaceSimpleShape {
            project: self.project,
            holder: SetHolder::Shot(self.arrival),
            shape,
            name: None,
            transform: Transform {
                position: millionths(position),
                ..Transform::default()
            },
        };
        self.ui.root.send(place).unwrap();
        self.ui.settle();
    }
}

fn assert_near(found: [Millionths; 3], wanted: [f64; 3], most: f64) {
    let pairs = found.iter().zip(wanted);
    let is_near = pairs
        .into_iter()
        .all(|(a, b)| (a.value() - b).abs() <= most);
    assert!(is_near, "{found:?} for {wanted:?}");
}

#[test]
fn a_click_selects_the_nearest_and_beside_everything_nothing() {
    let mut pier = open();
    pier.click_on(TOP);
    assert!(pier.ui.has(PIECE_SELECTED));
    pier.click_on([1.0, 2.0, 1.0]);
    assert!(!pier.ui.has(PIECE_SELECTED));
    assert!(pier.ui.has("Light brightness"));

    let corner = pier.ui.rect(OUTSIDE).right_top() + vec2(-20.0, 20.0);
    pier.ui.click_at(corner);
    assert!(!pier.ui.has("Light brightness"));
    assert!(pier.ui.has(OUTSIDE), "the Shot is still selected");

    // The camera has its handles again, and is moved by them.
    let before = pier.set(pier.arrival).camera.at(Rational::ZERO);
    let at = pier.shows(before.position.map(Millionths::value));
    pier.hold(at, at + vec2(-30.0, -20.0));
    pier.let_go(at + vec2(-30.0, -20.0));
    let after = pier.set(pier.arrival).camera.at(Rational::ZERO);
    assert_ne!(after.position, before.position);
    pier.undo();

    // While something else is selected, a click on it does the same.
    pier.click_on(TOP);
    pier.ui.click_at(at);
    assert!(!pier.ui.has(PIECE_SELECTED));

    // Through the lens, the crate is in the middle.
    pier.ui.click("Lens");
    let middle = pier.ui.rect(LENS).center();
    pier.ui.click_at(middle);
    assert!(pier.ui.has(PIECE_SELECTED));
    // Nothing looked at changes the project.
    assert_eq!(pier.own(), []);

    // Its handles are there in this view too: the camera looks at where it stands.
    pier.ui.click("Change for all Shots: Crate");
    let end = middle + vec2(25.0, 0.0);
    pier.hold(middle, end);
    pier.let_go(end);
    assert_ne!(pier.crate_at(), millionths([0.0; 3]));
}

#[test]
fn a_drag_moves_a_set_piece_in_one_undo_step() {
    let mut pier = open();
    pier.click_on(TOP);
    pier.ui.click("Change for all Shots: Crate");
    let before = pier.revision();
    let start = pier.shows([0.0; 3]);
    let end = start + vec2(50.0, -40.0);
    pier.hold(start, end);
    assert_eq!(pier.revision(), before, "not sent yet");
    pier.let_go(end);
    let moved = pier.location().items.set_pieces[0].transform;
    let off = pier
        .shows(moved.position.map(Millionths::value))
        .distance(end);
    assert!(off < 1.0, "the crate is {off} points from the pointer");
    let position = moved.position;
    assert_eq!(
        moved,
        Transform {
            position,
            ..Transform::default()
        }
    );
    assert!(pier.ui.has(PIECE_SELECTED), "it is still selected");
    pier.undo();
    assert_eq!(pier.crate_at(), millionths([0.0; 3]));
    assert_eq!(pier.set(pier.arrival).items.set_pieces, []);

    // Given up, it goes back to where it was and nothing is sent.
    let before = pier.revision();
    pier.hold(start, end);
    pier.press(Key::Escape);
    pier.let_go(end);
    assert_eq!(pier.revision(), before);
    assert!(!pier.ui.is_enabled("Reset view"));
}

/// The ring that lies level turns, and the circle around all of it scales.
#[test]
fn a_set_piece_is_turned_and_scaled_by_its_handles() {
    let mut pier = open();
    pier.click_on(TOP);
    pier.ui.click("Change for all Shots: Crate");
    pier.pan([0.0; 3]);
    let turned = pier.location().items.set_pieces[0].transform;
    let [x, y, z, _] = turned.rotation.map(Millionths::value);
    assert!(
        x.abs() < 1e-5 && z.abs() < 1e-5 && y.abs() > 0.1,
        "{turned:?}"
    );
    assert_eq!(turned.scale, Transform::default().scale);

    let middle = pier.shows([0.0; 3]);
    pier.ui.click("Scale");
    // 75 points, and a little more, from its middle.
    let from = middle + vec2(0.0, 84.0);
    let to = middle + vec2(0.0, 126.0);
    pier.hold(from, to);
    pier.let_go(to);
    let scaled = pier.location().items.set_pieces[0].transform;
    assert_near(scaled.scale, [1.5; 3], 0.01);
    assert_eq!(scaled.rotation, turned.rotation);
    pier.undo();
    pier.undo();
    let now = pier.location().items.set_pieces[0].transform;
    assert_eq!(now, Transform::default());
}

#[test]
fn a_light_is_moved_by_its_handles() {
    let mut pier = open();
    pier.click_on([1.0, 2.0, 1.0]);
    pier.ui.click("Change for all Shots: Lamp");
    let start = pier.shows([1.0, 2.0, 1.0]);
    let end = start + vec2(-30.0, -30.0);
    pier.hold(start, end);
    pier.let_go(end);
    let LightKind::Point { position } = pier.location().items.lights[0].settings.kind else {
        panic!("it is a point light");
    };
    let off = pier.shows(position.map(Millionths::value)).distance(end);
    assert!(off < 1.0, "the lamp is {off} points from the pointer");

    // A spot light is aimed too, here from along −z.
    let position = [0.0, 1.5, 2.0];
    let kind = LightKind::Spot {
        position: millionths(position),
        direction: millionths([0.0, 0.0, -1.0]),
        inner: Millionths::whole(20),
        outer: Millionths::whole(30),
    };
    let place = Command::PlaceLight {
        project: pier.project,
        holder: SetHolder::Shot(pier.arrival),
        name: Some("Beam".to_owned()),
        settings: LightSettings {
            kind,
            color: Color::WHITE,
            brightness: Millionths::ONE,
        },
    };
    pier.ui.root.send(place).unwrap();
    pier.ui.settle();
    pier.click_on(position);
    pier.pan(position);
    let now = pier.set(pier.arrival).items.lights[0].settings.kind;
    let LightKind::Spot {
        position: still,
        direction,
        ..
    } = now
    else {
        panic!("it is {now:?}");
    };
    assert_eq!(still, millionths(position));
    let [x, y, z] = direction.map(Millionths::value);
    assert!(y.abs() < 1e-5, "{direction:?}");
    assert!(x.abs() > 0.2 && z < 0.0, "{direction:?}");
}

#[test]
fn what_is_inherited_is_not_dragged_but_offers_what_can_be_done() {
    let mut pier = open();
    pier.click_on(TOP);
    let before = pier.revision();
    let start = pier.shows([0.0; 3]);
    pier.hold(start, start + vec2(40.0, 0.0));
    pier.let_go(start + vec2(40.0, 0.0));
    assert_eq!(pier.revision(), before, "the view was turned instead");
    pier.ui.click("Reset view");

    pier.ui.click("Change only here: Crate");
    let [own] = &pier.own()[..] else {
        panic!("it has {:?}", pier.own());
    };
    assert_eq!(own.name, "Crate");
    // The copy has the handles.
    let end = start + vec2(50.0, -40.0);
    pier.hold(start, end);
    pier.let_go(end);
    assert_ne!(pier.own()[0].transform, Transform::default());
    assert_eq!(pier.crate_at(), millionths([0.0; 3]));

    pier.ui.click(LAMP);
    pier.ui.click("Hide here: Lamp");
    assert_eq!(pier.set(pier.arrival).hidden.len(), 2);
}

#[test]
fn an_asset_stands_where_it_is_let_go() {
    let mut pier = open();
    pier.ui.click("Assets");
    let asset = pier.ui.rect("Box").center();
    let top = pier.shows(TOP);
    pier.ui.drag_between(asset, top);
    let [on_top] = &pier.own()[..] else {
        panic!("it has {:?}", pier.own());
    };
    assert_near(on_top.transform.position, TOP, 0.02);
    assert!(pier.ui.is_enabled(PIECE_SELECTED), "it is selected");

    // Beside everything it stands on the ground, and for whom the switch says.
    pier.ui.click(LOCATION);
    let aside = [-2.0, 0.0, 1.0];
    let at = pier.shows(aside);
    pier.ui.drag_between(asset, at);
    let pieces = pier.location().items.set_pieces;
    assert_near(pieces[1].transform.position, aside, 0.05);
    assert_eq!(pieces[1].transform.position[1], Millionths::ZERO);
    assert_eq!(pier.own().len(), 1);
    pier.undo();
    assert_eq!(pier.location().items.set_pieces.len(), 1);
}

#[test]
fn a_set_piece_is_dropped_to_the_floor_and_placed_at_the_camera() {
    let mut pier = open();
    pier.adds(SimpleShape::Ball, [0.2, 3.0, 0.2]);
    pier.ui.click("Ball, Set Piece, in this Shot alone");
    pier.ui.click("Drop to the floor");
    assert_eq!(
        pier.own()[0].transform.position,
        millionths([0.2, 1.0, 0.2])
    );
    let before = pier.revision();
    pier.ui.click("Drop to the floor");
    assert_eq!(pier.revision(), before);
    assert!(pier.ui.mentions("It is there already"));
    pier.undo();
    assert_eq!(
        pier.own()[0].transform.position,
        millionths([0.2, 3.0, 0.2])
    );

    // It looks along x from there, so the front of the ball, its z, faces the other way:
    // moved on, it faces the camera.
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let camera = Camera {
        position: millionths([-3.0, 1.5, 2.0]),
        rotation: millionths([0.0, -half, 0.0, half]),
        ..Camera::default()
    };
    let key = CameraKey {
        time: Rational::ZERO,
        camera,
    };
    let set = Command::SetCamera {
        project: pier.project,
        shot: pier.arrival,
        keys: Some(vec![key]),
    };
    pier.ui.root.apply(set).unwrap();
    pier.ui.settle();
    pier.ui.click("Place at the camera");
    let placed = pier.own()[0].transform;
    assert_eq!(placed.position, camera.position);
    assert_eq!(placed.rotation, camera.rotation);
    let [_, _, front] = camera.axes();
    assert_near(millionths(front), [-1.0, 0.0, 0.0], 1e-5);

    // What is hidden here isn't there to be put anywhere.
    pier.ui.click(LOCATION);
    pier.ui.click(CRATE);
    assert!(pier.ui.is_enabled("Drop to the floor"));
    pier.ui.click("Hide here");
    assert!(!pier.ui.is_enabled("Drop to the floor"));
}

/// What somebody else does to it meanwhile stays, and if it is gone, so is the drag.
#[test]
fn a_drag_changes_only_what_it_drags() {
    let mut pier = open();
    pier.click_on(TOP);
    pier.ui.click("Change for all Shots: Crate");
    let start = pier.shows([0.0; 3]);
    let end = start + vec2(50.0, -40.0);
    pier.hold(start, end);
    let scale = millionths([2.0, 1.0, 1.0]);
    let change = SetPieceChange {
        scale: Some(scale),
        ..SetPieceChange::default()
    };
    let update = Command::UpdateSetPiece {
        project: pier.project,
        item: pier.crate_,
        change,
    };
    pier.ui.root.send(update).unwrap();
    pier.ui.harness.run_ok();
    pier.let_go(end);
    let crate_ = pier.location().items.set_pieces[0].transform;
    assert_eq!(crate_.scale, scale);
    assert_ne!(crate_.position, millionths([0.0; 3]));
    pier.undo();
    assert_eq!(pier.crate_at(), millionths([0.0; 3]));

    pier.hold(start, end);
    let remove = Command::RemoveSetItem {
        project: pier.project,
        item: pier.crate_,
    };
    pier.ui.root.send(remove).unwrap();
    pier.ui.settle();
    pier.ui.harness.hover_at(start);
    pier.ui.harness.run_ok();
    pier.let_go(start);
    assert!(!pier.ui.is_enabled("Reset view"), "nor was the view turned");
}

/// A level camera sees the ground up to the middle of its picture. Dragged over the
/// ground and past that, a Set Piece stays where it was last, still held.
#[test]
fn a_drag_past_the_horizon_is_still_one() {
    let mut pier = open();
    let key = CameraKey {
        time: Rational::ZERO,
        camera: Camera {
            position: millionths([0.0, 1.0, 4.0]),
            rotation: millionths([0.0, 0.0, 0.0, 1.0]),
            ..Camera::default()
        },
    };
    let set = Command::SetCamera {
        project: pier.project,
        shot: pier.arrival,
        keys: Some(vec![key]),
    };
    pier.ui.root.apply(set).unwrap();
    pier.ui.click("Lens");
    pier.ui.click(CRATE);
    pier.ui.click("Change for all Shots");
    let format = pier.now().primary_format;
    let area = pier.ui.rect(LENS);
    let height = area
        .height()
        .min(area.width() * format.height() as f32 / format.width() as f32);
    let width = height * format.width() as f32 / format.height() as f32;
    let [x, y] = View::through(&key.camera, format).seen([0.0; 3]).unwrap();
    let middle = area.center() + vec2(x as f32 * width, -y as f32 * height) / 2.0;
    // The square that moves it over the ground is halfway along both arrows, which
    // are 75 points long where they are seen from aside.
    let metre = {
        let [x, _] = View::through(&key.camera, format)
            .seen([1.0, 0.0, 0.0])
            .unwrap();
        x * f64::from(width) / 2.0
    };
    let half = 37.5 / metre;
    let [x, y] = (View::through(&key.camera, format).seen([half, 0.0, half])).unwrap();
    let square = area.center() + vec2(x as f32 * width, -y as f32 * height) / 2.0;
    let before = pier.revision();
    let sky = pos2(middle.x, area.center().y - 40.0);
    pier.hold(square, square + vec2(10.0, 5.0));
    pier.ui.harness.hover_at(sky);
    pier.ui.harness.run_ok();
    pier.ui.settle();
    assert_eq!(pier.revision(), before, "it is still held");
    pier.press(Key::Escape);
    pier.let_go(sky);
    assert_eq!(pier.revision(), before);

    pier.hold(square, square + vec2(10.0, 5.0));
    pier.let_go(square + vec2(10.0, 5.0));
    let [x, y, z] = pier.crate_at().map(Millionths::value);
    assert!(x > 0.01 && y == 0.0 && z > 0.01, "{x}, {y}, {z}");
}

#[test]
fn the_menu_of_the_view_adds_where_it_was_opened() {
    let mut pier = open();
    let at = pier.shows(TOP);
    pier.ui.secondary_click_at(at);
    pier.ui.click("Simple shape");
    pier.pick("Cylinder");
    let [cylinder] = &pier.own()[..] else {
        panic!("it has {:?}", pier.own());
    };
    assert_near(cylinder.transform.position, TOP, 0.02);

    pier.ui.click(LOCATION);
    let aside = pier.shows([-2.0, 0.0, 1.0]);
    pier.ui.secondary_click_at(aside);
    pier.pick("Environment");
    assert!(pier.location().environment.is_some());
    pier.ui.secondary_click_at(aside);
    pier.pick("Spot light");
    let light = pier.location().items.lights[1].settings.kind;
    let LightKind::Spot { position, .. } = light else {
        panic!("it is {light:?}");
    };
    assert_near(position, [-1.0, 3.0, 3.0], 0.05);
}
