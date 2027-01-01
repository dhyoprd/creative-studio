//! Ticket #272: Voices in the Characters panel, and who says a line in the
//! Inspector. Every gesture goes through the headless UI, and what it did is read
//! back from the engine through the API.

mod common;

use common::TestRoot;
use common::sounds::{RATE, write};
use common::ui::UiHarness;
use egui::{Key, Role, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use studio_core::api::Command;
use studio_core::{
    AssetId, Character, ParamValue, ProjectId, ProviderId, ProviderVoice, Rational, SoundLayout,
    TimeRange, Voice, VoiceReference,
};

/// Recordings of six and of three seconds.
const SOUNDS: [(&str, usize); 2] = [("mara.wav", 6), ("more.wav", 3)];

/// The desktop on a project with [`SOUNDS`], an image, a Character "Ana" and a
/// Shot with a line that nobody says yet, before Endpoints in the cloud. The
/// Assets are on the left and the Characters on the right.
struct Cast {
    ui: UiHarness<'static>,
    project: ProjectId,
    sounds: Vec<AssetId>,
}

const SHOT: &str = "Lighthouse";
const SPEECH: &str = "Text to speech #2";

fn open() -> Cast {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.sounds = true;
        config.providers.test_provider.cloud = true;
        // The Model on this machine would do for free.
        config.models.jobs_download = false;
    });
    let mut ui = UiHarness::restored_in(root, None);
    let (project, bundle, _) = ui.root.create("Pilot", "");
    let sounds = SOUNDS.map(|(name, seconds)| {
        let file = ui.root.dir().join(name);
        let samples = vec![0.25; seconds * RATE as usize];
        write(&file, SoundLayout::Mono, &samples);
        ui.root.import(project, file)
    });
    let image = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/lighthouse.png");
    ui.root.import(project, image.into());
    let name = "Ana".to_owned();
    ui.root
        .send(Command::CreateCharacter { project, name })
        .unwrap();
    let shot = ui.root.create_shot(project, None, SHOT).unwrap();
    let text = ParamValue::Text("Who lit the lamp?".to_owned());
    let prompt = ui.root.add_node(project, shot, "prompt", [("text", text)]);
    let speech = ui.root.add_node(project, shot, "text_to_speech", []);
    (ui.root).connect(project, shot, (prompt, "text"), (speech, "text"));
    ui.root.set_output(project, shot, speech);
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    let project = ui.engine_project().0;
    ui.harness.set_size(vec2(1400.0, 1500.0));
    ui.click("Shot");
    ui.click(SHOT);
    ui.click("Assets");
    ui.click("Characters");
    Cast {
        ui,
        project,
        sounds: sounds.to_vec(),
    }
}

impl Cast {
    fn voices(&self) -> Vec<Voice> {
        self.ui.engine_project().1.project.voices
    }

    fn ana(&self) -> Character {
        self.ui.engine_project().1.project.characters.remove(0)
    }

    /// Which of [`SOUNDS`] the first Voice goes by, and which part of each.
    fn recordings(&self) -> Vec<(usize, Option<TimeRange>)> {
        let place = |asset| self.sounds.iter().position(|sound| *sound == asset);
        let references = self.voices().remove(0).references;
        let of = |r: VoiceReference| (place(r.asset).unwrap(), r.range);
        references.into_iter().map(of).collect()
    }

    fn type_into(&mut self, label: &str, text: &str) {
        self.ui.click(label);
        self.ui.harness.event(egui::Event::Text(text.to_owned()));
        self.ui.settle();
        self.ui.harness.key_press(Key::Enter);
        self.ui.settle();
    }

    /// Types into a box, which then still has the keyboard.
    fn type_only(&mut self, label: &str, text: &str) {
        self.ui.click(label);
        self.ui.command(Key::A);
        self.ui.harness.event(egui::Event::Text(text.to_owned()));
        self.ui.settle();
    }

    fn undo(&mut self) {
        self.ui.command(Key::Z);
    }

    /// Drags an Asset from its panel onto the first Voice.
    fn drag_in(&mut self, asset: &str, voice: &str) {
        let rename = self.ui.rect(&format!("Rename Voice “{voice}”"));
        let to = rename.left_center() - vec2(40.0, 0.0);
        self.ui.drag_to(asset, to);
    }

    fn wait_for(&mut self, text: &str) {
        self.ui.wait_until(text, |ui| ui.mentions(text));
    }

    /// Selects the Node that says the line.
    fn select_speech(&mut self) {
        let found = self.ui.painted_at(SPEECH);
        self.ui.click_at(found[0].center());
    }
}

fn part(start: i64, end: i64) -> Option<TimeRange> {
    let halves = |count| Rational::new(count, 2).unwrap();
    Some(TimeRange {
        start: halves(start),
        end: halves(end),
    })
}

/// The ticket's own walk: a Voice, a Character that has it, and a line.
#[test]
fn a_voice_is_made_and_given_to_a_character_who_says_a_line() {
    let mut cast = open();
    assert!(cast.ui.mentions("A Voice is how somebody sounds"));
    assert!(cast.ui.mentions("The project has none yet. Add one below."));

    cast.type_into("Voice name", "Low");
    cast.drag_in("mara.wav", "Low");
    assert_eq!(cast.recordings(), [(0, None)]);
    cast.ui.click("Voice of “Ana”");
    cast.ui.click("Have “Ana” speak as Low");
    assert_eq!(cast.ana().voice, Some(cast.voices()[0].id));
    assert!(cast.ui.has("The Voice of Ana"));
    assert!(!cast.ui.has("Go to Shot “Lighthouse”, which uses “Low”"));

    cast.ui.click("Inspector");
    cast.select_speech();
    cast.ui.click("Param voice");
    cast.ui.click("Speak as Ana");
    cast.ui
        .wait_until("who is sent", |ui| ui.mentions("Sent: mara.wav"));
    cast.ui.click("Run");
    cast.ui.harness.run_steps(4);
    for what in [
        "Send my media to test/text-to-speech",
        "I may use the voice of Low",
    ] {
        cast.ui.harness.get_by_label(what).scroll_to_me();
        cast.ui.settle();
        cast.ui.click(what);
    }
    cast.ui.click("Run for $0.01");
    cast.ui.wait_until("the speech", |ui| {
        let project = ui.engine_project().1.project;
        project.storyboard.unplaced[0].takes.len() == 1
    });
    // It is used there, if only through Ana.
    cast.ui.click("Characters");
    assert!(cast.ui.has("Go to Shot “Lighthouse”, which uses “Low”"));
}

#[test]
fn each_change_to_a_voice_is_one_step_back() {
    let mut cast = open();
    cast.type_into("Voice name", "Low");
    cast.ui.click("Rename Voice “Low”");
    cast.ui.harness.event(egui::Event::Text("Mara".to_owned()));
    cast.ui.settle();
    cast.ui.harness.key_press(Key::Enter);
    cast.ui.settle();
    cast.ui.click("What “Mara” is like");
    let said = egui::Event::Text("Low and slow".to_owned());
    cast.ui.harness.event(said);
    cast.ui.settle();
    // Several lines fit in it, so it lets go when the user goes on.
    cast.ui.click("Voice name");
    let voice = cast.voices().remove(0);
    assert_eq!(
        (&*voice.name, voice.description.as_deref()),
        ("Mara", Some("Low and slow"))
    );

    cast.drag_in("mara.wav", "Mara");
    cast.drag_in("more.wav", "Mara");
    cast.ui.click("Recording 1 of “Mara”, mara.wav");
    cast.type_into("From, in seconds", "1.5");
    assert_eq!(cast.recordings(), [(0, part(3, 12)), (1, None)]);
    cast.type_into("To, in seconds", "4");
    assert_eq!(cast.recordings()[0].1, part(3, 8));
    assert!(cast.ui.has("From 1.5 s to 4 s"));
    cast.ui.click("Move down");
    assert_eq!(cast.recordings(), [(1, None), (0, part(3, 8))]);
    // It is still the one that is selected.
    cast.ui.click("Use all of it");
    assert_eq!(cast.recordings(), [(1, None), (0, None)]);
    cast.ui.click("Remove recording 1 of “Mara”");
    assert_eq!(cast.recordings(), [(0, None)]);

    let steps = [
        vec![(1, None), (0, None)],
        vec![(1, None), (0, part(3, 8))],
        vec![(0, part(3, 8)), (1, None)],
        vec![(0, part(3, 12)), (1, None)],
        vec![(0, None), (1, None)],
        vec![(0, None)],
        vec![],
    ];
    for before in steps {
        cast.undo();
        assert_eq!(cast.recordings(), before);
    }
    cast.undo();
    assert_eq!(cast.voices()[0].description, None);
    cast.undo();
    assert_eq!(cast.voices()[0].name, "Low");
    cast.undo();
    assert_eq!(cast.voices(), []);
}

#[test]
fn what_a_voice_cannot_be_is_said() {
    let mut cast = open();
    cast.type_into("Voice name", "Low");
    cast.type_into("Voice name", "Low");
    assert!(cast.ui.has("Voice 1 is already named \"Low\"."));
    assert_eq!(cast.voices().len(), 1);

    cast.drag_in("lighthouse.png", "Low");
    let why = "lighthouse.png is an image. Only a recording can say what Low sounds like.";
    assert!(cast.ui.mentions(why));

    cast.drag_in("more.wav", "Low");
    cast.ui.click("Recording 1 of “Low”, more.wav");
    cast.type_into("To, in seconds", "3.5");
    let why = "To: “3.5” is not a time between 0 s and 3 s.";
    assert!(cast.ui.mentions(why));
    assert_eq!(cast.recordings(), [(1, None)]);
}

/// A box lets go by the click on something else, and both count.
#[test]
fn what_was_typed_is_kept_by_the_click_that_follows() {
    let mut cast = open();
    cast.type_into("Voice name", "Low");
    cast.drag_in("mara.wav", "Low");
    cast.drag_in("more.wav", "Low");
    cast.type_only("What “Low” is like", "Slow");
    cast.ui.click("Remove recording 2 of “Low”");
    assert_eq!(cast.voices()[0].description.as_deref(), Some("Slow"));
    assert_eq!(cast.recordings(), [(0, None)]);

    cast.drag_in("more.wav", "Low");
    cast.ui.click("Recording 1 of “Low”, mara.wav");
    cast.type_only("From, in seconds", "1.5");
    cast.ui.click("Move down");
    assert_eq!(cast.recordings(), [(1, None), (0, part(3, 12))]);
    cast.undo();
    assert_eq!(cast.recordings(), [(0, part(3, 12)), (1, None)]);
    // It is still the one that is selected.
    cast.type_into("To, in seconds", "4");
    assert_eq!(cast.recordings(), [(0, part(3, 8)), (1, None)]);

    cast.type_only("What “Low” is like", "Slower");
    cast.ui.click("Delete Voice “Low”");
    assert_eq!(cast.voices(), []);
    cast.undo();
    assert_eq!(cast.voices()[0].description.as_deref(), Some("Slower"));
}

/// Blank words describe nothing, so they are no step to go back.
#[test]
fn blank_words_change_nothing() {
    let mut cast = open();
    cast.type_into("Voice name", "Low");
    cast.type_only("What “Low” is like", "  ");
    cast.ui.harness.key_press(Key::Escape);
    cast.ui.settle();

    cast.undo();

    assert_eq!(cast.voices(), []);
}

/// Whoever speaks in a Voice is named before it is gone, and Undo gives it back to
/// them.
#[test]
fn a_voice_that_is_used_is_deleted_only_when_the_user_says_so_again() {
    let mut cast = open();
    cast.type_into("Voice name", "Low");
    cast.ui.click("Voice of “Ana”");
    cast.ui.click("Have “Ana” speak as Low");
    cast.ui.click("Inspector");
    cast.select_speech();
    cast.ui.click("Param voice");
    cast.ui.click("Speak as Ana");
    cast.ui.click("Characters");
    let voice = cast.ana().voice;

    cast.ui.click("Delete Voice “Low”");
    let lost = "Delete Low? Ana will have no Voice. Shot “Lighthouse” won't run until somebody \
                else speaks there.";
    assert!(cast.ui.mentions(lost));
    cast.ui.click("Keep “Low”");
    assert!(!cast.ui.mentions(lost));
    assert_eq!(cast.voices().len(), 1);

    cast.ui.click("Delete Voice “Low”");
    cast.ui.click("Delete “Low” all the same");
    assert_eq!((cast.voices(), cast.ana().voice), (vec![], None));
    cast.undo();
    assert_eq!(cast.ana().voice, voice);

    // Of one that nobody speaks in, nothing is asked.
    cast.type_into("Voice name", "Narrator");
    cast.ui.click("Delete Voice “Narrator”");
    assert_eq!(cast.voices().len(), 1);
}

/// A Node that can't speak says what would help, and leads there.
#[test]
fn the_inspector_says_what_somebody_lacks_to_speak() {
    let mut cast = open();
    // More than fit, so that it has to scroll.
    for extra in 1..=12 {
        let (project, name) = (cast.project, format!("Extra {extra}"));
        let created = Command::CreateCharacter { project, name };
        cast.ui.root.send(created).unwrap();
    }
    cast.ui.click("Inspector");
    cast.select_speech();
    cast.wait_for("the project has no Voices");
    cast.ui.click("Create a Voice…");
    cast.type_into("Voice name", "Low");

    let (project, character) = (cast.project, cast.ana().id);
    let voice = cast.voices()[0].id;
    let give = |voice| Command::SetCharacterVoice {
        project,
        character,
        voice,
    };
    cast.ui.root.send(give(Some(voice))).unwrap();
    cast.ui.click("Inspector");
    cast.select_speech();
    cast.ui.click("Param voice");
    cast.ui.click("Speak as Ana");
    cast.wait_for("Nothing says yet what the Voice Low sounds like.");
    cast.ui.click("Add a recording…");
    cast.ui.click("Add a recording to “Low”");
    cast.ui.harness.key_press(Key::Escape);
    cast.ui.settle();

    cast.ui.root.send(give(None)).unwrap();
    cast.ui.click("Inspector");
    cast.wait_for("Ana has no Voice to speak in.");
    cast.ui.click("Give them one…");
    cast.ui.click("Voice of “Ana”");
    assert!(cast.ui.has("Have “Ana” speak as Low"));
}

/// Where no Endpoint can speak in a Voice, that is said beside it, with what would
/// help.
#[test]
fn the_inspector_says_why_no_endpoint_can_speak_in_a_voice() {
    let mut cast = open();
    cast.type_into("Voice name", "Low");
    let (project, voice) = (cast.project, cast.voices()[0].id);
    let bind = Command::AddVoiceBinding {
        project,
        voice,
        of: ProviderVoice {
            provider: ProviderId("elsewhere".to_owned()),
            set: None,
            voice_id: "low-1".to_owned(),
        },
    };
    cast.ui.root.send(bind).unwrap();
    cast.ui.click("Inspector");
    cast.select_speech();
    cast.ui.click("Param voice");
    cast.ui.click("Speak as Low (Voice)");

    cast.wait_for("Here is why Endpoints can't speak as Low:");
    cast.wait_for("It speaks only from a recording, and the Voice has none. Add one.");
    cast.ui.click("See to the Voice…");
    assert!(cast.ui.has("Add a recording to “Low”"));
}

/// Which part of a recording is sent is said where it is spoken.
#[test]
fn the_inspector_says_which_part_of_a_recording_is_sent() {
    let mut cast = open();
    cast.type_into("Voice name", "Low");
    let (project, voice) = (cast.project, cast.voices()[0].id);
    let reference = VoiceReference {
        asset: cast.sounds[0],
        range: part(0, 3),
    };
    let set = Command::SetVoiceReferences {
        project,
        voice,
        references: vec![reference],
    };
    cast.ui.root.send(set).unwrap();
    cast.ui.click("Inspector");
    cast.select_speech();
    cast.ui.click("Param voice");
    cast.ui.click("Speak as Low (Voice)");

    cast.wait_for("Sent: mara.wav (from 0 s to 1.5 s)");
}

/// Everything but typing goes through the focus and Enter.
#[test]
fn a_voice_is_made_from_the_keyboard() {
    let mut cast = open();
    let press = |cast: &mut Cast, label: &str| {
        let is_button = |node: &egui_kittest::Node<'_>| {
            let role = node.accesskit_node().role();
            matches!(role, Role::Button | Role::ComboBox)
        };
        let button = (cast.ui.harness).get_all_by_label(label).rfind(is_button);
        button.expect(label).focus();
        cast.ui.settle();
        cast.ui.harness.key_press(Key::Enter);
        cast.ui.settle();
    };
    cast.type_into("Voice name", "Low");

    for name in ["mara.wav", "more.wav"] {
        press(&mut cast, "Add a recording to “Low”");
        press(&mut cast, name);
        cast.ui.harness.key_press(Key::Escape);
        cast.ui.settle();
    }
    assert_eq!(cast.recordings(), [(0, None), (1, None)]);
    press(&mut cast, "Recording 2 of “Low”, more.wav");
    press(&mut cast, "Move up");
    assert_eq!(cast.recordings(), [(1, None), (0, None)]);
    // The keyboard stays with the recording.
    press(&mut cast, "Move down");
    press(&mut cast, "Add a recording to “Low”");
    press(&mut cast, "mara.wav");
    cast.ui.harness.key_press(Key::Escape);
    cast.ui.settle();
    press(&mut cast, "Recording 3 of “Low”, mara.wav");
    press(&mut cast, "Move up");
    cast.ui.harness.key_press(Key::Enter);
    cast.ui.settle();
    assert_eq!(cast.recordings(), [(0, None), (0, None), (1, None)]);
    press(&mut cast, "Voice of “Ana”");
    press(&mut cast, "Have “Ana” speak as Low");
    assert!(cast.ana().voice.is_some());
}
