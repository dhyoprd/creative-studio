//! Ticket #336: beside its picture a Shot's Set is a list, of what it inherits of
//! its Location and of what is its own. What is selected there is changed by
//! numbers in the Inspector. Results are read back from the engine through the
//! API.

mod common;

use common::ui::UiHarness;
use egui::Key;
use egui_kittest::kittest::{NodeT, Queryable};
use studio_core::api::{Command, Reply};
use studio_core::{
    Color, Environment, EnvironmentKind, LightKind, LightSettings, Location, Millionths, Project,
    ProjectId, Set, SetHolder, SetItemId, ShotId, SimpleShape, Transform,
};

/// Two Shots at a pier, which has a crate and a lamp. "Arrival" is selected and its
/// Set is in front.
struct Pier {
    ui: UiHarness<'static>,
    project: ProjectId,
    arrival: ShotId,
    farewell: ShotId,
    crate_: SetItemId,
}

const CRATE: &str = "Crate, Set Piece, in the Location";
const LAMP: &str = "Lamp, Point light, in the Location";
const LOCATION: &str = "Location of “Pier”, 2 Shots";

fn millionths<const N: usize>(numbers: [f64; N]) -> [Millionths; N] {
    numbers.map(|number| Millionths::new(number).unwrap())
}

fn open() -> Pier {
    let mut ui = UiHarness::open();
    let (project, bundle, _) = ui.root.create("Pilot", "");
    let scene = ui.root.create_scene(project, "Pier").unwrap();
    let shot = |name| ui.root.create_shot(project, Some(scene), name).unwrap();
    let [arrival, farewell] = ["Arrival", "Farewell"].map(shot);
    let shape = SimpleShape::Box;
    let asset = match ui.root.send(Command::AddSimpleShape { project, shape }) {
        Ok(Reply::AssetKept { asset, .. }) => asset,
        other => panic!("expected AssetKept, got {other:?}"),
    };
    let holder = SetHolder::Scene(scene);
    let placed = ui.root.send(Command::PlaceSetPiece {
        project,
        holder,
        asset,
        name: Some("Crate".to_owned()),
        transform: Transform::default(),
    });
    let Ok(Reply::SetItemPlaced { item: crate_, .. }) = placed else {
        panic!("expected SetItemPlaced, got {placed:?}");
    };
    let position = millionths([1.0, 2.0, 1.0]);
    let lamp = Command::PlaceLight {
        project,
        holder,
        name: Some("Lamp".to_owned()),
        settings: LightSettings {
            kind: LightKind::Point { position },
            color: Color::WHITE,
            brightness: Millionths::whole(10),
        },
    };
    ui.root.send(lamp).unwrap();
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    let project = ui.engine_project().0;
    ui.click("Shot");
    ui.click("Set Viewport");
    ui.click("Arrival");
    Pier {
        ui,
        project,
        arrival,
        farewell,
        crate_,
    }
}

impl Pier {
    fn now(&self) -> Project {
        self.ui.root.snapshot(self.project).project
    }

    fn location(&self) -> Location {
        let storyboard = self.now().storyboard;
        storyboard.scene_of(self.arrival).unwrap().location.clone()
    }

    fn set(&self, shot: ShotId) -> Set {
        self.now().storyboard.shot(shot).unwrap().set.clone()
    }

    /// Where the crate is that the Location has.
    fn crate_at(&self) -> [Millionths; 3] {
        self.location().items.set_pieces[0].transform.position
    }

    fn undo(&mut self) {
        self.ui.command(Key::Z);
    }

    /// Picks `item` in the menu that is open. Others are called so elsewhere.
    fn pick(&mut self, item: &str) {
        let role = egui::Role::Button;
        self.ui.harness.get_by_role_and_label(role, item).click();
        self.ui.settle();
    }

    /// Types `text` into the box labelled `label`, and lets go of it.
    fn fill(&mut self, label: &str, text: &str) {
        let field = self.ui.harness.get_by_label(label);
        field.scroll_to_me();
        field.focus();
        self.ui.settle();
        self.ui.harness.get_by_label(label).type_text(text);
        self.ui.settle();
        self.ui.harness.key_press(Key::Enter);
        self.ui.settle();
    }

    fn shown(&self, label: &str) -> String {
        let field = self.ui.harness.get_by_label(label);
        field.accesskit_node().value().unwrap_or_default()
    }

    /// Goes on to the next widget by keyboard until it is the one called `label`.
    fn tab_to(&mut self, label: &str) {
        let mut reached = Vec::new();
        for _ in 0..80 {
            self.ui.harness.key_press(Key::Tab);
            self.ui.settle();
            let name = self.focused();
            if name == label {
                return;
            }
            reached.push(name);
        }
        panic!("the keyboard never got to {label:?}: {reached:?}");
    }

    /// What has the keyboard.
    fn focused(&self) -> String {
        self.ui.focused().map(|(name, _)| name).unwrap_or_default()
    }

    fn press(&mut self, key: Key) {
        self.ui.harness.key_press(key);
        self.ui.settle();
    }
}

#[test]
fn the_list_has_what_is_inherited_and_what_is_the_shots_own() {
    let mut pier = open();
    assert!(pier.ui.has("In the Location of “Pier”"));
    assert!(pier.ui.has("In this Shot alone"));
    assert!(pier.ui.has(CRATE) && pier.ui.has(LAMP));
    assert!(pier.ui.has(LOCATION) && pier.ui.has("This Shot"));

    // One in no Scene has only its own.
    let project = pier.project;
    pier.ui.root.create_shot(project, None, "Dream").unwrap();
    pier.ui.settle();
    pier.ui.click("Dream");
    assert!(!pier.ui.has(CRATE));
    assert!(!pier.ui.is_enabled("No Location"));

    // The list leaves the room to the picture.
    pier.ui.click("Arrival");
    let narrow = pier.ui.rect("The Set of Arrival from outside").width();
    pier.ui.click("List");
    assert!(!pier.ui.has(CRATE));
    let wide = pier.ui.rect("The Set of Arrival from outside").width();
    assert!(wide > narrow + 100.0, "{narrow} and then {wide}");
}

#[test]
fn what_is_inherited_is_hidden_and_shown_from_the_list() {
    let mut pier = open();
    pier.ui.click(CRATE);
    pier.ui.click("Hide here");
    assert!(pier.set(pier.arrival).hidden.contains(&pier.crate_));
    assert!(pier.set(pier.farewell).hidden.is_empty());
    assert!(
        pier.ui
            .has("Crate, Set Piece, in the Location, hidden here")
    );
    assert!(!pier.ui.is_enabled("Change only here"));

    pier.ui.click("Show here");
    assert!(pier.set(pier.arrival).hidden.is_empty());
    assert!(pier.ui.has(CRATE));
    pier.undo();
    assert!(pier.set(pier.arrival).hidden.contains(&pier.crate_));
}

#[test]
fn an_inherited_item_is_changed_only_here() {
    let mut pier = open();
    pier.ui.click(CRATE);
    // While changes are for this Shot, it is for all of them.
    assert!(!pier.ui.is_enabled("Set Piece position x"));
    pier.ui.click("Change only here");

    let set = pier.set(pier.arrival);
    assert!(set.hidden.contains(&pier.crate_));
    let [own] = &set.items.set_pieces[..] else {
        panic!("it has {:?}", set.items.set_pieces);
    };
    assert_eq!(own.name, "Crate");
    // The copy is selected, and its numbers are the Shot's alone.
    assert!(pier.ui.is_enabled("Set Piece position x"));
    pier.fill("Set Piece position x", "-1.25");
    let own = pier.set(pier.arrival).items.set_pieces[0].clone();
    assert_eq!(own.transform.position, millionths([-1.25, 0.0, 0.0]));
    assert_eq!(pier.crate_at(), millionths([0.0; 3]));

    // Each was one step.
    pier.undo();
    pier.undo();
    assert_eq!(pier.set(pier.arrival), Set::default());
}

#[test]
fn a_number_is_set_for_all_shots_and_undone_in_one_step() {
    let mut pier = open();
    pier.ui.click(CRATE);
    pier.ui.click("Change for all Shots");
    pier.fill("Set Piece position x", "2.5");
    assert_eq!(pier.crate_at(), millionths([2.5, 0.0, 0.0]));
    assert_eq!(pier.shown("Set Piece position x"), "2.5");
    for shot in [pier.arrival, pier.farewell] {
        assert_eq!(pier.set(shot), Set::default());
    }
    pier.undo();
    assert_eq!(pier.crate_at(), millionths([0.0; 3]));

    // It is turned by angles and scaled by side.
    pier.fill("Set Piece turn", "90");
    pier.fill("Set Piece scale y", "-2");
    let transform = pier.location().items.set_pieces[0].transform;
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let turned = millionths([0.0, half, 0.0, half]);
    assert_eq!(transform.rotation, turned);
    assert_eq!(transform.scale, millionths([1.0, -2.0, 1.0]));
    assert_eq!(pier.shown("Set Piece turn"), "90");
    // Three quarters to the left are one to the right, and stay as they were typed.
    pier.fill("Set Piece turn", "270");
    let transform = pier.location().items.set_pieces[0].transform;
    assert_eq!(transform.rotation[1].value(), -turned[1].value());
    assert_eq!(transform.rotation[3], turned[3]);
    assert_eq!(pier.shown("Set Piece turn"), "270");
    pier.undo();
    assert_eq!(pier.shown("Set Piece turn"), "90");
    // Straight down there are many turns that look the same.
    pier.fill("Set Piece tilt", "-90");
    pier.fill("Set Piece turn", "30");
    let angles = ["turn", "tilt", "roll"].map(|name| pier.shown(&format!("Set Piece {name}")));
    assert_eq!(angles, ["30", "-90", "0"]);
    // What is kept to a millionth is shown so.
    pier.fill("Set Piece position x", "0.000125");
    assert_eq!(pier.shown("Set Piece position x"), "0.000125");
    for _ in 0..3 {
        pier.undo();
    }
    let transform = pier.location().items.set_pieces[0].transform;

    // What is no number, and what can't be, is refused with the reason.
    pier.fill("Set Piece scale y", "tall");
    assert!(pier.ui.mentions("“tall” is not a number"));
    pier.fill("Set Piece scale y", "0");
    assert!(pier.ui.mentions("it is scaled to nothing"));
    assert_eq!(pier.location().items.set_pieces[0].transform, transform);

    // Another Shot of the Scene is looked at as the one before, and one of no
    // other isn't.
    pier.ui.click("Farewell");
    assert!(pier.ui.has("Add to the Location"));
    let project = pier.project;
    pier.ui.root.create_shot(project, None, "Dream").unwrap();
    pier.ui.settle();
    pier.ui.click("Dream");
    assert!(pier.ui.has("Add to this Shot"));
    // Nor is it on the way back: who it is for has to be said again.
    pier.ui.click("Farewell");
    assert!(pier.ui.has("Add to this Shot"));
}

#[test]
fn a_light_is_added_to_the_location_and_set_by_numbers() {
    let mut pier = open();
    pier.ui.click(LOCATION);
    pier.ui.click("Add to the Location");
    pier.ui.click("Spot light");
    let lights = pier.location().items.lights;
    assert_eq!(lights.len(), 2);
    assert_eq!(lights[1].name, "Spot light");
    assert!(pier.set(pier.arrival).items.lights.is_empty());

    // It is selected, and so can be changed at once.
    pier.fill("Light brightness", "40");
    pier.fill("Light colour", "#FF0080");
    pier.fill("Light tilt", "-90");
    pier.fill("Light outer cone", "50");
    let light = pier.location().items.lights[1].settings;
    assert_eq!(light.brightness, Millionths::whole(40));
    assert_eq!(light.color.0[0], Millionths::ONE);
    assert_eq!(light.color.0[1], Millionths::ZERO);
    assert!((light.color.0[2].value() - 0.215_861).abs() < 1e-5);
    let LightKind::Spot {
        direction, outer, ..
    } = light.kind
    else {
        panic!("it is {:?}", light.kind);
    };
    assert_eq!(direction, millionths([0.0, -1.0, 0.0]));
    assert_eq!(outer, Millionths::whole(50));
    pier.fill("Light outer cone", "10");
    assert!(
        pier.ui
            .mentions("its cone must be wider outside than inside")
    );
    for _ in 0..5 {
        pier.undo();
    }
    assert_eq!(pier.location().items.lights.len(), 1);
}

#[test]
fn what_is_added_to_the_shot_stands_on_the_ground_in_it_alone() {
    let mut pier = open();
    pier.ui.click("Add to this Shot");
    pier.ui.click("Simple shape");
    pier.pick("Ball");
    let before = pier.location();
    let set = pier.set(pier.arrival);
    let [ball] = &set.items.set_pieces[..] else {
        panic!("it has {:?}", set.items.set_pieces);
    };
    assert_eq!(ball.name, "Ball");
    // It came with its Asset in one step.
    assert_eq!(pier.now().assets.len(), 2);
    pier.undo();
    assert_eq!(pier.now().assets.len(), 1);
    assert_eq!(pier.set(pier.arrival), Set::default());
    pier.ui.command_shift(Key::Z);
    pier.ui.click("Ball, Set Piece, in this Shot alone");
    assert!(pier.ui.is_enabled("Set Piece position y"));

    // One that is an Asset already is one more of it, and nobody is told so.
    pier.ui.click("Add to this Shot");
    pier.ui.click("Simple shape");
    pier.pick("Box");
    assert!(!pier.ui.mentions("It is an Asset already"));
    assert_eq!(pier.set(pier.arrival).items.set_pieces.len(), 2);
    assert_eq!(pier.now().assets.len(), 2);

    // And so is one of the project's Assets.
    pier.ui.click("Add to this Shot");
    pier.ui.click("3D Asset");
    pier.pick("Ball");
    assert_eq!(pier.set(pier.arrival).items.set_pieces.len(), 3);
    assert_eq!(pier.location(), before);
    pier.ui.click("Remove");
    assert_eq!(pier.set(pier.arrival).items.set_pieces.len(), 2);
}

#[test]
fn an_environment_is_added_set_hidden_and_removed() {
    let mut pier = open();
    let file = pier.ui.root.bundles().join("sky.hdr");
    let mut sky = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 2 +X 4\n".to_vec();
    sky.extend([16, 32, 128, 130].repeat(8));
    std::fs::write(&file, sky).unwrap();
    let asset = pier.ui.root.import(pier.project, file);
    pier.ui.settle();

    // It is a Location's, and never a Shot's own.
    pier.ui.click("Add to this Shot");
    assert!(!pier.ui.is_enabled("Environment"));
    pier.press(Key::Escape);
    pier.ui.click(LOCATION);
    pier.ui.click("Add to the Location");
    pier.ui.click("Environment");
    pier.fill("Environment colour", "#FFFFFF");
    pier.fill("Environment brightness", "0.5");
    let now = pier.location().environment.unwrap();
    assert_eq!(now.kind, EnvironmentKind::Color(Color::WHITE));
    assert_eq!(now.brightness, Millionths::new(0.5).unwrap());

    pier.ui.click("Environment picture");
    pier.ui.click("sky.hdr");
    pier.fill("Environment turn", "-90");
    let turned = Environment {
        kind: EnvironmentKind::Picture {
            asset,
            turn: Millionths::whole(270),
        },
        brightness: Millionths::new(0.5).unwrap(),
    };
    assert_eq!(pier.location().environment, Some(turned));
    assert!(pier.ui.has("Environment, sky.hdr, in the Location"));

    pier.ui.click("This Shot");
    assert!(!pier.ui.is_enabled("Environment turn"));
    assert!(!pier.ui.has("Change only here"));
    pier.ui.click("Hide here");
    assert!(pier.set(pier.arrival).hides_environment);
    assert!(!pier.set(pier.farewell).hides_environment);
    pier.ui.click("Change for all Shots");
    pier.ui.click("Remove");
    assert_eq!(pier.location().environment, None);
    pier.undo();
    assert_eq!(pier.location().environment, Some(turned));
}

#[test]
fn all_of_it_works_by_keyboard() {
    let mut pier = open();
    pier.ui.harness.get_by_label("This Shot").focus();
    pier.ui.settle();
    pier.tab_to(CRATE);
    pier.press(Key::Space);
    pier.tab_to("Hide here");
    pier.press(Key::Enter);
    assert!(pier.set(pier.arrival).hidden.contains(&pier.crate_));

    // Delete takes only away what changes are for.
    pier.ui.harness.get_by_label(LAMP).focus();
    pier.press(Key::Delete);
    assert_eq!(pier.location().items.lights.len(), 1);
    pier.press(Key::Enter);
    pier.tab_to("Change for all Shots");
    pier.press(Key::Enter);
    assert_eq!(pier.focused(), LAMP);
    pier.tab_to("Rename");
    pier.press(Key::Enter);
    // The box has the keyboard, and all of the old name is selected.
    let typed = egui::Event::Text("Lantern".to_owned());
    pier.ui.harness.event(typed);
    pier.ui.settle();
    pier.press(Key::Enter);
    assert_eq!(pier.location().items.lights[0].name, "Lantern");
    // The keyboard is where it was.
    assert_eq!(pier.focused(), "Lantern, Point light, in the Location");

    // What is added has it next, and what is beside it once that is removed.
    pier.ui.click("Add to the Location");
    pier.pick("Point light");
    assert_eq!(pier.focused(), "Point light, Point light, in the Location");
    pier.tab_to("Remove");
    pier.press(Key::Enter);
    assert_eq!(pier.focused(), "Lantern, Point light, in the Location");
    pier.press(Key::Delete);
    assert!(pier.location().items.lights.is_empty());
}
