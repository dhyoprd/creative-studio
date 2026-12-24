//! The Settings window's Models page (#133), headless: Models are downloaded,
//! verified and deleted through the real workspace, and what came of it is
//! read back from the engine through the API. A server on this machine stands
//! in for the source of the weights.

mod common;

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use common::TestRoot;
use common::local::depth_fixture;
use common::ui::UiHarness;
use common::weights::{damage, host, id, lease, manifest, store_in};
use eframe::egui::{self, Key, Modifiers, OutputCommand, Role};
use egui_kittest::kittest::Queryable;
use studio_core::api::{Command, Reply};
use studio_core::{
    Error, ModelState, ModelStatus, NodeTypeId, ParamValue, PortRef, ProjectId, RunAcceptance,
    RunId, RunNeed, ShotId, WeightFailure, WeightStore,
};
use studio_ml::loopback::{Fault, Loopback};
use studio_ml::weights::Disk;
use studio_ml::weights::fixtures::{DEPTH, OPEN, RESTRICTED};

/// Long enough for whatever a test does meanwhile.
const LONG: Duration = Duration::from_secs(60);

/// The workspace of a user with no weights, who has just opened the Models
/// page, on an engine that takes `host` for their source.
fn models<'a>(host: &Loopback) -> UiHarness<'a> {
    let port = host.port();
    open_in(TestRoot::with_config(|config| {
        config.providers.loopback_port = Some(port);
    }))
}

/// The workspace over `root` with the Models page opened and filled.
fn open_in<'a>(root: TestRoot) -> UiHarness<'a> {
    let mut ui = UiHarness::restored_in(root, None);
    ui.command(Key::Comma);
    ui.click("Models");
    ui.wait_until("the Models", |ui| ui.mentions("On this disk: 0 B"));
    ui
}

/// How the engine says `endpoint` stands.
fn status(ui: &UiHarness, endpoint: &str) -> ModelStatus {
    let Ok(Reply::Models { models }) = ui.root.send(Command::ListModels) else {
        panic!("expected Models");
    };
    let mut models = models.into_iter();
    let found = models.find(|status| status.manifest.endpoint == id(endpoint));
    found.expect("the Model is listed")
}

/// Whether the page says `text`, be it of one Model or of several.
fn says(ui: &UiHarness, text: &str) -> bool {
    ui.harness.query_all_by_label(text).next().is_some()
}

/// Waits for `done`, and for the answer to whatever was asked: the engine
/// announces what it did first, and until it answers the buttons are disabled.
fn wait(ui: &mut UiHarness, what: &str, mut done: impl FnMut(&mut UiHarness) -> bool) {
    ui.wait_until(what, |ui| {
        let asked = ["Starting the ", "Stopping the ", "Deleting…"];
        done(ui) && !asked.iter().any(|asked| ui.mentions(asked))
    });
}

/// Waits until the page offers to verify `endpoint`, which is downloaded then.
fn wait_until_downloaded(ui: &mut UiHarness, endpoint: &str) {
    let verify = format!("Verify {endpoint}");
    wait(ui, "the download", |ui| {
        ui.has(&verify) && ui.is_enabled(&verify)
    });
    assert_eq!(status(ui, endpoint).state, ModelState::Downloaded);
}

fn download(ui: &mut UiHarness, endpoint: &str) {
    click(ui, &format!("Download {endpoint}"));
    wait_until_downloaded(ui, endpoint);
}

/// Clicks the button called `name`, scrolling to it first.
fn click(ui: &mut UiHarness, name: &str) {
    ui.harness.get_by_label(name).scroll_to_me();
    ui.settle();
    ui.click(name);
}

fn press(ui: &mut UiHarness, key: Key) {
    ui.harness.key_press(key);
    ui.settle();
}

fn focused(ui: &UiHarness, label: &str) -> bool {
    ui.harness.get_by_label(label).is_focused()
}

#[test]
fn a_model_is_downloaded_in_two_goes_and_deleted() {
    let host = host();
    let mut ui = models(&host);
    let bytes = manifest(OPEN).size();
    assert_eq!(status(&ui, OPEN).state, ModelState::NotDownloaded);
    for shown in [
        "test-open-weights",
        "Size 300 kB, of which 0 B on this disk. From weights.example.",
        "Apache License 2.0",
        "What it makes may be used for anything, paid work included.",
    ] {
        assert!(says(&ui, shown), "{shown}");
    }

    // Cancelled at a third.
    host.script("", [Fault::Pause(100_000, LONG)]);
    click(&mut ui, &format!("Download {OPEN}"));
    wait(&mut ui, "a third", |ui| {
        ui.mentions("Downloading: 100 kB of 300 kB, 33 %")
    });
    assert!(!ui.has(&format!("Delete {OPEN}")));
    click(&mut ui, &format!("Cancel the download of {OPEN}"));
    wait(&mut ui, "the end of it", |ui| {
        ui.has("Partly downloaded: 100 kB of 300 kB. A download goes on from there.")
    });
    let kept = status(&ui, OPEN);
    assert_eq!(
        (kept.state, kept.disk_use),
        (ModelState::NotDownloaded, 100_000)
    );
    assert!(ui.is_enabled(&format!("Delete {OPEN}")), "or to be rid of");

    click(&mut ui, &format!("Go on downloading {OPEN}"));
    wait_until_downloaded(&mut ui, OPEN);
    let requests = host.requests();
    let range = requests.last().unwrap().header("range");
    assert_eq!(range, Some("bytes=100000-"), "it went on from there");
    assert_eq!(status(&ui, OPEN).disk_use, bytes);
    assert!(ui.has("Size 300 kB, of which 300 kB on this disk. From weights.example."));
    assert!(ui.has("On this disk: 300 kB."));

    // Only a yes deletes.
    let refusals: [fn(&mut UiHarness); 3] = [
        |ui| click(ui, &format!("Keep {OPEN}")),
        |ui| press(ui, Key::Space),
        |ui| press(ui, Key::Escape),
    ];
    for refuse in refusals {
        click(&mut ui, &format!("Delete {OPEN}"));
        assert!(ui.mentions("That frees 300 kB."));
        assert!(focused(&ui, &format!("Keep {OPEN}")));
        refuse(&mut ui);
        assert!(!ui.mentions("That frees"));
        assert!(focused(&ui, &format!("Delete {OPEN}")));
        assert_eq!(status(&ui, OPEN).state, ModelState::Downloaded);
    }
    click(&mut ui, &format!("Delete {OPEN}"));
    click(&mut ui, &format!("Delete {OPEN} for good"));
    wait(&mut ui, "it gone", |ui| {
        ui.has(&format!("Download {OPEN}")) && ui.has("On this disk: 0 B.")
    });
    let gone = status(&ui, OPEN);
    assert_eq!((gone.state, gone.disk_use), (ModelState::NotDownloaded, 0));
}

#[test]
fn a_licence_is_shown_and_accepted_before_anything_is_downloaded() {
    let host = host();
    let mut ui = models(&host);
    let rights = "What it makes may not be used for anything that earns money.";
    assert!(says(&ui, rights), "it is known before anyone asks for it");
    let accepted = |ui: &UiHarness| status(ui, RESTRICTED).licences_to_accept.is_empty();

    let refusals: [fn(&mut UiHarness); 3] = [
        |ui| click(ui, &format!("Not now: {RESTRICTED}")),
        |ui| press(ui, Key::Enter),
        |ui| press(ui, Key::Escape),
    ];
    for refuse in refusals {
        click(&mut ui, &format!("Download {RESTRICTED}"));
        assert!(ui.mentions("you must accept its licence"));
        assert!(says(&ui, rights));
        assert!(focused(&ui, &format!("Not now: {RESTRICTED}")));
        refuse(&mut ui);
        assert!(!ui.mentions("you must accept its licence"));
        assert!(focused(&ui, &format!("Download {RESTRICTED}")));
    }
    assert!(!accepted(&ui));
    assert!(
        host.requests().is_empty(),
        "nothing was asked of the source"
    );

    click(&mut ui, &format!("Download {RESTRICTED}"));
    ui.harness
        .get_by_role_and_label(Role::Link, "Test Research-Only Licence")
        .click();
    let mut opened = Vec::new();
    for _ in 0..5 {
        ui.harness.step();
        opened.extend(ui.harness.output().platform_output.commands.clone());
    }
    let licence = |command: &OutputCommand| matches!(command, OutputCommand::OpenUrl(open) if open.url == "https://weights.example/licence");
    assert!(opened.iter().any(licence), "{opened:?}");
    assert!(!accepted(&ui), "to read it isn't to accept it");

    click(&mut ui, &format!("Accept and download {RESTRICTED}"));
    wait_until_downloaded(&mut ui, RESTRICTED);
    assert!(accepted(&ui));

    // It is remembered.
    click(&mut ui, &format!("Delete {RESTRICTED}"));
    click(&mut ui, &format!("Delete {RESTRICTED} for good"));
    wait(&mut ui, "it gone", |ui| {
        ui.has(&format!("Download {RESTRICTED}"))
    });
    download(&mut ui, RESTRICTED);
}

#[test]
fn a_model_in_use_cannot_be_deleted_and_the_page_says_why() {
    let host = host();
    let mut ui = models(&host);
    download(&mut ui, OPEN);
    let (verify, delete) = (format!("Verify {OPEN}"), format!("Delete {OPEN}"));

    // Nothing announces it, and a question may be open as it begins.
    click(&mut ui, &delete);
    let job = lease(ui.root.dir(), &host);
    click(&mut ui, &format!("Delete {OPEN} for good"));
    let in_use = "In use on this machine, so it can't be verified or deleted until that is over.";
    wait(&mut ui, "the reason", |ui| ui.has(in_use));
    assert!(!ui.is_enabled(&verify) && !ui.is_enabled(&delete));
    let refused = ui.root.send(Command::DeleteModel { endpoint: id(OPEN) });
    assert_eq!(refused, Err(Error::ModelInUse { endpoint: id(OPEN) }));
    assert_eq!(status(&ui, OPEN).state, ModelState::Downloaded);

    drop(job);
    wait(&mut ui, "the end of it", |ui| ui.is_enabled(&delete));
    assert!(!ui.has(in_use));
    click(&mut ui, &delete);
    click(&mut ui, &format!("Delete {OPEN} for good"));
    wait(&mut ui, "it gone", |ui| ui.has(&format!("Download {OPEN}")));
    assert_eq!(status(&ui, OPEN).disk_use, 0);
}

#[test]
fn a_verification_says_what_it_found_and_offers_to_download_again() {
    let host = host();
    let mut ui = models(&host);
    download(&mut ui, OPEN);
    click(&mut ui, &format!("Verify {OPEN}"));
    wait(&mut ui, "the result", |ui| {
        ui.has("Downloaded, and verified: every file is the one it should be.")
    });

    let file = &manifest(OPEN).files[0];
    damage(&(ui.root.dir()).join(format!("models/files/{}", file.sha256)));
    click(&mut ui, &format!("Verify {OPEN}"));
    let failed = "Failed: noise.safetensors is not the file it should be, so it was deleted";
    wait(&mut ui, "the result", |ui| ui.mentions(failed));
    assert!(ui.mentions(&file.sha256.to_string()));
    assert!(!ui.mentions("Downloaded, and verified"));
    let found = status(&ui, OPEN);
    assert_eq!(found.state, ModelState::NotDownloaded);
    assert!(matches!(
        found.last_failure,
        Some(WeightFailure::HashMismatch { .. })
    ));

    click(&mut ui, &format!("Download again {OPEN}"));
    wait_until_downloaded(&mut ui, OPEN);
    assert!(!ui.mentions("Failed: "));
    assert_eq!(status(&ui, OPEN).last_failure, None);
}

#[test]
fn a_question_that_is_withdrawn_does_not_take_the_keyboard_back() {
    let host = host();
    let mut ui = models(&host);
    download(&mut ui, OPEN);
    let delete = format!("Delete {OPEN}");
    click(&mut ui, &delete);
    ui.harness.get_by_label("Providers").focus();
    ui.settle();

    let job = lease(ui.root.dir(), &host);
    wait(&mut ui, "the end of the question", |ui| {
        ui.mentions("In use on this machine")
    });
    drop(job);
    wait(&mut ui, "the end of its use", |ui| ui.is_enabled(&delete));

    assert!(!ui.mentions("That frees"));
    assert!(focused(&ui, "Providers"));
}

/// A disk with as much room as a test says.
struct SmallDisk(AtomicU64);

impl Disk for SmallDisk {
    fn available(&self, _: &Path) -> io::Result<u64> {
        Ok(self.0.load(Ordering::SeqCst))
    }

    fn append(&self, file: &mut File, bytes: &[u8]) -> io::Result<()> {
        io::Write::write_all(file, bytes)
    }
}

#[test]
fn each_failure_gives_the_reason_and_what_to_do() {
    let host = host();
    let disk = Arc::new(SmallDisk(AtomicU64::new(100_000)));
    let place = tempfile::tempdir().unwrap();
    let store = store_in(place.path(), &host).on_disk(disk.clone());
    let root = TestRoot::with_services(|services| services.weights = Arc::new(store));
    let mut ui = open_in(root);

    click(&mut ui, &format!("Download {OPEN}"));
    wait(&mut ui, "the refusal", |ui| ui.mentions("Not downloaded: "));
    let needed = manifest(OPEN).size();
    assert!(ui.mentions(&format!("the disk needs {needed} more bytes")));
    assert!(ui.mentions("Free 200 kB on that disk"));
    assert!(host.requests().is_empty());
    disk.0.store(u64::MAX, Ordering::SeqCst);

    host.script("", [Fault::status(404, [])]);
    click(&mut ui, &format!("Download {OPEN}"));
    wait(&mut ui, "the failure", |ui| ui.mentions("Failed: "));
    assert!(ui.mentions("could not be downloaded: "));
    assert!(ui.mentions("Check your connection"));
    assert!(!ui.mentions("Not downloaded: "), "that was before");

    host.script("", [Fault::Corrupt]);
    click(&mut ui, &format!("Download {OPEN}"));
    wait(&mut ui, "the wrong file", |ui| {
        ui.mentions("is not the file it should be")
    });
    click(&mut ui, &format!("Download again {OPEN}"));
    wait_until_downloaded(&mut ui, OPEN);
}

/// A download is the engine's, and the page only shows it.
#[test]
fn a_download_goes_on_whoever_started_it_and_whether_or_not_it_is_looked_at() {
    let host = host();
    let mut ui = models(&host);
    let shown = "Downloading: 100 kB of 300 kB, 33 %";
    host.script("", [Fault::Pause(100_000, LONG)]);
    let download = Command::DownloadModel {
        endpoint: id(OPEN),
        accept_licences: false,
    };
    ui.root.send(download).unwrap();
    wait(&mut ui, "another client's download", |ui| {
        ui.mentions(shown)
    });
    let still = ui.harness.run_ok().is_some();
    assert!(still, "nothing is painted between two announcements");

    press(&mut ui, Key::Escape);
    assert!(!ui.mentions(shown));
    assert!(matches!(
        status(&ui, OPEN).state,
        ModelState::Downloading { .. }
    ));
    ui.command(Key::Comma);
    wait(&mut ui, "the same download", |ui| ui.mentions(shown));
    ui.click("Providers");
    assert!(!ui.mentions(shown));
    ui.click("Models");
    assert!(ui.mentions(shown));

    click(&mut ui, &format!("Cancel the download of {OPEN}"));
    wait(&mut ui, "the end of it", |ui| {
        ui.mentions("Partly downloaded")
    });
}

/// Another program's download is found by looking, and can't be cancelled
/// from here.
#[test]
fn a_download_of_another_program_is_shown_and_left_alone() {
    let host = host();
    let mut ui = models(&host);
    host.script("", [Fault::Pause(100_000, Duration::from_secs(5))]);
    let other = store_in(ui.root.dir(), &host);
    let pull = std::thread::spawn(move || {
        let mut watch = |_| std::ops::ControlFlow::Continue(());
        other.download(&manifest(OPEN), &mut watch)
    });

    wait(&mut ui, "its download", |ui| {
        ui.mentions("Downloading: 100 kB of 300 kB")
    });
    click(&mut ui, &format!("Cancel the download of {OPEN}"));
    wait(&mut ui, "the refusal", |ui| ui.mentions("Not cancelled: "));
    assert!(ui.mentions("a Run or another program is downloading it. Cancel it there."));

    pull.join().unwrap().unwrap();
    wait_until_downloaded(&mut ui, OPEN);
    assert!(!ui.mentions("Not cancelled: "));
}

#[test]
fn a_version_without_local_models_says_so() {
    let root = TestRoot::with_services(|services| {
        services.weights = studio_core::Services::bare(services.cache_dir.clone()).weights;
    });
    let mut ui = UiHarness::restored_in(root, None);
    ui.command(Key::Comma);
    ui.click("Models");

    ui.wait_until("the answer", |ui| {
        ui.has("This version of Creative Studio has no Models that run on this machine.")
    });
}

#[test]
fn the_keyboard_alone_downloads_cancels_and_deletes_a_model() {
    let host = host();
    let mut ui = models(&host);
    host.script("", [Fault::Pause(100_000, LONG)]);
    let download = format!("Download {OPEN}");
    for _ in 0..10 {
        if focused(&ui, &download) {
            break;
        }
        press(&mut ui, Key::Tab);
    }
    assert!(focused(&ui, &download));

    press(&mut ui, Key::Space);
    wait(&mut ui, "a third", |ui| {
        ui.mentions("Downloading: 100 kB of 300 kB")
    });
    assert!(focused(&ui, &format!("Cancel the download of {OPEN}")));
    press(&mut ui, Key::Space);
    wait(&mut ui, "the end of it", |ui| {
        ui.mentions("Partly downloaded")
    });
    assert!(focused(&ui, &format!("Go on downloading {OPEN}")));
    press(&mut ui, Key::Tab);
    press(&mut ui, Key::Space);
    assert!(focused(&ui, &format!("Keep {OPEN}")));
    press(&mut ui, Key::Tab);
    press(&mut ui, Key::Space);
    wait(&mut ui, "it gone", |ui| ui.has(&download));
    assert_eq!(status(&ui, OPEN).disk_use, 0);
    assert!(focused(&ui, &download));
}

// ---- the page beside a Run ----

/// A Shot with a depth map of an image, made by the Model of the fixture
/// weights.
fn depth_shot(ui: &UiHarness) -> (ProjectId, ShotId) {
    let root = &ui.root;
    let (project, ..) = root.create("Pilot", "");
    let shot = root.create_shot(project, None, "Lighthouse").unwrap();
    let asset = root.import(project, depth_fixture("image.png"));
    let add = |node_type: &str, params: BTreeMap<String, ParamValue>| {
        let added = root.send(Command::AddNode {
            project,
            shot,
            node_type: NodeTypeId::new(node_type),
            params,
        });
        match added {
            Ok(Reply::NodeAdded { node, .. }) => node,
            other => panic!("expected NodeAdded, got {other:?}"),
        }
    };
    let asset = [("asset".to_owned(), ParamValue::Asset(asset))];
    let image = add("asset_source", asset.into());
    let depth = add("depth_map", BTreeMap::new());
    for command in [
        Command::Connect {
            project,
            shot,
            from: PortRef::new(image, "media"),
            to: PortRef::new(depth, "image"),
        },
        Command::SetOutputNode {
            project,
            shot,
            node: depth,
            output: true,
        },
        Command::PinEndpoint {
            project,
            shot,
            node: depth,
            endpoint: Some(id(DEPTH)),
        },
    ] {
        root.send(command).unwrap();
    }
    (project, shot)
}

/// Runs `shot` with `items` agreed to.
fn run(
    ui: &UiHarness,
    (project, shot): (ProjectId, ShotId),
    items: Vec<RunNeed>,
) -> Result<RunId, Error> {
    let started = ui.root.send(Command::Run {
        project,
        shot,
        targets: None,
        acceptance: Some(RunAcceptance {
            items,
            ..RunAcceptance::default()
        }),
    });
    started.map(|reply| match reply {
        Reply::RunStarted { run } => run,
        other => panic!("expected RunStarted, got {other:?}"),
    })
}

/// What a Run needs that asks for nothing but the download of [`DEPTH`].
fn asks_to_download(refused: Result<RunId, Error>) -> Vec<RunNeed> {
    let manifest = manifest(DEPTH);
    let size = manifest.size();
    let Err(Error::AcceptanceRequired { needs, .. }) = refused else {
        panic!("it asks first, but: {refused:?}");
    };
    assert_eq!(needs, [RunNeed::Download { manifest, size }]);
    needs
}

#[test]
fn a_runs_own_download_is_shown_and_deleting_it_makes_the_next_run_ask() {
    let host = host();
    host.script("", [Fault::Pause(10_000, LONG)]);
    let mut ui = models(&host);
    let shot = depth_shot(&ui);
    let needs = asks_to_download(run(&ui, shot, vec![]));

    let begun = run(&ui, shot, needs).unwrap();
    wait(&mut ui, "the Run's download", |ui| {
        ui.mentions("Downloading: 10 kB of")
    });
    click(&mut ui, &format!("Cancel the download of {DEPTH}"));
    wait(&mut ui, "the refusal", |ui| {
        ui.mentions("a Run or another program is downloading it")
    });
    let cancel = Command::CancelRun {
        project: shot.0,
        run: begun,
    };
    ui.root.send(cancel).unwrap();
    wait(&mut ui, "the end of it", |ui| {
        ui.mentions("Partly downloaded: 10 kB")
    });
    assert!(!ui.mentions("Not cancelled"));

    click(&mut ui, &format!("Delete {DEPTH}"));
    click(&mut ui, &format!("Delete {DEPTH} for good"));
    wait(&mut ui, "it gone", |ui| {
        ui.has(&format!("Download {DEPTH}"))
    });
    asks_to_download(run(&ui, shot, vec![]));

    // What the page downloaded, a Run has no need to.
    download(&mut ui, DEPTH);
    run(&ui, shot, vec![]).unwrap();
}

#[test]
fn the_page_and_a_run_ask_for_the_same_licences() {
    let host = host();
    let mut ui = models(&host);
    let store = store_in(ui.root.dir(), &host);
    let gap = || store.consent_gap(&manifest(RESTRICTED));
    assert_eq!(gap().licences, status(&ui, RESTRICTED).licences_to_accept);
    assert_eq!(gap().licences.len(), 1);

    click(&mut ui, &format!("Download {RESTRICTED}"));
    click(&mut ui, &format!("Accept and download {RESTRICTED}"));
    wait_until_downloaded(&mut ui, RESTRICTED);
    assert_eq!(gap().licences, []);
    click(&mut ui, &format!("Delete {RESTRICTED}"));
    click(&mut ui, &format!("Delete {RESTRICTED} for good"));
    wait(&mut ui, "it gone", |ui| {
        ui.has(&format!("Download {RESTRICTED}"))
    });

    assert!(gap().download, "a Run asks before it downloads it again");
    assert_eq!(gap().licences, [], "but not for the licence again");
    assert_eq!(status(&ui, RESTRICTED).licences_to_accept, []);
}

/// On either page, onwards and back.
#[test]
fn the_keyboard_brings_what_it_reaches_into_sight() {
    let mut ui = models(&host());
    ui.harness.set_size(egui::vec2(1280.0, 200.0));
    // The window moves with it.
    ui.settle();
    for (page, last) in [
        ("Models", format!("Download {DEPTH}")),
        ("Providers", "New ElevenLabs key".to_owned()),
    ] {
        ui.click(page);
        ui.wait_until("the page", |ui| ui.has(&last));
        assert!(ui.rect(&last).bottom() > 200.0, "{page} fits");
        for modifiers in [Modifiers::NONE, Modifiers::SHIFT] {
            let mut reached = Vec::new();
            for _ in 0..40 {
                ui.harness.key_press_modifiers(modifiers, Key::Tab);
                ui.settle();
                // It moves there.
                ui.harness.run_steps(8);
                // The bars between the panels have no names.
                let Some((name, at)) = ui.focused() else {
                    continue;
                };
                let screen = ui.harness.ctx.content_rect();
                assert!(screen.contains_rect(at), "{modifiers:?}: {name} at {at:?}");
                reached.push(name);
            }
            assert!(reached.contains(&last), "{modifiers:?}: {reached:?}");
        }
    }
}
