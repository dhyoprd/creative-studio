//! The Settings window's Providers page (#132), headless: a key is pasted,
//! saved, checked, replaced and cleared through the real workspace, and what
//! came of it is read back from the engine through the API. A server on this
//! machine or a fake stands in for the Providers, and the keys are kept in
//! memory: no test touches the user's own store, and no key here is real.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::TestRoot;
use common::secrecy::vendors;
use common::ui::{MemoryStorage, UiHarness};
use eframe::egui::{self, Event, ImeEvent, Key, Modifiers, Role};
use egui_kittest::kittest::{NodeT, Queryable};
use studio_app::secrets::{HeadlessStore, MemoryStore};
use studio_core::api::{Command, Reply};
use studio_core::{
    KeyCheck, KeyChecker, KeySource, KeyStatus, ProviderFuture, ProviderId, ProviderKey,
    SecretError, SecretStore,
};
use studio_ml::loopback::{Fault, Loopback};
use tokio::sync::Semaphore;

/// Obviously no real key. Any few characters of it in a row are found nowhere
/// else in the UI.
const KEY: &str = "zq7-not-a-real-key-xv93kq";
const NEW_KEY: &str = "wj4-nor-is-this-one-yb58gf";

/// The workspace of a user with no key set, who has just opened Settings, on
/// an engine that takes `vendors` for the Providers.
fn settings<'a>(vendors: &Loopback) -> UiHarness<'a> {
    let port = vendors.port();
    open_in(TestRoot::with_config(|config| {
        config.providers.loopback_port = Some(port);
    }))
}

/// The workspace over `root` with Settings opened and filled.
fn open_in<'a>(root: TestRoot) -> UiHarness<'a> {
    let mut ui = UiHarness::restored_in(root, None);
    ui.command(Key::Comma);
    wait(&mut ui, "the Providers", |ui| count(ui, "Takes no key") > 0);
    ui
}

/// What the engine says of `provider`'s key.
fn key_of(ui: &UiHarness, provider: &str) -> KeyStatus {
    let Ok(Reply::Providers { providers }) = ui.root.send(Command::ListProviders) else {
        panic!("expected Providers");
    };
    let provider = ProviderId(provider.to_owned());
    let listed = providers.into_iter().find(|p| p.provider == provider);
    listed.expect("the Provider is listed").key
}

fn set_with(last_check: Option<KeyCheck>) -> KeyStatus {
    KeyStatus::Set {
        source: KeySource::Memory,
        last_check,
    }
}

/// How many rows say something with `part` in it.
fn count(ui: &UiHarness, part: &str) -> usize {
    ui.harness.query_all_by_label_contains(part).count()
}

/// Waits for `done`, and for the answer to any change of a key: the engine
/// announces the change first, and until it answers the buttons are disabled.
fn wait(ui: &mut UiHarness, what: &str, mut done: impl FnMut(&mut UiHarness) -> bool) {
    ui.wait_until(what, |ui| {
        done(ui) && !ui.mentions("Saving the key") && !ui.mentions("Clearing the key")
    });
}

/// Waits until the page says `said` of a check and none is under way.
fn wait_for_result(ui: &mut UiHarness, said: &str) {
    wait(ui, said, |ui| ui.mentions(said) && !ui.mentions("Asking "));
}

/// Clears `name`'s key, being sure of it.
fn clear(ui: &mut UiHarness, name: &str) {
    ui.click(&format!("Clear the {name} key"));
    ui.click(&format!("Clear the {name} key for good"));
}

/// Pastes `text` into `name`'s key field.
fn paste(ui: &mut UiHarness, name: &str, text: &str) {
    ui.harness.get_by_label(&format!("New {name} key")).focus();
    ui.harness.event(Event::Paste(text.to_owned()));
    ui.settle();
}

/// How much is in `name`'s key field, as the accessibility tree has it.
fn typed(ui: &UiHarness, name: &str) -> String {
    let label = format!("New {name} key");
    let field = ui.harness.get_by_label(&label);
    field.value().unwrap_or_default()
}

fn press(ui: &mut UiHarness, key: Key) {
    ui.harness.key_press(key);
    ui.settle();
}

#[test]
fn a_key_is_saved_checked_replaced_and_cleared_with_no_project_open() {
    let vendors = vendors();
    let mut ui = settings(&vendors);
    assert!(ui.open_projects().is_empty());
    assert_eq!(count(&ui, "No key is set."), 2, "for fal and ElevenLabs");
    assert!(!ui.has("Check the fal key"), "there is nothing to check");

    paste(&mut ui, "fal", &format!("  {KEY}\n"));
    ui.click("Save the fal key");
    wait(&mut ui, "the key", |ui| ui.mentions("A key is set"));
    assert_eq!(key_of(&ui, "fal"), set_with(None));
    assert_eq!(key_of(&ui, "elevenlabs"), KeyStatus::Missing);
    assert_eq!(typed(&ui, "fal"), "", "the field is emptied");
    assert!(ui.mentions("Not checked"));

    ui.click("Check the fal key");
    wait_for_result(&mut ui, "Accepted: fal");
    assert_eq!(key_of(&ui, "fal"), set_with(Some(KeyCheck::Works)));

    paste(&mut ui, "fal", NEW_KEY);
    ui.click("Replace the fal key");
    wait(&mut ui, "the new key", |ui| ui.mentions("Not checked"));
    assert_eq!(key_of(&ui, "fal"), set_with(None));
    assert!(!ui.mentions("Accepted"), "that was the key before");
    ui.click("Check the fal key");
    wait_for_result(&mut ui, "Accepted: fal");
    let sent: Vec<_> = (vendors.requests().iter())
        .filter_map(|request| Some(request.header(request.key_header()?)?.to_owned()))
        .collect();
    assert_eq!(sent, [format!("Key {KEY}"), format!("Key {NEW_KEY}")]);

    clear(&mut ui, "fal");
    wait(&mut ui, "no key", |ui| !ui.mentions("A key is set"));
    assert_eq!(key_of(&ui, "fal"), KeyStatus::Missing);
    assert!(!ui.has("Clear the fal key"));
}

#[test]
fn each_result_of_a_check_has_words_of_its_own() {
    let vendors = vendors();
    let mut ui = settings(&vendors);
    paste(&mut ui, "ElevenLabs", KEY);
    ui.click("Save the ElevenLabs key");
    wait(&mut ui, "the key", |ui| ui.mentions("A key is set"));

    let status = |status| vec![Fault::status(status, [])];
    for (faults, said) in [
        (status(401), "Rejected: ElevenLabs doesn't accept this key"),
        (status(403), "Restricted: "),
        (status(500), "Undecided: ElevenLabs has trouble"),
        (vec![Fault::Drop; 3], "Not reached: "),
        (vec![], "Accepted: ElevenLabs accepts this key"),
    ] {
        vendors.script("", faults);
        ui.click("Check the ElevenLabs key");
        wait_for_result(&mut ui, said);
    }
    assert_eq!(key_of(&ui, "elevenlabs"), set_with(Some(KeyCheck::Works)));
}

/// Many Providers show a key only once.
#[test]
fn clearing_asks_first_and_nothing_but_a_yes_clears() {
    let mut ui = settings(&vendors());
    paste(&mut ui, "fal", KEY);
    ui.click("Save the fal key");
    wait(&mut ui, "the key", |ui| ui.mentions("A key is set"));
    let question = "Clear this key? You can't get it back from here.";
    let focused = |ui: &UiHarness, label: &str| ui.harness.get_by_label(label).is_focused();

    let refusals: [fn(&mut UiHarness); 3] = [
        |ui| ui.click("Keep the fal key"),
        // The keyboard is on Keep, so a stray Space or Enter keeps it too.
        |ui| press(ui, Key::Space),
        |ui| press(ui, Key::Escape),
    ];
    for refuse in refusals {
        ui.click("Clear the fal key");
        assert!(ui.has(question));
        assert!(focused(&ui, "Keep the fal key"));
        assert_eq!(key_of(&ui, "fal"), set_with(None), "it is only a question");

        refuse(&mut ui);

        assert!(!ui.has(question));
        assert_eq!(windows(&ui), 1, "Escape answers no more than that");
        assert!(focused(&ui, "Clear the fal key"));
        assert_eq!(key_of(&ui, "fal"), set_with(None));
    }

    clear(&mut ui, "fal");
    wait(&mut ui, "no key", |ui| !ui.mentions("A key is set"));
    assert_eq!(key_of(&ui, "fal"), KeyStatus::Missing);
    assert!(!ui.has(question));
}

/// The page hears of a key another client of the engine changed.
#[test]
fn a_key_changed_elsewhere_is_shown_at_once() {
    let mut ui = settings(&vendors());

    for (command, shown) in [
        (common::secrecy::set("fal", KEY), true),
        (common::secrecy::clear("fal"), false),
    ] {
        ui.root.send(command).unwrap();
        ui.harness.run_ok();
        assert_eq!(ui.mentions("A key is set"), shown);
    }
}

// ---- the window ----

fn windows(ui: &UiHarness) -> usize {
    let windows = (ui.harness)
        .query_all_by_role(Role::Window)
        .filter(|window| window.accesskit_node().label().as_deref() == Some("Settings"));
    windows.count()
}

#[test]
fn settings_outlives_the_project_it_was_opened_over_and_opens_once() {
    let mut ui = UiHarness::open();
    let (project, bundle, _) = ui.root.create("Pilot", "");
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    assert_eq!(ui.open_projects(), ["Pilot"]);

    ui.menu("File", "Settings…");
    wait(&mut ui, "the Providers", |ui| ui.has("New fal key"));
    assert_eq!(windows(&ui), 1);
    ui.menu("File", "Close Project");
    assert!(ui.open_projects().is_empty());
    assert_eq!(windows(&ui), 1, "it belongs to no project");

    // Another window on top, then Settings asked for again.
    ui.menu("File", "New Project…");
    let layer = |ui: &UiHarness, label: &str| {
        let at = ui.rect(label).center();
        ui.harness.ctx.layer_id_at(at).expect("a layer")
    };
    let behind = layer(&ui, "Create");
    ui.command(Key::Comma);
    assert_eq!(
        windows(&ui),
        1,
        "there is one, however often it is asked for"
    );
    let top = ui.harness.ctx.top_layer_id().unwrap();
    assert_ne!(top, behind, "it came to the front");

    // Escape is for whichever window has the keyboard.
    press(&mut ui, Key::Escape);
    assert_eq!(windows(&ui), 0);
    assert!(
        ui.has("Project name") || ui.has("Create"),
        "the other stays"
    );
}

#[test]
fn the_keyboard_alone_sets_and_checks_a_key() {
    let vendors = vendors();
    let mut ui = settings(&vendors);
    let focused = |ui: &UiHarness, label: &str| ui.harness.get_by_label(label).is_focused();
    assert!(focused(&ui, "Providers"), "opening it takes the keyboard");

    press(&mut ui, Key::Tab);
    assert!(focused(&ui, "Models"));
    press(&mut ui, Key::Tab);
    assert!(focused(&ui, "New fal key"));
    press(&mut ui, Key::Enter);
    assert!(!ui.mentions("Not saved"), "an empty field saves nothing");
    ui.harness.event(Event::Paste(KEY.to_owned()));
    press(&mut ui, Key::Enter);
    wait(&mut ui, "the key", |ui| ui.mentions("A key is set"));
    assert_eq!(key_of(&ui, "fal"), set_with(None));

    assert!(focused(&ui, "New fal key"), "Tab goes on from here");
    for button in ["Check the fal key", "Clear the fal key"] {
        // Replace is skipped: there is nothing to replace the key with.
        press(&mut ui, Key::Tab);
        assert!(focused(&ui, button), "{button}");
    }
    ui.harness.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    ui.settle();
    press(&mut ui, Key::Space);
    wait_for_result(&mut ui, "Accepted: fal");
    assert!(focused(&ui, "Check the fal key"));
    press(&mut ui, Key::Tab);
    press(&mut ui, Key::Space);
    press(&mut ui, Key::Tab);
    assert!(focused(&ui, "Clear the fal key for good"));
    press(&mut ui, Key::Space);
    wait(&mut ui, "no key", |ui| !ui.mentions("A key is set"));
    assert_eq!(key_of(&ui, "fal"), KeyStatus::Missing);
    assert!(focused(&ui, "New fal key"));

    // Escape first empties the field, then closes the window.
    ui.harness.event(Event::Paste(KEY.to_owned()));
    ui.settle();
    press(&mut ui, Key::Escape);
    assert_eq!(windows(&ui), 1);
    assert_eq!(typed(&ui, "fal"), "");
    press(&mut ui, Key::Escape);
    assert_eq!(windows(&ui), 0);
    assert_eq!(key_of(&ui, "fal"), KeyStatus::Missing);
}

#[test]
fn a_key_left_in_the_field_is_gone_once_the_window_closes() {
    let mut ui = settings(&vendors());
    paste(&mut ui, "fal", KEY);
    assert_eq!(typed(&ui, "fal").chars().count(), KEY.len());

    let close = ui.harness.get_by_label("Close window").rect().center();
    ui.click_at(close);
    assert_eq!(windows(&ui), 0);
    ui.command(Key::Comma);

    assert_eq!(typed(&ui, "fal"), "");
}

// ---- stores and Providers that take their time, or refuse ----

/// Keeps keys in memory, but can be told to refuse.
#[derive(Default)]
struct FakeStore {
    keys: MemoryStore,
    /// Why it can say and do nothing.
    down: Mutex<Option<SecretError>>,
    /// Why it takes no key, though it says which it has.
    full: Mutex<Option<SecretError>>,
    /// Taking a key waits for this, as for a user asked to unlock the store.
    locked: Mutex<Option<Receiver<()>>>,
}

impl FakeStore {
    fn check(&self, refusals: &[&Mutex<Option<SecretError>>]) -> Result<(), SecretError> {
        let refusal = (refusals.iter()).find_map(|refusal| refusal.lock().unwrap().clone());
        refusal.map_or(Ok(()), Err)
    }
}

impl SecretStore for FakeStore {
    fn set(&self, provider: &ProviderId, key: &ProviderKey) -> Result<(), SecretError> {
        self.check(&[&self.down, &self.full])?;
        if let Some(unlocked) = self.locked.lock().unwrap().take() {
            unlocked.recv().unwrap();
        }
        self.keys.set(provider, key)
    }

    fn clear(&self, provider: &ProviderId) -> Result<(), SecretError> {
        self.check(&[&self.down, &self.full])?;
        self.keys.clear(provider)
    }

    fn has(&self, provider: &ProviderId) -> Result<Option<KeySource>, SecretError> {
        self.check(&[&self.down])?;
        self.keys.has(provider)
    }
}

/// A Provider that answers a check only when the test lets it.
struct SlowVendor {
    /// One for each answer it may give.
    answers: Semaphore,
    /// How many checks have reached it.
    asked: AtomicUsize,
}

impl KeyChecker for SlowVendor {
    fn check<'a>(
        &'a self,
        _: &'a ProviderId,
    ) -> ProviderFuture<'a, Result<Option<KeyCheck>, SecretError>> {
        Box::pin(async move {
            self.asked.fetch_add(1, Ordering::SeqCst);
            self.answers.acquire().await.unwrap().forget();
            Ok(Some(KeyCheck::Works))
        })
    }
}

/// Settings over an engine with a [`FakeStore`] and a [`SlowVendor`].
fn with_fakes<'a>(
    prepare: impl FnOnce(&FakeStore),
) -> (UiHarness<'a>, Arc<FakeStore>, Arc<SlowVendor>) {
    let store = Arc::new(FakeStore::default());
    prepare(&store);
    let vendor = Arc::new(SlowVendor {
        answers: Semaphore::new(0),
        asked: AtomicUsize::new(0),
    });
    let root = TestRoot::with_services(|services| {
        services.secrets = store.clone();
        services.key_checker = vendor.clone();
    });
    (open_in(root), store, vendor)
}

const REMEDY: &str = "the Secret Service can't be used: there is none. Install a Secret Service \
                      such as GNOME Keyring, then restart Creative Studio.";

fn unavailable() -> Option<SecretError> {
    Some(SecretError::Unavailable {
        reason: REMEDY.to_owned(),
    })
}

#[test]
fn an_unavailable_store_shows_what_to_install_until_it_is_there() {
    let (mut ui, store, _) = with_fakes(|store| *store.down.lock().unwrap() = unavailable());

    assert_eq!(count(&ui, REMEDY), 2, "for fal and ElevenLabs");
    assert!(!ui.has("New fal key"), "a key has nowhere to go");

    *store.down.lock().unwrap() = None;
    ui.click("Ask again for the fal key");
    wait(&mut ui, "the store", |ui| ui.has("New fal key"));
    assert_eq!(count(&ui, REMEDY), 0);
}

#[test]
fn a_key_the_store_refuses_is_not_kept_in_the_field_either() {
    let (mut ui, store, _) = with_fakes(|store| *store.full.lock().unwrap() = unavailable());

    paste(&mut ui, "fal", KEY);
    ui.click("Save the fal key");
    wait(&mut ui, "the refusal", |ui| ui.mentions("Not saved: "));

    assert!(ui.mentions(REMEDY));
    assert!(ui.mentions("paste it again"));
    assert_eq!(typed(&ui, "fal"), "");
    assert_eq!(key_of(&ui, "fal"), KeyStatus::Missing);

    *store.full.lock().unwrap() = None;
    paste(&mut ui, "fal", KEY);
    ui.click("Save the fal key");
    wait(&mut ui, "the key", |ui| ui.mentions("A key is set"));
    assert!(!ui.mentions(REMEDY), "that is over");

    *store.full.lock().unwrap() = unavailable();
    clear(&mut ui, "fal");
    wait(&mut ui, "the refusal", |ui| ui.mentions("Not cleared: "));
    assert_eq!(key_of(&ui, "fal"), set_with(None));
}

#[test]
fn text_that_is_no_key_is_never_sent() {
    let mut ui = settings(&vendors());

    paste(&mut ui, "fal", "two words");
    ui.click("Save the fal key");

    assert!(ui.mentions("Not saved: that is no key"));
    assert_eq!(typed(&ui, "fal"), "");
    assert_eq!(key_of(&ui, "fal"), KeyStatus::Missing);
}

#[test]
fn the_workspace_stays_usable_during_a_check_whose_answer_never_overwrites_a_newer_key() {
    let (mut ui, _, vendor) = with_fakes(|_| {});
    let (project, bundle, _) = ui.root.create("Pilot", "");
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    paste(&mut ui, "fal", KEY);
    ui.click("Save the fal key");
    wait(&mut ui, "the key", |ui| ui.mentions("A key is set"));

    ui.click("Check the fal key");
    assert!(ui.mentions("Asking fal whether it accepts"));
    wait(&mut ui, "fal to be asked", |_| {
        vendor.asked.load(Ordering::SeqCst) == 1
    });
    // An edit made meanwhile lands at once, and another Provider's key too.
    ui.menu("File", "Open Project…");
    assert_eq!(ui.open_projects(), ["Pilot"]);
    paste(&mut ui, "ElevenLabs", KEY);
    ui.click("Save the ElevenLabs key");
    wait(&mut ui, "the other key", |ui| {
        ui.has("Check the ElevenLabs key")
    });
    assert!(ui.mentions("Asking fal whether it accepts"));

    // The key is replaced before the answer comes, which is then about none.
    paste(&mut ui, "fal", NEW_KEY);
    ui.click("Replace the fal key");
    wait(&mut ui, "the new key", |ui| !ui.mentions("Asking fal"));
    ui.click("Check the ElevenLabs key");
    vendor.answers.add_permits(2);
    wait_for_result(&mut ui, "Accepted: ElevenLabs");
    assert!(!ui.mentions("Accepted: fal"));
    assert_eq!(key_of(&ui, "fal"), set_with(None));

    // The window is closed before the answer comes, which is there after.
    ui.click("Check the fal key");
    press(&mut ui, Key::Escape);
    assert_eq!(windows(&ui), 0);
    vendor.answers.add_permits(1);
    wait(&mut ui, "the check", |ui| {
        key_of(ui, "fal") == set_with(Some(KeyCheck::Works))
    });
    ui.command(Key::Comma);
    wait_for_result(&mut ui, "Accepted: fal");
}

#[test]
fn closing_the_app_does_not_wait_for_a_check() {
    let (mut ui, _, _vendor) = with_fakes(|_| {});
    paste(&mut ui, "fal", KEY);
    ui.click("Save the fal key");
    wait(&mut ui, "the key", |ui| ui.mentions("A key is set"));
    ui.click("Check the fal key");

    let started = Instant::now();
    ui.harness.state_mut().shutdown();

    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn closing_the_app_waits_for_a_key_that_is_being_saved() {
    let (unlock, locked) = mpsc::channel();
    let (mut ui, store, _) = with_fakes(|store| *store.locked.lock().unwrap() = Some(locked));
    paste(&mut ui, "fal", KEY);
    ui.click("Save the fal key");
    assert!(ui.mentions("Saving the key…"));
    // The rest of the window goes on.
    paste(&mut ui, "ElevenLabs", KEY);
    assert_eq!(typed(&ui, "ElevenLabs").chars().count(), KEY.len());

    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(100));
            unlock.send(()).unwrap();
        });
        ui.harness.state_mut().shutdown();
        let fal = ProviderId("fal".to_owned());
        assert_eq!(store.keys.has(&fal), Ok(Some(KeySource::Memory)));
    });
}

/// The rules are the headless store's own: a variable wins over the file and
/// can't be changed, and the file can.
#[test]
fn a_key_from_the_environment_or_a_file_says_so() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("keys.json");
    let keyed = studio_ml::keyed_providers(&Default::default());
    let store = HeadlessStore::new(file.clone(), &keyed, |variable| {
        (variable == "FAL_KEY").then(|| KEY.into())
    });
    let root = TestRoot::with_services(|services| services.secrets = Arc::new(store));
    let mut ui = open_in(root);

    assert!(ui.mentions("in the environment variable FAL_KEY"));
    assert!(ui.mentions("wins over a stored one; unset it and restart the engine"));
    for control in ["New fal key", "Clear the fal key"] {
        assert!(!ui.has(control), "{control}");
    }
    assert!(ui.has("Check the fal key"));

    paste(&mut ui, "ElevenLabs", NEW_KEY);
    ui.click("Save the ElevenLabs key");
    wait(&mut ui, "the key", |ui| {
        ui.mentions(&format!("in the file {}", file.display()))
    });
    clear(&mut ui, "ElevenLabs");
    wait(&mut ui, "no key", |ui| ui.has("No key is set."));
    assert_eq!(key_of(&ui, "elevenlabs"), KeyStatus::Missing);
}

// ---- the key is a secret ----

/// How many characters of a key in a row count as a leak of it.
const TELLING: usize = 5;

fn leaks(text: &str) -> Option<&str> {
    [KEY, NEW_KEY]
        .into_iter()
        .flat_map(|key| (0..=key.len() - TELLING).map(move |at| &key[at..at + TELLING]))
        .find(|part| text.contains(part))
}

/// Searches everything egui hands out in every pass, before the test harness
/// or a window system gets any of it.
#[derive(Clone, Default)]
struct Watcher(Arc<Mutex<Watched>>);

#[derive(Default)]
struct Watched {
    /// The whole accessibility tree, as it last was.
    tree: String,
    /// All that was last painted.
    painted: String,
    /// What was found of a key in any pass.
    leaks: Vec<String>,
}

impl egui::Plugin for Watcher {
    fn debug_name(&self) -> &'static str {
        "watcher"
    }

    fn output_hook(&mut self, _: &egui::Context, output: &mut egui::FullOutput) {
        let platform = &output.platform_output;
        let mut watched = self.0.lock().unwrap();
        watched.tree = format!("{:?}", platform.accesskit_update);
        watched.painted = (output.shapes.iter())
            .map(|shape| format!("{:?}\n", shape.shape))
            .collect();
        // What egui tells a screen reader itself, and the clipboard.
        let told = format!("{:?} {:?}", platform.events, platform.commands);
        let found: Vec<_> = [&watched.tree, &watched.painted, &told]
            .into_iter()
            .filter_map(|all| leaks(all).map(str::to_owned))
            .collect();
        watched.leaks.extend(found);
    }
}

/// Shows one frame, with `event` if any.
fn frame(ui: &mut UiHarness, event: Option<Event>) {
    ui.harness.input_mut().events.extend(event);
    ui.harness.step();
}

#[test]
fn a_typed_key_is_nowhere_in_what_egui_hands_out() {
    let (mut ui, store, _) = with_fakes(|store| *store.full.lock().unwrap() = unavailable());
    let watcher = Watcher::default();
    ui.harness.ctx.add_plugin(watcher.clone());
    ui.harness.get_by_label("New fal key").focus();
    frame(&mut ui, None);
    frame(&mut ui, None);
    {
        let watched = watcher.0.lock().unwrap();
        for all in [&watched.tree, &watched.painted] {
            assert!(all.contains("Paste a new key"), "it would find a key");
        }
    }
    let command = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    };

    // Typed, composed by an input method, pasted, and set by a screen reader.
    for character in KEY.chars() {
        frame(&mut ui, Some(Event::Text(character.into())));
    }
    assert_eq!(typed(&ui, "fal"), "•".repeat(KEY.len()));
    let preedit = ImeEvent::Preedit {
        text: NEW_KEY.to_owned(),
        active_range_chars: None,
    };
    frame(&mut ui, Some(Event::Ime(preedit)));
    assert_eq!(typed(&ui, "fal").chars().count(), KEY.len() + NEW_KEY.len());
    frame(
        &mut ui,
        Some(Event::Ime(ImeEvent::Commit(NEW_KEY.to_owned()))),
    );
    frame(&mut ui, Some(Event::Paste(KEY.to_owned())));
    ui.harness
        .get_by_label("New fal key")
        .set_text_value_accesskit(KEY);
    frame(&mut ui, None);
    frame(&mut ui, None);
    assert_eq!(typed(&ui, "fal").chars().count(), KEY.len());

    // Selected and copied, after long enough for egui to note it for undo.
    for _ in 0..10 {
        frame(&mut ui, None);
    }
    frame(&mut ui, Some(command(Key::A)));
    frame(&mut ui, Some(Event::Copy));
    frame(&mut ui, Some(Event::Cut));
    assert_eq!(typed(&ui, "fal"), "", "it was cut");
    frame(&mut ui, Some(command(Key::Z)));
    assert_eq!(typed(&ui, "fal"), "", "and undo doesn't bring it back");

    // Refused by the store, and then saved.
    for full in [unavailable(), None] {
        *store.full.lock().unwrap() = full;
        frame(&mut ui, Some(Event::Paste(KEY.to_owned())));
        for _ in 0..10 {
            frame(&mut ui, None);
        }
        ui.harness.get_by_label("New fal key").focus();
        ui.click("Save the fal key");
        wait(&mut ui, "an answer", |ui| {
            ui.mentions("Not saved") || ui.mentions("A key is set")
        });
        frame(&mut ui, None);
        frame(&mut ui, Some(command(Key::Z)));
        frame(&mut ui, None);
        assert_eq!(typed(&ui, "fal"), "");
    }

    let leaks_seen = std::mem::take(&mut watcher.0.lock().unwrap().leaks);
    assert_eq!(leaks_seen, Vec::<String>::new());

    // Nor does egui hold on to it, in what it writes to disk or at all.
    let mut disk = MemoryStorage::default();
    ui.harness
        .ctx
        .memory(|memory| eframe::set_value(&mut disk, "egui", memory));
    assert!(!disk.0["egui"].is_empty());
    assert_eq!(leaks(&format!("{disk:?}")), None);
    assert_eq!(leaks(&format!("{:?}", ui.save())), None);
    let input = ui.harness.ctx.input(|input| format!("{input:?}"));
    assert_eq!(leaks(&input), None);
}

#[test]
fn egui_writes_no_key_to_disk_while_it_is_typed() {
    let mut ui = settings(&vendors());
    paste(&mut ui, "fal", KEY);
    assert_eq!(typed(&ui, "fal").chars().count(), KEY.len());

    let mut disk = MemoryStorage::default();
    ui.harness
        .ctx
        .memory(|memory| eframe::set_value(&mut disk, "egui", memory));

    assert!(!disk.0["egui"].is_empty());
    assert_eq!(leaks(&disk.0["egui"]), None);
}
