//! Tickets #55, #86, #137, #212, #283 and #347: the acceptance scenario of M1 to M6,
//! written once in `common::scenario` and, for each later milestone, in a
//! module such as `common::m6_scenario`, against a transport-agnostic client.
//! It is run twice: in process through the test composition root, and over
//! JSON-RPC 2.0 on WebSocket against the real `studio-app --headless` binary. It
//! needs no Provider Key, no internet, no sound device and no hardware GPU.
//!
//! Everything the engine then said, logged and wrote is searched for the test
//! Provider Keys (ADR-0034), for what a Provider calls the accounts behind them
//! (ADR-0027), and for a Face Embedding (ADR-0022). The log of an engine in this
//! process is this whole process's. `tungstenite`'s records are left out of it: they are of
//! the other test's client, which logs what it sends, the key included.

mod common;

use std::fs::File;
use std::path::PathBuf;

use common::faces::{assert_no_file_holds, holds_any, traces};
use common::headless::Headless;
use common::m3_scenario::Setup;
use common::scenario::{self, JOB_LATENCY};
use common::secrecy::{Log, assert_no_file_leaks, leaks};
use common::studio::{InProcess, Studio};
use common::{TestRoot, files_under, m3_scenario, m4_scenario, m5_scenario, m6_scenario};
use studio_app::AppConfig;

/// An engine in this process.
struct Here {
    /// None only while one engine gives way to the next.
    root: Option<TestRoot>,
}

impl Here {
    fn root(&self) -> &TestRoot {
        self.root.as_ref().expect("an engine runs")
    }
}

impl m3_scenario::Stage for Here {
    fn client(&self) -> Box<dyn Studio> {
        Box::new(InProcess::new(&self.root().engine))
    }

    fn bundles(&self) -> PathBuf {
        self.root().bundles().to_owned()
    }

    fn restart(&mut self, setup: Setup) {
        let configure = |config: &mut AppConfig| {
            config.providers.loopback_port = Some(setup.vendor);
            config.providers.test_provider.metered = true;
            config.providers.test_provider.faces = setup.faces;
            config.providers.test_z_image = setup.z_image;
        };
        let root = self.root.take().expect("an engine runs");
        self.root = Some(root.restart_with(configure));
    }
}

/// The real headless engine.
struct Apart {
    /// None only while one engine gives way to the next.
    engine: Option<Headless>,
}

/// The file in its folder that a headless engine's log goes to.
const LOG: &str = "engine.log";

impl Apart {
    fn engine(&self) -> &Headless {
        self.engine.as_ref().expect("an engine runs")
    }
}

impl m3_scenario::Stage for Apart {
    fn client(&self) -> Box<dyn Studio> {
        Box::new(self.engine().client())
    }

    fn bundles(&self) -> PathBuf {
        self.engine().bundles()
    }

    fn restart(&mut self, setup: Setup) {
        let dir = self.engine.take().expect("an engine runs").stop();
        let log = dir.path().join(LOG);
        let log = File::options().create(true).append(true).open(log);
        self.engine = Some(Headless::start_as(dir, |process| {
            process
                .args(["--test-loopback-port", &setup.vendor.to_string()])
                .args(["--test-provider-metered", "--allow-model-downloads"])
                .args(setup.z_image.then_some("--test-z-image"))
                .args(setup.faces.then_some("--test-provider-faces"))
                .stderr(log.expect("a file for the log"));
        }));
    }
}

#[test]
fn the_acceptance_scenario_passes_in_process() {
    let vendor = m3_scenario::vendor();
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.latency = JOB_LATENCY;
        config.providers.loopback_port = Some(vendor.port());
    });
    let out = tempfile::tempdir().unwrap();
    let mut studio = InProcess::new(&root.engine);

    let outcome = scenario::run(&mut studio, root.bundles(), &out.path().join("m1.webm"));

    assert!(outcome.bundle.starts_with(root.bundles()));

    drop(studio);
    // No key was set until here.
    let log = Log::keep();
    let mut stage = Here { root: Some(root) };
    let mut heard = m3_scenario::run(&mut stage, &vendor);
    let fal = m4_scenario::vendor();
    heard += &m4_scenario::run(&mut stage, &fal);
    let server = m5_scenario::server();
    heard += &m5_scenario::run(&mut stage, &server);
    let stand_in = m6_scenario::stand_in();
    heard += &m6_scenario::run(&mut stage, &stand_in);

    let folders = stage.root.unwrap().stop();
    let logged = log.bytes();
    let text = String::from_utf8_lossy(&logged);
    let connections: Vec<_> = (text.lines())
        .filter(|line| line.contains("connecting to "))
        .collect();
    assert!(!connections.is_empty(), "the HTTP client's log is here too");
    let servers = [
        vendor.port(),
        fal.server.port(),
        server.port(),
        stand_in.server.port(),
    ];
    let to_servers = servers.map(|port| format!("connecting to 127.0.0.1:{port}"));
    for connection in connections {
        let is_known = to_servers.iter().any(|to| connection.contains(to));
        assert!(is_known, "{connection}");
    }
    assert_eq!(leaks(&logged), None, "in the log");
    assert_eq!(leaks(heard.as_bytes()), None, "in a reply or event");
    let faces = traces(&m4_scenario::PEOPLE);
    assert!(!holds_any(&logged, &faces), "in the log");
    assert!(!holds_any(heard.as_bytes(), &faces), "in a reply or event");
    for folder in &folders {
        assert_no_file_leaks(folder.path(), None);
        assert_no_file_holds(folder.path(), &faces);
    }
    assert!(
        (folders.iter()).any(|folder| holds(folder.path().to_owned(), "fal-links.json")),
        "the links to files on fal were searched"
    );
}

#[test]
fn the_acceptance_scenario_passes_over_json_rpc_against_the_headless_binary() {
    let vendor = m3_scenario::vendor();
    let port = vendor.port().to_string();
    let latency = JOB_LATENCY.as_millis().to_string();
    let engine = Headless::start_with(
        tempfile::tempdir().unwrap(),
        &[
            "--test-provider-latency-ms",
            &latency,
            "--test-loopback-port",
            &port,
        ],
    );
    let out = tempfile::tempdir().unwrap();
    let mut client = engine.client();

    let outcome = scenario::run(&mut client, &engine.bundles(), &out.path().join("m1.webm"));

    assert!(outcome.bundle.starts_with(engine.bundles()));

    drop(client);
    let mut stage = Apart {
        engine: Some(engine),
    };
    let mut heard = m3_scenario::run(&mut stage, &vendor);
    heard += &m4_scenario::run(&mut stage, &m4_scenario::vendor());
    heard += &m5_scenario::run(&mut stage, &m5_scenario::server());
    heard += &m6_scenario::run(&mut stage, &m6_scenario::stand_in());

    let engine = stage.engine.unwrap();
    // The one place where the key belongs.
    let keys = engine.keys_file();
    let dir = engine.stop();
    assert!(leaks(&std::fs::read(&keys).unwrap()).is_some());
    assert_eq!(leaks(heard.as_bytes()), None, "in a reply or event");
    let log = std::fs::read_to_string(dir.path().join(LOG)).unwrap();
    assert!(log.contains("libav loaded"), "the engine's log: {log}");
    assert_no_file_leaks(dir.path(), Some(&keys));
    // The engine's log is one of the files.
    let faces = traces(&m4_scenario::PEOPLE);
    assert!(!holds_any(heard.as_bytes(), &faces), "in a reply or event");
    assert_no_file_holds(dir.path(), &faces);
    assert!(holds(dir.path().to_owned(), "fal-links.json"));
}

/// Whether there is a file called `name` anywhere in `folder`.
fn holds(folder: PathBuf, name: &str) -> bool {
    files_under(&folder).iter().any(|file| file.ends_with(name))
}
