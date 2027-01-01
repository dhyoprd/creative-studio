//! A Location that two Shots share, in the workspace, with something in it.

use egui::Key;
use egui_kittest::kittest::{NodeT, Queryable};
use studio_core::api::{Command, Reply};
use studio_core::{
    Color, LightKind, LightSettings, Location, Millionths, Project, ProjectId, Set, SetHolder,
    SetItemId, ShotId, SimpleShape, Transform,
};

use super::ui::UiHarness;

/// Two Shots at a pier, which has a crate and a lamp. "Arrival" is selected and its
/// Set is in front.
pub struct Pier {
    pub ui: UiHarness<'static>,
    pub project: ProjectId,
    pub arrival: ShotId,
    pub farewell: ShotId,
    pub crate_: SetItemId,
}

pub const CRATE: &str = "Crate, Set Piece, in the Location";
pub const LAMP: &str = "Lamp, Point light, in the Location";
pub const LOCATION: &str = "Location of “Pier”, 2 Shots";

pub fn millionths<const N: usize>(numbers: [f64; N]) -> [Millionths; N] {
    numbers.map(|number| Millionths::new(number).unwrap())
}

/// The workspace with it.
pub fn open() -> Pier {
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
    pub fn now(&self) -> Project {
        self.ui.root.snapshot(self.project).project
    }

    pub fn location(&self) -> Location {
        let storyboard = self.now().storyboard;
        storyboard.scene_of(self.arrival).unwrap().location.clone()
    }

    pub fn set(&self, shot: ShotId) -> Set {
        self.now().storyboard.shot(shot).unwrap().set.clone()
    }

    /// Where the crate is that the Location has.
    pub fn crate_at(&self) -> [Millionths; 3] {
        self.location().items.set_pieces[0].transform.position
    }

    pub fn undo(&mut self) {
        self.ui.command(Key::Z);
    }

    /// Picks `item` in the menu that is open. Others are called so elsewhere.
    pub fn pick(&mut self, item: &str) {
        let role = egui::Role::Button;
        self.ui.harness.get_by_role_and_label(role, item).click();
        self.ui.settle();
    }

    /// Types `text` into the box labelled `label`, and lets go of it.
    pub fn fill(&mut self, label: &str, text: &str) {
        let field = self.ui.harness.get_by_label(label);
        field.scroll_to_me();
        field.focus();
        self.ui.settle();
        self.ui.harness.get_by_label(label).type_text(text);
        self.ui.settle();
        self.ui.harness.key_press(Key::Enter);
        self.ui.settle();
    }

    pub fn shown(&self, label: &str) -> String {
        let field = self.ui.harness.get_by_label(label);
        field.accesskit_node().value().unwrap_or_default()
    }

    /// Goes on to the next widget by keyboard until it is the one called `label`.
    pub fn tab_to(&mut self, label: &str) {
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
    pub fn focused(&self) -> String {
        self.ui.focused().map(|(name, _)| name).unwrap_or_default()
    }

    pub fn press(&mut self, key: Key) {
        self.ui.harness.key_press(key);
        self.ui.settle();
    }
}
