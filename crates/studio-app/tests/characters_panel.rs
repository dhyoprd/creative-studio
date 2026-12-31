//! The Characters panel of the desktop workspace (#202): building the cast out
//! of the project's images. Every gesture is driven through the headless UI,
//! and its result is read back from the engine through the API snapshot, never
//! from what the panel shows.

mod common;

use std::path::{Path, PathBuf};

use common::ui::UiHarness;
use egui::{Key, Role, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use studio_core::api::Command;
use studio_core::{AssetId, Character, CharacterReference, Crop};

/// The MediaReader contract suite's fixtures, shared with `studio-media`.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures")
        .join(name)
}

/// Three images, of 64 by 48 pixels the first two, and a video.
const FILES: [&str; 4] = [
    "quadrants.png",
    "quadrants.jpg",
    "portrait.png",
    "counter-h264.mp4",
];

/// The desktop with a project that holds [`FILES`] and a Character "Ana"
/// without images, showing the Assets on the left and the Characters on the
/// right.
struct Cast {
    ui: UiHarness<'static>,
    assets: [AssetId; 4],
}

fn open() -> Cast {
    let mut ui = UiHarness::open();
    let (project, bundle, _) = ui.root.create("Pilot", "");
    let portrait = ui.root.dir().join("portrait.png");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lighthouse.png"),
        &portrait,
    )
    .unwrap();
    let assets = FILES.map(|name| {
        let file = match name {
            "portrait.png" => portrait.clone(),
            name => fixture(name),
        };
        ui.root.import(project, file)
    });
    let name = "Ana".to_owned();
    let created = Command::CreateCharacter { project, name };
    ui.root.send(created).unwrap();
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    // Room for a selected reference without scrolling.
    ui.harness.set_size(vec2(1280.0, 1400.0));
    ui.click("Shot");
    ui.click("Assets");
    ui.click("Characters");
    Cast { ui, assets }
}

impl Cast {
    fn characters(&self) -> Vec<Character> {
        self.ui.engine_project().1.project.characters
    }

    fn names(&self) -> Vec<String> {
        self.characters().into_iter().map(|c| c.name).collect()
    }

    /// The references of the first Character.
    fn references(&self) -> Vec<CharacterReference> {
        self.characters().remove(0).references
    }

    /// Which of [`FILES`] the first Character's references are, in order.
    fn order(&self) -> Vec<usize> {
        let place = |r: &CharacterReference| self.assets.iter().position(|a| *a == r.asset);
        self.references().iter().filter_map(place).collect()
    }

    /// Drags one of [`FILES`] from the Assets panel onto the first Character.
    fn drag_in(&mut self, file: usize) {
        let to = self.ui.rect("Rename Character “Ana”").left_center() - vec2(40.0, 0.0);
        self.ui.drag_to(FILES[file], to);
    }

    /// Where a reference of the first Character has its row.
    fn row(&self, index: usize) -> egui::Rect {
        let name = FILES[self.order()[index]];
        self.ui
            .rect(&format!("Image {} of “Ana”, {name}", index + 1))
    }

    fn select(&mut self, index: usize) {
        let row = self.row(index);
        self.ui.click_at(row.left_center() + vec2(30.0, 0.0));
    }

    fn type_into(&mut self, label: &str, text: &str) {
        self.ui.click(label);
        self.ui.harness.event(egui::Event::Text(text.to_owned()));
        self.ui.settle();
        self.ui.harness.key_press(Key::Enter);
        self.ui.settle();
    }
}

fn crop(x: u32, y: u32, width: u32, height: u32) -> Option<Crop> {
    Some(Crop {
        x,
        y,
        width,
        height,
    })
}

#[test]
fn a_character_is_built_from_assets_and_each_step_is_undone() {
    let mut cast = open();
    assert!(cast.ui.mentions("No images yet"));

    for file in 0..3 {
        cast.drag_in(file);
    }

    assert_eq!(cast.order(), [0, 1, 2]);
    assert!(cast.ui.has("Main view") && cast.ui.has("View 3"));

    // The last becomes the main view by hand, and the first goes last.
    let (last, first) = (cast.row(2), cast.row(0));
    let above = first.center_top() + vec2(-40.0, 3.0);
    cast.ui.drag_between(last.center() - vec2(40.0, 0.0), above);
    assert_eq!(cast.order(), [2, 0, 1]);
    cast.select(0);
    cast.ui.click("Move down");
    assert_eq!(cast.order(), [0, 2, 1]);
    // It is still the one that is selected.
    cast.ui.click("Move down");
    assert_eq!(cast.order(), [0, 1, 2]);
    cast.ui.click("Make main view");
    assert_eq!(cast.order(), [2, 0, 1]);
    cast.ui.click("Remove image 2 of “Ana”");
    assert_eq!(cast.order(), [2, 1]);

    let steps: [&[usize]; 7] = [
        &[2, 0, 1],
        &[0, 1, 2],
        &[0, 2, 1],
        &[2, 0, 1],
        &[0, 1, 2],
        &[0, 1],
        &[0],
    ];
    for before in steps {
        cast.ui.command(Key::Z);
        assert_eq!(cast.order(), before);
    }
}

#[test]
fn only_an_image_can_be_a_reference() {
    let mut cast = open();

    cast.drag_in(3);

    assert_eq!(cast.references(), []);
    let why = "counter-h264.mp4 is a video. Only an image can show what Ana looks like.";
    assert!(cast.ui.mentions(why));
}

#[test]
fn a_reference_is_cropped_on_its_picture_or_in_numbers() {
    let mut cast = open();
    cast.drag_in(0);
    cast.select(0);
    cast.ui.wait_until("its picture", |ui| {
        ui.harness.state().texture_registrations() > 0
    });
    cast.ui.settle();

    // The picture is 64 by 48 pixels. Its right half is drawn on it.
    let picture = cast.ui.rect("Picture to crop");
    assert!((picture.width() / picture.height() - 64.0 / 48.0).abs() < 0.01);
    let to = picture.right_bottom() + vec2(5.0, 5.0);
    cast.ui.drag_between(picture.center_top(), to);
    assert_eq!(cast.references()[0].crop, crop(32, 0, 32, 48));
    assert!(cast.ui.has("Main view, 32×48 of it"));

    cast.type_into("Crop width", "20");
    assert_eq!(cast.references()[0].crop, crop(32, 0, 20, 48));
    cast.type_into("Crop top", "30");
    assert_eq!(cast.references()[0].crop, crop(32, 30, 20, 18));
    cast.type_into("Crop width", "33");
    assert_eq!(cast.references()[0].crop, crop(32, 30, 20, 18));
    assert!(cast.ui.mentions("a whole number of pixels from 1 to 32"));

    cast.ui.click("Use the whole image");
    assert_eq!(cast.references()[0].crop, None);
    for before in [
        crop(32, 30, 20, 18),
        crop(32, 0, 20, 48),
        crop(32, 0, 32, 48),
        None,
    ] {
        cast.ui.command(Key::Z);
        assert_eq!(cast.references()[0].crop, before);
    }
    assert_eq!(cast.order(), [0]);
}

#[test]
fn a_name_that_cannot_be_is_explained_where_it_is_typed() {
    let mut cast = open();
    let taken = "Character 1 is already named \"Ana\".";

    cast.ui.click("Add Character");
    assert!(cast.ui.has("Its name is blank."));
    cast.type_into("Character name", "Ana");
    assert!(cast.ui.has(taken));
    assert_eq!(cast.names(), ["Ana"]);
    cast.ui.harness.event(egui::Event::Text("bel".to_owned()));
    cast.ui.settle();
    assert!(!cast.ui.has(taken));
    cast.ui.harness.key_press(Key::Enter);
    cast.ui.settle();
    assert_eq!(cast.names(), ["Ana", "Anabel"]);

    cast.ui.click("Rename Character “Anabel”");
    cast.ui.harness.event(egui::Event::Text("Ana".to_owned()));
    cast.ui.settle();
    assert!(cast.ui.has(taken));
    cast.ui.harness.key_press(Key::Enter);
    cast.ui.settle();
    assert_eq!(cast.names(), ["Ana", "Anabel"]);
    cast.ui.harness.event(egui::Event::Text("tole".to_owned()));
    cast.ui.settle();
    cast.ui.harness.key_press(Key::Enter);
    cast.ui.settle();
    assert_eq!(cast.names(), ["Ana", "Anatole"]);

    cast.ui.click("Delete Character “Anatole”");
    assert_eq!(cast.names(), ["Ana"]);
    for before in [&["Ana", "Anatole"][..], &["Ana", "Anabel"], &["Ana"]] {
        cast.ui.command(Key::Z);
        assert_eq!(cast.names(), before);
    }
}

/// Everything but typing goes through the focus and Enter or Space.
#[test]
fn a_character_is_built_from_the_keyboard() {
    let mut cast = open();
    let press = |cast: &mut Cast, label: &str| {
        cast.ui.harness.get_by_label(label).focus();
        cast.ui.settle();
        cast.ui.harness.key_press(Key::Enter);
        cast.ui.settle();
    };

    for file in [0, 2] {
        press(&mut cast, "Add an image to “Ana”");
        let of_menu = |node: &egui_kittest::Node<'_>| node.accesskit_node().role() == Role::Button;
        let item = cast.ui.harness.get_all_by_label(FILES[file]).find(of_menu);
        item.expect("the menu lists it").focus();
        cast.ui.settle();
        cast.ui.harness.key_press(Key::Enter);
        cast.ui.settle();
        // The menu closes with the pick, or by Escape.
        cast.ui.harness.key_press(Key::Escape);
        cast.ui.settle();
    }
    assert_eq!(cast.order(), [0, 2]);

    press(&mut cast, "Image 2 of “Ana”, portrait.png");
    press(&mut cast, "Move up");
    assert_eq!(cast.order(), [2, 0]);
    press(&mut cast, "Remove image 1 of “Ana”");
    assert_eq!(cast.order(), [0]);
}
