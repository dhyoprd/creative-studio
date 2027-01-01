//! Ticket #273: what a Voice speaks with at the Providers, in the Characters
//! panel: ready-made voices and clones. Every gesture goes through the headless
//! UI, and what it did is read back from the engine through the API. The test
//! Provider has a few voices of its own, and clones others into the account
//! that its Provider Key is for.

mod common;

use std::time::Duration;

use common::TestRoot;
use common::secrecy::set;
use common::spoken::recording;
use common::ui::UiHarness;
use egui::vec2;
use egui_kittest::kittest::Queryable;
use studio_app::AppConfig;
use studio_core::api::{Command, Reply};
use studio_core::{
    FailureKind, JobRecord, JobState, ListeningVolume, ProjectId, ProviderId, Voice, VoiceClone,
    VoiceMade, VoiceReference,
};
use studio_media::ManualDevice;
use studio_ml::test_provider::{PROVIDER, UNVERIFIED_KEY, fail_marker};

const ADA: &str = "ada-not-a-real-key";
const BO: &str = "bo-not-a-real-key";

const CLONE: &str = "Clone “Mara” at test…";
const MEDIA: &str = "Send my media to test/voice-clone";
const LEAVE: &str = "I may use the voice of Mara";
const LIST: &str = "Choose a ready-made voice for “Mara”…";

/// The desktop on a project whose one Voice, "Mara", goes by a recording,
/// with the Characters panel open.
struct Desk {
    ui: UiHarness<'static>,
    device: ManualDevice,
}

/// One whose test Provider is also as `configure` has it.
fn open_with(configure: impl FnOnce(&mut AppConfig)) -> Desk {
    let device = ManualDevice::new();
    let root = TestRoot::heard_on_with(&device, |config| {
        let test = &mut config.providers.test_provider;
        (test.sounds, test.cloud, test.accounts) = (true, true, true);
        configure(config);
    });
    let mut ui = UiHarness::restored_in(root, None);
    ui.root.send(set(PROVIDER, ADA)).unwrap();
    let (project, bundle, _) = ui.root.create("Pilot", "");
    let asset = ui.root.import(project, recording(ui.root.dir()));
    let name = "Mara".to_owned();
    ui.root
        .send(Command::CreateVoice { project, name })
        .unwrap();
    let voice = ui.root.snapshot(project).project.voices[0].id;
    let references = vec![VoiceReference { asset, range: None }];
    let refer = Command::SetVoiceReferences {
        project,
        voice,
        references,
    };
    ui.root.send(refer).unwrap();
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    ui.harness.set_size(vec2(1400.0, 1500.0));
    ui.click("Shot");
    ui.click("Characters");
    Desk { ui, device }
}

fn open() -> Desk {
    open_with(|_| {})
}

impl Desk {
    fn project(&self) -> ProjectId {
        self.ui.engine_project().0
    }

    fn voice(&self) -> Voice {
        self.ui.engine_project().1.project.voices.remove(0)
    }

    fn clones(&self) -> Vec<VoiceClone> {
        self.ui.engine_project().1.project.clones
    }

    fn jobs(&self) -> Vec<JobRecord> {
        let project = self.project();
        match self.ui.root.send(Command::ListJobs { project }) {
            Ok(Reply::Jobs { jobs, .. }) => jobs,
            other => panic!("expected Jobs, got {other:?}"),
        }
    }

    fn wait_for(&mut self, text: &str) {
        self.ui.wait_until(text, |ui| ui.mentions(text));
    }

    /// Clicks what opens the confirmation, and waits until it can be answered.
    fn ask(&mut self, label: &str, button: &str) {
        self.ui.click(label);
        self.ui.wait_until(button, |ui| ui.has(button));
        self.ui.harness.run_steps(4);
    }

    fn agree_to(&mut self, items: &[&str]) {
        for item in items {
            self.ui.harness.get_by_label(item).scroll_to_me();
            self.ui.settle();
            self.ui.click(item);
        }
    }

    /// Has Mara cloned, agreeing to what the first clone needs, and waits for
    /// it.
    fn clone_her(&mut self) {
        self.ask(CLONE, "Clone for $0.05");
        self.agree_to(&[MEDIA, LEAVE]);
        self.ui.click("Clone for $0.05");
        self.ui.wait_until("the clone", |ui| {
            !ui.engine_project().1.project.clones.is_empty()
        });
    }

    /// How loud the next tenth of a second is.
    fn heard(&self) -> f32 {
        self.device.take_played();
        self.device.play(4_800);
        let played = self.device.take_played();
        played
            .iter()
            .fold(0.0, |most, sample| sample.abs().max(most))
    }
}

#[test]
fn a_ready_made_voice_is_heard_and_then_chosen() {
    let mut desk = open();
    desk.ui.click(LIST);
    desk.wait_for("2 voices of test");
    // The other Provider's voices take a key that there isn't.
    desk.wait_for("The voices of elevenlabs can't be listed without a Provider Key for it.");
    assert!(desk.ui.mentions("Dry narrator voice"));

    desk.ui.click("Hear the voice Ada");
    desk.wait_for("Stop the voice Ada");
    let loud = desk.heard();
    assert!((0.2..0.3).contains(&loud), "{loud}");
    // Another starts, and that one stops. It is as loud as the user listens.
    let volume = ListeningVolume::new(50).unwrap();
    (desk.ui.root.send(Command::SetListeningVolume { volume })).unwrap();
    desk.ui.click("Hear the voice Bram");
    desk.wait_for("Stop the voice Bram");
    assert!(desk.ui.has("Hear the voice Ada"));
    let quiet = desk.heard();
    assert!((quiet * 8.0 - loud).abs() < 0.02, "{loud}, then {quiet}");
    desk.ui.click("Stop the voice Bram");
    desk.wait_for("Hear the voice Bram");

    desk.ui.click("Search the ready-made voices");
    (desk.ui.harness).event(egui::Event::Text("narrator".to_owned()));
    desk.ui.settle();
    assert!(desk.ui.mentions("1 of 2 voices of test"));
    assert!(!desk.ui.has("Hear the voice Ada"));
    desk.ui.click("Have “Mara” speak with the voice Bram");
    let bindings = desk.voice().bindings;
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0].voice.voice_id, "test-voice-two");
    assert_eq!(bindings[0].made, VoiceMade::ReadyMade);
    assert!(desk.ui.mentions("Ready-made, of test"));
    desk.ui.click("Close the ready-made voices for “Mara”");

    desk.ui
        .click("Have “Mara” no longer speak with the voice Bram");
    assert_eq!(desk.voice().bindings, []);
    desk.ui.command(egui::Key::Z);
    assert_eq!(desk.voice().bindings, bindings);
}

#[test]
fn a_missing_provider_key_is_one_click_away() {
    let mut desk = open();
    desk.ui.click(LIST);
    desk.wait_for("The voices of elevenlabs can't be listed");
    desk.ui.click("Set it in the settings…");
    desk.ui.wait_until("the settings", |ui| ui.has("Settings"));
}

/// The clone is made once the user has agreed to what is said of it, and
/// stands in words whatever account the Provider Key is for.
#[test]
fn a_voice_is_cloned_and_its_state_follows_the_account() {
    let mut desk = open();
    // What there is to know stands by the button.
    assert!(
        desk.ui
            .mentions("in your account there, for $0.05. Sent: mara.wav.")
    );
    assert!(desk.ui.mentions("Usage terms:"));
    desk.ask(CLONE, "Clone for $0.05");
    assert!(desk.ui.has("Clone “Mara” at test?"));
    assert!(desk.ui.mentions("New cost: $0.05"));
    assert!(desk.ui.has("Sent: mara.wav."));
    assert!(!desk.ui.is_enabled("Clone for $0.05"));
    desk.ui.click("Don't clone");
    assert_eq!(desk.jobs(), []);

    desk.clone_her();
    desk.wait_for("Cloned, at test");
    let of_ada = desk.clones().remove(0);
    assert_eq!(desk.voice().bindings[0].voice, of_ada.voice);

    desk.ui.root.send(set(PROVIDER, BO)).unwrap();
    desk.wait_for("Cloned in another account, at test");
    // It has agreed to the rest before.
    desk.ui.click("Clone “Mara” again at test");
    desk.ui.wait_until("the other clone", |ui| {
        ui.engine_project().1.project.clones.len() == 2
    });
    desk.wait_for("Cloned, at test");
    desk.ui.root.send(set(PROVIDER, ADA)).unwrap();
    desk.ui.wait_until("the accounts to change places", |ui| {
        ui.painted_at("Cloned, at test").len() == 1
            && ui.painted_at("Cloned in another account, at test").len() == 1
    });
}

#[test]
fn a_clone_that_waits_for_verification_says_so() {
    let mut desk = open();
    desk.ui.root.send(set(PROVIDER, UNVERIFIED_KEY)).unwrap();
    desk.clone_her();
    desk.wait_for("Waiting for verification, at test");
    assert!(desk.ui.mentions("prove first that you may use this voice"));
}

#[test]
fn cloning_is_shown_while_it_goes_and_can_be_cancelled() {
    let mut desk = open_with(|config| {
        config.providers.test_provider.latency = Duration::from_secs(60);
    });
    desk.ask(CLONE, "Clone for $0.05");
    desk.agree_to(&[MEDIA, LEAVE]);
    desk.ui.click("Clone for $0.05");
    desk.wait_for("Cloning at test: In progress");
    assert!(!desk.ui.has(CLONE));
    desk.ui.click("Cancel cloning “Mara”");
    desk.ui.wait_until("the end of it", |ui| ui.has(CLONE));
    assert_eq!(desk.jobs()[0].state, JobState::Cancelled);
    assert_eq!(desk.clones(), []);
    assert!(!desk.ui.mentions("It was not cloned"));
}

/// The Provider takes one Job at a time, and the other clone has to wait.
#[test]
fn a_cloning_that_waits_for_a_slot_is_shown_and_can_be_cancelled() {
    let mut desk = open_with(|config| {
        config.providers.test_provider.latency = Duration::from_secs(60);
    });
    desk.ui
        .root
        .send(Command::SetProviderJobLimit {
            provider: ProviderId(PROVIDER.to_owned()),
            max: Some(1),
        })
        .unwrap();
    let (project, references) = (desk.project(), desk.voice().references);
    let name = "Bea".to_owned();
    let root = &desk.ui.root;
    root.send(Command::CreateVoice { project, name }).unwrap();
    let voice = root.snapshot(project).project.voices[1].id;
    let refer = Command::SetVoiceReferences {
        project,
        voice,
        references,
    };
    root.send(refer).unwrap();
    desk.ui.settle();

    desk.ask(CLONE, "Clone for $0.05");
    desk.agree_to(&[MEDIA, LEAVE]);
    desk.ui.click("Clone for $0.05");
    desk.wait_for("Cloning at test: In progress");
    desk.ui.click("Clone “Bea” at test…");
    desk.wait_for("Cloning at test: Waiting for a slot");
    desk.ui.click("Cancel cloning “Bea”");
    desk.ui
        .wait_until("the end of it", |ui| ui.has("Clone “Bea” at test…"));
    assert!(!desk.ui.mentions("It was not cloned"));
    assert!(desk.ui.mentions("Cloning at test: In progress"));
    assert_eq!(desk.jobs().len(), 1, "nothing was sent for Bea");
}

#[test]
fn why_cloning_failed_is_said() {
    let mut desk = open();
    let (project, voice) = (desk.project(), desk.voice().id);
    let name = fail_marker(FailureKind::RefusedContent);
    let rename = Command::RenameVoice {
        project,
        voice,
        name: name.clone(),
    };
    desk.ui.root.send(rename).unwrap();
    desk.ui.settle();
    desk.ask(&format!("Clone “{name}” at test…"), "Clone for $0.05");
    desk.agree_to(&[MEDIA, &format!("I may use the voice of {name}")]);
    desk.ui.click("Clone for $0.05");
    desk.wait_for("It was not cloned: ");
    assert_eq!(desk.clones(), []);
}

/// Removing what a Voice speaks with is one thing, and can be undone. Deleting
/// the clone from the account is another.
#[test]
fn a_clone_is_deleted_for_good_only_once_the_user_agrees() {
    let mut desk = open();
    desk.clone_her();
    let clone = desk.clones();
    desk.ui
        .click("Have “Mara” no longer speak with the voice Mara");
    assert_eq!(
        (desk.voice().bindings, desk.clones()),
        (vec![], clone.clone())
    );
    assert!(desk.ui.mentions("Cloned, at test, and not in use"));
    desk.ui.click("Have “Mara” speak with its clone Mara");
    assert_eq!(desk.voice().bindings.len(), 1);

    let delete = "Delete the clone Mara from your account with test…";
    desk.ask(delete, "Delete it for good");
    assert!(desk.ui.mentions("It can't be undone"));
    assert!(!desk.ui.mentions("New cost"));
    desk.ui.click("Keep it");
    assert_eq!(desk.clones(), clone);

    desk.ask(delete, "Delete it for good");
    desk.agree_to(&["Delete the clone Mara from my account with test"]);
    desk.ui.click("Delete it for good");
    desk.ui.wait_until("the clone to be gone", |ui| {
        ui.engine_project().1.project.clones.is_empty()
    });
    assert_eq!(desk.voice().bindings, []);
    desk.ui.wait_until("the end of it", |ui| !ui.has("Keep it"));
}

#[test]
fn deleting_a_voice_says_that_its_clone_stays_and_offers_to_delete_that_too() {
    let mut desk = open();
    desk.clone_her();
    desk.ui.click("Delete Voice “Mara”");
    let stays = "Its clone stays in your account with test, until you delete it there.";
    assert!(desk.ui.mentions(stays));
    desk.ui.click("Delete “Mara” all the same");
    assert_eq!(desk.ui.engine_project().1.project.voices, []);

    // It can still be seen to.
    assert!(desk.ui.mentions("Clones of deleted Voices"));
    let delete = "Delete the clone Mara from your account with test…";
    desk.ask(delete, "Delete it for good");
    desk.agree_to(&["Delete the clone Mara from my account with test"]);
    desk.ui.click("Delete it for good");
    desk.ui.wait_until("the clone to be gone", |ui| {
        !ui.mentions("Clones of deleted Voices")
    });
}
