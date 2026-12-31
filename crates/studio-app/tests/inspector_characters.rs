//! Ticket #204: Characters in the Inspector of a generation Node, with which of
//! their images its Endpoint gets, and the way from a Character to the Shots
//! that use it. Results are read back from the engine through the API.

mod common;

use std::path::Path;

use common::TestRoot;
use common::ui::UiHarness;
use egui::{Key, vec2};
use egui_kittest::kittest::Queryable;
use studio_core::api::{Command, Reply};
use studio_core::{
    CharacterId, CharacterReference, NodeId, ParamValue, ProjectId, Rational, ShotId,
};
use studio_ui::Selection;

struct Film {
    ui: UiHarness<'static>,
    project: ProjectId,
    /// "Lighthouse", which has a prompt, a still and a video of it, and "Pier",
    /// which has nothing.
    shots: [ShotId; 2],
    still: NodeId,
    /// Ana, shown by three images, Rex by two and Bo by none.
    cast: [CharacterId; 3],
}

const STILL: &str = "Text to image #2";

fn open() -> Film {
    let root = TestRoot::with_config(|config| config.providers.test_provider.steered = true);
    let mut ui = UiHarness::restored_in(root, None);
    ui.harness.set_size(vec2(1280.0, 1400.0));
    let (project, bundle, _) = ui.root.create("Pilot", "");
    let photo = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lighthouse.png");
    let images = ["front", "side", "back"].map(|name| {
        let file = ui.root.dir().join(format!("{name}.png"));
        std::fs::copy(&photo, &file).unwrap();
        ui.root.import(project, file)
    });
    let cast = [("Ana", 3), ("Rex", 2), ("Bo", 0)].map(|(name, count)| {
        let name = name.to_owned();
        let created = ui.root.send(Command::CreateCharacter { project, name });
        let Ok(Reply::CharacterCreated { character, .. }) = created else {
            panic!("expected CharacterCreated, got {created:?}");
        };
        let references = images[..count]
            .iter()
            .map(|&asset| CharacterReference { asset, crop: None });
        let set = Command::SetCharacterReferences {
            project,
            character,
            references: references.collect(),
        };
        ui.root.send(set).unwrap();
        character
    });
    let shots = ["Lighthouse", "Pier"].map(|name| ui.root.create_shot(project, None, name));
    let shots = shots.map(Result::unwrap);
    let shot = shots[0];
    let text = ParamValue::Text("A lighthouse".to_owned());
    let prompt = ui.root.add_node(project, shot, "prompt", [("text", text)]);
    let still = ui.root.add_node(project, shot, "text_to_image", []);
    let length = ParamValue::Rational(Rational::whole(1));
    let video = (ui.root).add_node(project, shot, "image_to_video", [("duration", length)]);
    (ui.root).connect(project, shot, (prompt, "text"), (still, "prompt"));
    (ui.root).connect(project, shot, (prompt, "text"), (video, "prompt"));
    (ui.root).connect(project, shot, (still, "image"), (video, "first_image"));
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    let project = ui.engine_project().0;
    ui.click("Shot");
    ui.click("Lighthouse");
    // A Node is drawn once the canvas has measured it.
    ui.harness.run_ok();
    Film {
        ui,
        project,
        shots,
        still,
        cast,
    }
}

impl Film {
    fn select(&mut self, node: &str) {
        let found = self.ui.painted_at(node);
        assert_eq!(found.len(), 1, "{node:?} is drawn {} times", found.len());
        self.ui.click_at(found[0].center());
    }

    /// The Characters that `node` asks for.
    fn asked_for(&self, node: NodeId) -> Vec<CharacterId> {
        let snapshot = self.ui.root.snapshot(self.project);
        let shot = snapshot.project.storyboard.shot(self.shots[0]).unwrap();
        match shot.graph.node(node).unwrap().params.get("characters") {
            Some(ParamValue::Characters(cast)) => cast.clone(),
            None => Vec::new(),
            other => panic!("expected Characters, got {other:?}"),
        }
    }

    fn add(&mut self, name: &str) {
        self.ui.click("Add a Character");
        self.ui.click(name);
        self.ui.harness.key_press(Key::Escape);
        self.ui.settle();
    }

    fn wait_for(&mut self, text: &str) {
        self.ui.wait_until(text, |ui| says(ui, text));
    }
}

/// Whether `text` is somewhere, be it more than once.
fn says(ui: &UiHarness, text: &str) -> bool {
    ui.harness.query_all_by_label_contains(text).count() > 0
}

#[test]
fn a_node_says_which_images_of_its_characters_are_sent() {
    let mut film = open();
    let [ana, rex, _] = film.cast;
    film.select(STILL);

    film.add("Ana");

    assert_eq!(film.asked_for(film.still), [ana]);
    film.add("Rex");
    assert_eq!(film.asked_for(film.still), [ana, rex]);
    // The Endpoint takes four images in all.
    film.wait_for("Left out, as the Endpoint has no room: back.png");
    assert!(
        film.ui
            .harness
            .query_all_by_label("Sent: front.png, side.png")
            .count()
            == 2
    );
    // Those that take fewer Characters are ruled out where any others are.
    if !says(&film.ui, "It takes one Character, not 2.") {
        let list = film.ui.harness.get_by_label_contains("Ruled out: ");
        list.click();
        film.ui.settle();
    }
    assert!(says(&film.ui, "It takes one Character, not 2."));
    assert!(says(&film.ui, "It doesn't take Characters."));

    film.ui.click("Move Rex earlier");
    assert_eq!(film.asked_for(film.still), [rex, ana]);
    film.ui.click("Remove Rex from this Node");
    assert_eq!(film.asked_for(film.still), [ana]);
    film.wait_for("Sent: front.png, side.png, back.png");

    for before in [vec![rex, ana], vec![ana, rex], vec![ana], vec![]] {
        film.ui.command(Key::Z);
        assert_eq!(film.asked_for(film.still), before);
    }
}

#[test]
fn a_character_without_images_leads_to_where_it_gets_some() {
    let mut film = open();
    film.select("Image to video #3");

    film.add("Bo");

    film.wait_for("Bo has no images yet");
    film.wait_for("Node 3 uses the Character Bo, which has no references");
    film.ui.click("Add images of Bo");
    assert!(
        film.ui.has("Rename Character “Bo”"),
        "its panel is in front"
    );
}

#[test]
fn a_character_leads_to_a_cue_that_uses_it() {
    let mut film = open();
    let rex = film.cast[1];
    let cue = film.ui.root.create_cue(film.project, "Narration");
    // As another client may have it.
    let cast = ParamValue::Characters(vec![rex]);
    let node = (film.ui.root).add_node(film.project, cue, "text_to_image", [("characters", cast)]);
    film.ui.settle();

    film.ui.click("Characters");
    film.ui.click("Delete Character “Rex”");
    assert!(says(&film.ui, "Used in Cue “Narration”"));
    film.ui.click("Keep “Rex”");
    film.ui.click("Go to Cue “Narration”, which uses “Rex”");

    let owner = cue.into();
    let selected = film.ui.harness.state().selection();
    assert_eq!(selected, Selection::Node { owner, node });
}

#[test]
fn a_character_leads_to_the_shots_that_use_it_and_says_so_before_it_goes() {
    let mut film = open();
    let [ana, ..] = film.cast;
    film.select(STILL);
    film.add("Ana");
    film.ui.click("Pier");
    film.ui.click("Characters");
    assert!(says(&film.ui, "No Shot or Cue uses it yet."));

    film.ui.click("Go to Shot “Lighthouse”, which uses “Ana”");

    let used = Selection::Node {
        owner: film.shots[0].into(),
        node: film.still,
    };
    assert_eq!(film.ui.harness.state().selection(), used);

    let names = |film: &Film| -> Vec<String> {
        let characters = film.ui.root.snapshot(film.project).project.characters;
        characters.into_iter().map(|c| c.name).collect()
    };
    film.ui.click("Delete Character “Ana”");
    assert!(says(&film.ui, "Used in Shot “Lighthouse”"));
    film.ui.click("Keep “Ana”");
    assert_eq!(names(&film), ["Ana", "Rex", "Bo"]);
    film.ui.click("Delete Character “Ana”");
    film.ui.click("Delete “Ana” all the same");
    assert_eq!(names(&film), ["Rex", "Bo"]);
    assert_eq!(film.asked_for(film.still), [ana]);

    film.ui.click("Inspector");
    film.wait_for("It was deleted.");
    film.wait_for("Node 2 uses Character 1, which does not exist");
    film.ui.click("Remove Character 1 from this Node");
    assert_eq!(film.asked_for(film.still), []);

    // One that nobody uses is asked nothing about.
    film.ui.click("Characters");
    film.ui.click("Delete Character “Bo”");
    assert_eq!(names(&film), ["Rex"]);
}
