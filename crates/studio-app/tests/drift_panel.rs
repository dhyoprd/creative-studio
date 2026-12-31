//! Ticket #205: whether a Take kept its Characters, beside the Take, and the way
//! to the moment they looked least like themselves. The faces are made up.

mod common;

use std::path::Path;

use common::TestRoot;
use common::faces::{clip, portrait, still};
use common::ui::UiHarness;
use egui::{Key, vec2};
use egui_kittest::kittest::Queryable;
use studio_core::api::{Command, Reply};
use studio_core::{
    AssetId, CharacterId, CharacterReference, FrameStreamId, JobRecord, NodeId, ParamValue,
    ProjectId, Rational, ShotId, TakeId,
};

/// Mara's face, and Leo's, which is nothing like hers.
const MARA: u8 = 10;
const LEO: u8 = 240;
/// Somebody a little like her, and not at all like Leo.
const OTHER: u8 = 70;

/// The desktop with a Shot "Lighthouse" that was run once, to a Take that shows
/// Mara for half a second, then somebody else, then Mara again.
struct Film {
    ui: UiHarness<'static>,
    project: ProjectId,
    shot: ShotId,
    still: NodeId,
    /// Mara, Leo, and Moss, who has no face.
    cast: [CharacterId; 3],
}

/// The names of the images and the video.
const IMAGES: [&str; 3] = ["mara", "leo", "moss"];

fn open(has_models: bool) -> Film {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.steered = true;
        config.providers.test_provider.faces = has_models;
    });
    let mut ui = UiHarness::restored_in(root, None);
    ui.harness.set_size(vec2(1280.0, 1400.0));
    let (project, bundle, _) = ui.root.create("Pilot", "");
    let dir = ui.root.bundles().to_owned();
    let import = |file| ui.root.import(project, file);
    let looks = [vec![portrait(MARA)], vec![portrait(LEO)], vec![]];
    let images: [AssetId; 3] =
        std::array::from_fn(|index| import(still(&dir, IMAGES[index], &looks[index])));
    let scenes = [MARA, OTHER, MARA].map(|person| vec![portrait(person)]);
    let video = import(clip(&dir, "scene", &scenes));
    let cast = std::array::from_fn(|index| {
        let name = ["Mara", "Leo", "Moss"][index].to_owned();
        let created = ui.root.send(Command::CreateCharacter { project, name });
        let Ok(Reply::CharacterCreated { character, .. }) = created else {
            panic!("expected CharacterCreated, got {created:?}");
        };
        show(&ui.root, project, character, &images[index..=index]);
        character
    });
    let shot = ui.root.create_shot(project, None, "Lighthouse").unwrap();
    // The first Output Node is what a Take shows. The still is what has it
    // made with Mara.
    let asset = ParamValue::Asset(video);
    let source = (ui.root).add_node(project, shot, "asset_source", [("asset", asset)]);
    let text = ParamValue::Text("Mara".to_owned());
    let prompt = ui.root.add_node(project, shot, "prompt", [("text", text)]);
    let mara = ParamValue::Characters(vec![cast[0]]);
    let still = (ui.root).add_node(project, shot, "text_to_image", [("characters", mara)]);
    (ui.root).connect(project, shot, (prompt, "text"), (still, "prompt"));
    for output in [source, still] {
        ui.root.set_output(project, shot, output);
    }
    ui.root.run(project, shot, None).unwrap();
    let mut film = Film {
        ui,
        project,
        shot,
        still,
        cast,
    };
    film.wait_for_takes(1);
    let close = Command::CloseProject { project };
    film.ui.root.apply_session(close);
    film.reopen(&bundle);
    film
}

fn show(root: &TestRoot, project: ProjectId, character: CharacterId, images: &[AssetId]) {
    let references = images
        .iter()
        .map(|&asset| CharacterReference { asset, crop: None });
    let set = Command::SetCharacterReferences {
        project,
        character,
        references: references.collect(),
    };
    root.send(set).unwrap();
}

impl Film {
    fn reopen(&mut self, bundle: &Path) {
        self.ui.dialogs.answer(bundle);
        self.ui.menu("File", "Open Project…");
        self.project = self.ui.engine_project().0;
        self.ui.click("Shot");
        self.ui.click("Lighthouse");
    }

    fn takes(&self) -> (Vec<TakeId>, Option<TakeId>) {
        let snapshot = self.ui.root.snapshot(self.project);
        let shot = snapshot.project.storyboard.shot(self.shot).unwrap();
        (
            shot.takes.iter().map(|t| t.id).collect(),
            shot.selected_take,
        )
    }

    fn wait_for_takes(&mut self, count: usize) {
        let (project, shot) = (self.project, self.shot);
        self.ui.wait_until("the Take", |ui| {
            let snapshot = ui.root.snapshot(project);
            let shot = snapshot.project.storyboard.shot(shot).unwrap();
            shot.takes.len() == count
        });
    }

    /// Runs the Shot to another Take.
    fn run(&mut self) {
        let reroll = Command::Reroll {
            project: self.project,
            owner: self.shot.into(),
            node: self.still,
        };
        self.ui.root.apply(reroll).unwrap();
        self.ui.root.run(self.project, self.shot, None).unwrap();
        let count = self.takes().0.len() + 1;
        self.wait_for_takes(count);
    }

    fn wait_for(&mut self, text: &str) {
        self.ui.wait_until(text, |ui| says(ui, text));
    }

    /// Waits until the viewport shows the second half-second, in another
    /// playback than `before`, and says whose face is there.
    fn wait_for_the_lowest(&mut self, before: Option<FrameStreamId>) -> u8 {
        let half = Rational::new(1, 2).unwrap();
        let mut person = 0;
        self.ui.wait_until("the lowest Frame", |ui| {
            let stream = ui.harness.state().playback_stream();
            let frame = stream.and_then(|stream| ui.root.previews.read_back(stream));
            let Some(frame) = frame.filter(|frame| stream != before && frame.pts == half) else {
                return false;
            };
            let (width, height) = (frame.width as usize, frame.height as usize);
            let of_a_pixel = frame.data.len() / (width * height);
            // The nose, a little below the middle.
            person = frame.data[((height / 2 + height / 40) * width + width / 2) * of_a_pixel];
            true
        });
        person
    }

    fn playing(&self) -> Option<FrameStreamId> {
        self.ui.harness.state().playback_stream()
    }

    fn analyses(&self) -> Vec<JobRecord> {
        let project = self.project;
        match self.ui.root.send(Command::ListJobs { project }) {
            Ok(Reply::Jobs { mut jobs, .. }) => {
                jobs.retain(|job| job.analysis.is_some());
                jobs
            }
            other => panic!("expected Jobs, got {other:?}"),
        }
    }
}

/// Whether `text` is somewhere, be it more than once.
fn says(ui: &UiHarness, text: &str) -> bool {
    ui.harness.query_all_by_label_contains(text).count() > 0
}

const LOWEST: &str = "Go to where they look least like themselves, at 0.50 s";

#[test]
fn a_verdict_appears_after_a_run_and_opens_the_lowest_frame() {
    let mut film = open(true);
    assert!(
        !says(&film.ui, "Mara: "),
        "an old Take isn't scored unasked"
    );
    assert_eq!(film.analyses(), []);

    film.run();

    let verdict = format!("Mara: holds in Take 2. {LOWEST}");
    film.wait_for(&verdict);
    assert!(!says(&film.ui, "in Take 1"));
    let takes = film.takes();

    film.ui.click(&verdict);

    let person = film.wait_for_the_lowest(None);
    assert!(person.abs_diff(OTHER) < 15, "{person} is there");
    assert_eq!(film.takes(), takes, "it decides nothing");
}

/// An older Take is looked at without being selected, and selecting the Shot
/// again goes back.
#[test]
fn an_older_take_is_scored_by_hand_against_anybody() {
    let mut film = open(true);
    film.run();
    film.wait_for("Mara: holds in Take 2");

    film.ui.click("Score Take 1");
    let verdict = format!("Mara: holds in Take 1. {LOWEST}");
    film.wait_for(&verdict);

    film.ui.click("Score Take 1 against Characters");
    film.ui.click("Leo");
    film.wait_for("Leo: not seen");
    film.ui.click("Moss");
    film.wait_for("Moss: can't be scored, as none of their images shows one face.");
    film.ui.harness.key_press(Key::Escape);
    film.ui.settle();
    film.wait_for(&verdict);

    let (takes, selected) = film.takes();
    assert_eq!(selected, Some(takes[1]));
    let before = film.playing();
    film.ui.click(&verdict);
    film.wait_for_the_lowest(before);
    let visited = film.playing();
    assert_eq!(film.takes().1, selected, "looking selects nothing");
    film.ui.click("Lighthouse");
    film.ui.wait_until("the selected Take again", |ui| {
        let now = ui.harness.state().playback_stream();
        now.is_some() && now != visited
    });
}

#[test]
fn a_verdict_on_a_character_as_they_were_is_not_shown() {
    let mut film = open(true);
    film.ui.click("Score Take 1");
    film.wait_for("Mara: holds");
    let leo = film.ui.root.snapshot(film.project).project.characters[1].references[0].asset;

    show(&film.ui.root, film.project, film.cast[0], &[leo]);

    film.wait_for("Its Characters were edited since it was scored.");
    assert!(!says(&film.ui, "Mara: holds"));
    film.ui.click("Score again: Take 1");
    film.wait_for("Mara: drifted");
}

#[test]
fn an_image_or_a_video_is_scored_by_hand() {
    let mut film = open(true);
    film.ui.click("Assets");

    film.ui.click("Score leo.png against Characters");
    film.ui.click("Leo");

    film.wait_for("Leo: holds in leo.png");
    film.ui.harness.key_press(Key::Escape);
    film.ui.settle();
    film.ui.click("Score scene.mkv against Characters");
    film.ui.click("Mara");
    let verdict = format!("Mara: holds in scene.mkv. {LOWEST}");
    film.wait_for(&verdict);
    film.ui.harness.key_press(Key::Escape);
    film.ui.settle();
    film.ui.click(&verdict);
    film.wait_for_the_lowest(None);
}

/// Nothing is downloaded that nobody agreed to.
#[test]
fn without_the_face_models_a_take_leads_to_their_download() {
    let mut film = open(false);
    film.run();

    let get = "Get the face Models to score Take 2";
    film.wait_for(get);
    assert!(
        film.ui
            .mentions("the face Models are needed, a download of ")
    );
    film.ui.click(get);
    let page = |ui: &mut UiHarness| ui.mentions("On this disk: 0 B");
    film.ui.wait_until("the Models page", page);
}
