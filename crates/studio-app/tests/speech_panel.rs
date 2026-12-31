//! Ticket #266: who speaks, picked in the Inspector of a Text to speech Node,
//! and the question whether the user may use their voice. What they did is read
//! back from the engine through the API.

mod common;

use common::TestRoot;
use common::sounds::write;
use common::ui::UiHarness;
use egui_kittest::kittest::Queryable;
use studio_core::api::{Command, Reply};
use studio_core::{
    CharacterId, NodeId, ParamValue, ProjectId, ProviderId, ProviderVoice, ShotId, SoundLayout,
    VoiceChoice, VoiceId, VoiceReference,
};
use studio_ml::test_provider::PROVIDER;

const SPEECH: &str = "Text to speech #2";
const VOICE: &str = "Param voice";

struct Film {
    ui: UiHarness<'static>,
    project: ProjectId,
    shot: ShotId,
    speech: NodeId,
    ana: CharacterId,
    /// Ana's, which goes by "ana.wav", and one that is bound to a voice of the
    /// test Provider's.
    voices: [VoiceId; 2],
}

/// A Shot with a line that nobody says yet, before Endpoints in the cloud. Of
/// the Characters, Ana has a Voice and Bo has none.
fn open() -> Film {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.sounds = true;
        config.providers.test_provider.cloud = true;
    });
    let mut ui = UiHarness::restored_in(root, None);
    let (project, bundle, _) = ui.root.create("Pilot", "");
    let file = ui.root.dir().join("ana.wav");
    write(&file, SoundLayout::Mono, &[0.25; 24_000]);
    let asset = ui.root.import(project, file);
    let voices = ["Ana's own", "Narrator"].map(|name| {
        let name = name.to_owned();
        match ui.root.send(Command::CreateVoice { project, name }) {
            Ok(Reply::VoiceCreated { voice, .. }) => voice,
            other => panic!("expected VoiceCreated, got {other:?}"),
        }
    });
    let [ana, _] = ["Ana", "Bo"].map(|name| {
        let name = name.to_owned();
        match ui.root.send(Command::CreateCharacter { project, name }) {
            Ok(Reply::CharacterCreated { character, .. }) => character,
            other => panic!("expected CharacterCreated, got {other:?}"),
        }
    });
    for command in [
        Command::SetVoiceReferences {
            project,
            voice: voices[0],
            references: vec![VoiceReference { asset, range: None }],
        },
        Command::AddVoiceBinding {
            project,
            voice: voices[1],
            of: ProviderVoice {
                provider: ProviderId(PROVIDER.to_owned()),
                set: None,
                voice_id: "narrator-1".to_owned(),
            },
        },
        Command::SetCharacterVoice {
            project,
            character: ana,
            voice: Some(voices[0]),
        },
    ] {
        ui.root.apply(command).unwrap();
    }
    let shot = ui.root.create_shot(project, None, "Lighthouse").unwrap();
    let text = ParamValue::Text("Who lit the lamp?".to_owned());
    let prompt = ui.root.add_node(project, shot, "prompt", [("text", text)]);
    let speech = ui.root.add_node(project, shot, "text_to_speech", []);
    (ui.root).connect(project, shot, (prompt, "text"), (speech, "text"));
    ui.root.set_output(project, shot, speech);
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    let project = ui.engine_project().0;
    ui.click("Shot");
    ui.click("Lighthouse");
    // A Node is drawn once the canvas has measured it.
    ui.harness.run_ok();
    let found = ui.painted_at(SPEECH);
    ui.click_at(found[0].center());
    Film {
        ui,
        project,
        shot,
        speech,
        ana,
        voices,
    }
}

impl Film {
    fn choice(&self) -> Option<VoiceChoice> {
        let snapshot = self.ui.root.snapshot(self.project);
        let shot = snapshot.project.storyboard.shot(self.shot).unwrap();
        match shot.graph.node(self.speech).unwrap().params.get("voice") {
            Some(ParamValue::Voice(choice)) => *choice,
            None => None,
            other => panic!("expected a Voice, got {other:?}"),
        }
    }

    fn pick(&mut self, name: &str) {
        self.ui.click(VOICE);
        self.ui.click(&format!("Speak as {name}"));
        self.ui.settle();
    }

    fn wait_for(&mut self, text: &str) {
        self.ui.wait_until(text, |ui| ui.mentions(text));
    }
}

#[test]
fn who_speaks_is_picked_from_the_voices_and_the_characters_that_have_one() {
    let mut film = open();
    assert_eq!(film.choice(), None);

    film.ui.click(VOICE);
    assert!(film.ui.has("Speak as Ana") && film.ui.has("Speak as Ana's own (Voice)"));
    assert!(!film.ui.has("Speak as Bo"), "Bo has no Voice");
    film.ui.click("Speak as Ana");
    assert_eq!(film.choice(), Some(VoiceChoice::Character(film.ana)));
    film.wait_for("Sent: ana.wav");

    film.pick("Narrator (Voice)");
    assert_eq!(film.choice(), Some(VoiceChoice::Voice(film.voices[1])));
    film.wait_for("In the voice narrator-1 of test");

    let (project, voice) = (film.project, film.voices[1]);
    let deleted = Command::DeleteVoice { project, voice };
    film.ui.root.apply(deleted).unwrap();
    film.wait_for("Whoever spoke here was deleted.");
}

#[test]
fn whose_voice_it_is_is_asked_once_before_a_recording_leaves() {
    let mut film = open();
    film.pick("Ana");
    film.wait_for("Sent: ana.wav");

    film.ui.click("Run");
    let consent = "I may use the voice of Ana's own";
    assert!(film.ui.has(consent));
    assert!(
        film.ui
            .mentions("You need that person's leave, unless it is you.")
    );
    film.ui.harness.run_steps(4);
    for what in ["Send my media to test/text-to-speech", consent] {
        film.ui.harness.get_by_label(what).scroll_to_me();
        film.ui.settle();
        film.ui.click(what);
    }
    film.ui.click("Run for $0.01");
    film.ui.wait_until("the speech", |ui| {
        let project = ui.engine_project().1.project;
        project.storyboard.unplaced[0].takes.len() == 1
    });

    film.ui.click("Re-roll");
    film.ui.click("Run");
    assert!(!film.ui.has(consent));
    film.ui.wait_until("more speech", |ui| {
        let project = ui.engine_project().1.project;
        project.storyboard.unplaced[0].takes.len() == 2
    });
}
