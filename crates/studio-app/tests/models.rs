//! Ticket #124, API side: listing, downloading, verifying and deleting the
//! weights of local Models, as walks written against a [`Studio`] and run in
//! process and over JSON-RPC against the real `studio-app --headless`, and
//! the `studio-app models` commands beside such an engine. A server on this
//! machine stands in for the weights' source. The store's own contract is in
//! `studio-ml`'s `weight_store` tests.

mod common;

use std::path::Path;
use std::process::{Child, Command as Process, Output, Stdio};
use std::time::{Duration, Instant};

use common::TestRoot;
use common::headless::Headless;
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, EngineEvent, Reply, Request};
use studio_core::{
    CancelSignal, EndpointId, Error, ModelState, ModelStatus, WeightFailure, WeightManifest,
};
use studio_ml::ProvidersConfig;
use studio_ml::loopback::{Fault, Loopback};
use studio_ml::weights::fixtures::{self, OPEN, RESTRICTED};
use studio_ml::weights::{Lease, Store, StoreConfig, catalog};

fn id(endpoint: &str) -> EndpointId {
    EndpointId(endpoint.to_owned())
}

fn manifest(endpoint: &str) -> WeightManifest {
    let mut all = fixtures::manifests().into_iter();
    all.find(|manifest| manifest.endpoint == id(endpoint))
        .expect("a fixture")
}

fn host() -> Loopback {
    Loopback::replay([fixtures::host()])
}

fn download(endpoint: &str, accept_licences: bool) -> Command {
    Command::DownloadModel {
        endpoint: id(endpoint),
        accept_licences,
    }
}

fn verify(endpoint: &str) -> Command {
    Command::VerifyModel {
        endpoint: id(endpoint),
    }
}

fn delete(endpoint: &str) -> Command {
    Command::DeleteModel {
        endpoint: id(endpoint),
    }
}

fn cancel(endpoint: &str) -> Command {
    Command::CancelModelDownload {
        endpoint: id(endpoint),
    }
}

fn send(studio: &mut dyn Studio, command: Command) -> Result<Reply, Error> {
    studio.request(Request::new(command))
}

/// Sends `command`, which must be answered with how the Model stands.
fn updated(studio: &mut dyn Studio, command: Command) -> ModelStatus {
    match send(studio, command) {
        Ok(Reply::ModelUpdated { status }) => status,
        other => panic!("expected ModelUpdated, got {other:?}"),
    }
}

fn listed(studio: &mut dyn Studio, endpoint: &str) -> ModelStatus {
    let models = match send(studio, Command::ListModels) {
        Ok(Reply::Models { models }) => models,
        other => panic!("expected Models, got {other:?}"),
    };
    // The fixtures and the Models users get.
    assert_eq!(models.len(), catalog().len());
    let mut models = models.into_iter();
    models
        .find(|status| status.manifest.endpoint == id(endpoint))
        .expect("the Model")
}

/// The updates about `endpoint` until nothing is done with it any more.
fn until_done(studio: &mut dyn Studio, endpoint: &str) -> Vec<ModelStatus> {
    let mut heard = Vec::new();
    loop {
        let EngineEvent::ModelUpdated { status } = studio.next_engine_event() else {
            continue;
        };
        assert_eq!(status.manifest.endpoint, id(endpoint));
        let done = matches!(
            status.state,
            ModelState::Downloaded | ModelState::NotDownloaded
        );
        heard.push(status);
        if done {
            return heard;
        }
    }
}

/// Uses both fixtures in every way. `host` is their source.
fn walk(studio: &mut dyn Studio, host: &Loopback) {
    studio.watch_engine();
    for endpoint in [OPEN, RESTRICTED] {
        let status = listed(studio, endpoint);
        assert_eq!(status.manifest, manifest(endpoint));
        assert_eq!(status.state, ModelState::NotDownloaded);
        assert_eq!((status.disk_use, status.in_use), (0, false));
    }
    let size = manifest(OPEN).size();

    // A download is cancelled, carries on and is announced as it goes.
    host.script("", [Fault::Pause(100_000, Duration::from_secs(60))]);
    let begun = updated(studio, download(OPEN, false));
    assert!(matches!(begun.state, ModelState::Downloading { total, .. } if total == size));
    assert_eq!(
        send(studio, verify(OPEN)),
        Err(Error::ModelBusy { endpoint: id(OPEN) })
    );
    assert_eq!(
        send(studio, delete(OPEN)),
        Err(Error::ModelBusy { endpoint: id(OPEN) })
    );
    loop {
        let EngineEvent::ModelUpdated { status } = studio.next_engine_event() else {
            continue;
        };
        if matches!(
            status.state,
            ModelState::Downloading {
                received: 100_000,
                ..
            }
        ) {
            break;
        }
    }
    assert_eq!(
        send(studio, cancel(OPEN)),
        Ok(Reply::ModelDownloadCancelRequested { endpoint: id(OPEN) })
    );
    let heard = until_done(studio, OPEN);
    let last = heard.last().unwrap();
    assert_eq!(
        (last.state, last.disk_use, &last.last_failure),
        (ModelState::NotDownloaded, 100_000, &None)
    );
    assert_eq!(
        send(studio, cancel(OPEN)),
        Err(Error::ModelDownloadNotRunning { endpoint: id(OPEN) })
    );
    updated(studio, download(OPEN, false));
    let heard = until_done(studio, OPEN);
    assert_eq!(heard.last().unwrap().state, ModelState::Downloaded);
    assert_eq!(heard.last().unwrap().disk_use, size);
    assert_eq!(&listed(studio, OPEN), heard.last().unwrap());
    let ranges = host.requests();
    assert_eq!(
        ranges.last().unwrap().header("range"),
        Some("bytes=100000-")
    );

    // What is not permissive is accepted once, for good.
    let licences = vec![manifest(RESTRICTED).files[0].licence.clone()];
    assert_eq!(listed(studio, RESTRICTED).licences_to_accept, licences);
    let refused = Error::LicenceNotAccepted {
        endpoint: id(RESTRICTED),
        licences,
    };
    assert_eq!(send(studio, download(RESTRICTED, false)), Err(refused));
    let begun = updated(studio, download(RESTRICTED, true));
    assert_eq!(begun.licences_to_accept, []);
    let heard = until_done(studio, RESTRICTED);
    assert_eq!(heard.last().unwrap().state, ModelState::Downloaded);

    let begun = updated(studio, verify(RESTRICTED));
    assert!(matches!(
        begun.state,
        ModelState::Verifying { .. } | ModelState::Downloaded
    ));
    let heard = until_done(studio, RESTRICTED);
    assert!(matches!(heard[0].state, ModelState::Verifying { .. }));
    assert_eq!(heard.last().unwrap().state, ModelState::Downloaded);

    let deleted = updated(studio, delete(RESTRICTED));
    assert_eq!(
        (deleted.state, deleted.disk_use),
        (ModelState::NotDownloaded, 0)
    );
    assert_eq!(until_done(studio, RESTRICTED), [deleted]);
    assert_eq!(
        send(studio, verify(RESTRICTED)),
        Err(Error::ModelNotDownloaded {
            endpoint: id(RESTRICTED)
        })
    );

    // A failure stays in the Model's status until it is tried again.
    host.script("identity.onnx", [Fault::Corrupt]);
    updated(studio, download(RESTRICTED, false));
    let failed = until_done(studio, RESTRICTED).pop().unwrap();
    let Some(WeightFailure::HashMismatch {
        expected, actual, ..
    }) = &failed.last_failure
    else {
        panic!("expected HashMismatch, got {failed:?}");
    };
    assert_eq!(*expected, manifest(RESTRICTED).files[0].sha256);
    assert_ne!(actual, expected);
    assert_eq!(listed(studio, RESTRICTED), failed);
    updated(studio, download(RESTRICTED, false));
    let retried = until_done(studio, RESTRICTED).pop().unwrap();
    assert_eq!(
        (retried.state, retried.last_failure),
        (ModelState::Downloaded, None)
    );

    for command in [download, |id: &str, _| delete(id), |id: &str, _| verify(id)] {
        assert_eq!(
            send(studio, command("test/none", false)),
            Err(Error::ModelNotFound {
                endpoint: id("test/none")
            })
        );
    }
}

#[test]
fn models_are_downloaded_verified_and_deleted_in_process() {
    let host = host();
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(host.port()));

    walk(&mut InProcess::new(&root.engine), &host);
}

/// A headless engine whose weights come from `host`.
fn headless(host: &Loopback) -> Headless {
    let port = host.port().to_string();
    let dir = tempfile::tempdir().unwrap();
    Headless::start_with(dir, &["--test-loopback-port", &port])
}

#[test]
fn models_are_downloaded_verified_and_deleted_over_json_rpc() {
    let host = host();
    let engine = headless(&host);

    walk(&mut engine.client(), &host);
}

/// Another engine's store on the weights in `dir`.
fn store_in(dir: &Path, host: &Loopback) -> Store {
    let config = StoreConfig {
        dir: dir.join("models"),
        licences_file: dir.join("accepted-licences.json"),
        jobs_download: false,
    };
    let providers = ProvidersConfig {
        loopback_port: Some(host.port()),
        ..ProvidersConfig::default()
    };
    Store::new(config, catalog(), &providers)
}

/// Holds the weights of [`OPEN`] in `dir` as a Job does.
fn lease(dir: &Path, host: &Loopback) -> Lease {
    let store = store_in(dir, host);
    store
        .open(&manifest(OPEN), &CancelSignal::default())
        .unwrap()
}

/// `dir` is where `studio` keeps its weights.
fn use_blocks_deletion(studio: &mut dyn Studio, dir: &Path, host: &Loopback) {
    studio.watch_engine();
    updated(studio, download(OPEN, false));
    until_done(studio, OPEN);
    let job = lease(dir, host);

    assert!(listed(studio, OPEN).in_use);
    for command in [delete(OPEN), verify(OPEN)] {
        let in_use = Err(Error::ModelInUse { endpoint: id(OPEN) });
        assert_eq!(send(studio, command), in_use);
    }
    let path = job.path("noise.safetensors");
    assert_eq!(
        std::fs::read(path).unwrap(),
        fixtures::bytes("noise.safetensors")
    );

    drop(job);
    assert!(!listed(studio, OPEN).in_use);
    updated(studio, delete(OPEN));
}

#[test]
fn a_model_another_engine_uses_cannot_be_deleted() {
    let host = host();
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(host.port()));
    use_blocks_deletion(&mut InProcess::new(&root.engine), root.dir(), &host);

    let engine = headless(&host);
    use_blocks_deletion(&mut engine.client(), engine.dir(), &host);
}

/// `studio-app models <args>` on the weights in `dir`.
fn models(dir: &Path, host: &Loopback, args: &[&str]) -> Process {
    let mut process = Process::new(env!("CARGO_BIN_EXE_studio-app"));
    process
        .arg("models")
        .args(args)
        .arg("--models-dir")
        .arg(dir.join("models"))
        .arg("--licenses-file")
        .arg(dir.join("accepted-licences.json"))
        .args(["--test-loopback-port", &host.port().to_string()])
        .stdin(Stdio::null());
    process
}

/// Its stdout, which it must exit with `code` after, and its stderr.
fn ran(dir: &Path, host: &Loopback, args: &[&str], code: i32) -> (String, String) {
    let Output {
        status,
        stdout,
        stderr,
    } = models(dir, host, args).output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    let (stdout, stderr) = (text(stdout), text(stderr));
    assert_eq!(status.code(), Some(code), "{args:?}: {stdout}{stderr}");
    (stdout, stderr)
}

#[test]
fn the_command_line_manages_models_without_a_server() {
    let host = host();
    let place = tempfile::tempdir().unwrap();
    let dir = place.path();
    let run = |args: &[&str], code| ran(dir, &host, args, code);
    let row = |endpoint: &str| {
        let (listed, _) = run(&["list"], 0);
        let mut rows = listed.lines();
        let row = rows
            .find(|row| row.starts_with(endpoint))
            .unwrap_or_else(|| panic!("no {endpoint} in {listed}"));
        row.split_whitespace().collect::<Vec<_>>().join(" ")
    };

    assert!(row(OPEN).contains("not downloaded"));
    assert!(row(RESTRICTED).contains("test-research-only (not accepted)"));

    let (stdout, stderr) = run(&["pull", OPEN], 0);
    assert_eq!(stdout, format!("{OPEN} is downloaded\n"));
    assert!(stderr.contains(&format!("downloading {OPEN}: 0 % of 300 kB\n")));
    assert!(!stderr.contains('\r'), "{stderr:?}");
    assert!(row(OPEN).ends_with(" downloaded 300 kB 300 kB Apache-2.0"));

    let (stdout, stderr) = run(&["pull", RESTRICTED], 4);
    assert_eq!(stdout, "");
    assert!(
        stderr.contains("https://weights.example/licence"),
        "{stderr}"
    );
    assert!(stderr.contains("--accept-license"), "{stderr}");
    run(&["pull", RESTRICTED, "--accept-license"], 0);
    assert!(!row(RESTRICTED).contains("not accepted"));

    let (stdout, _) = run(&["verify"], 0);
    assert_eq!(stdout, format!("{OPEN} is sound\n{RESTRICTED} is sound\n"));
    let file = &manifest(OPEN).files[0];
    damage(&dir.join(format!("models/files/{}", file.sha256)));
    let (stdout, stderr) = run(&["verify"], 6);
    assert_eq!(stdout, format!("{RESTRICTED} is sound\n"));
    assert!(stderr.contains(&file.sha256.to_string()), "{stderr}");
    run(&["verify", OPEN], 3);

    let (stdout, _) = run(&["rm", RESTRICTED], 0);
    assert!(stdout.contains("is deleted"), "{stdout}");
    let (stdout, _) = run(&["rm", RESTRICTED], 0);
    assert!(stdout.contains("was not downloaded"), "{stdout}");
    run(&["pull", RESTRICTED], 0);

    host.script("", [Fault::Corrupt]);
    run(&["pull", OPEN], 6);
    host.script("", [Fault::status(404, [])]);
    let (_, stderr) = run(&["pull", OPEN], 1);
    assert!(stderr.contains("404"), "{stderr}");
    run(&["pull", "test/none"], 3);
    run(&["pull"], 2);
    let (help, _) = run(&["--help"], 0);
    assert!(help.contains("Exit codes"), "{help}");
}

/// Changes a byte of the read-only file at `path`.
fn damage(path: &Path) {
    let mut bytes = std::fs::read(path).unwrap();
    bytes[100_000] ^= 1;
    // Its folder can still be written, so it is replaced.
    let copy = path.with_extension("copy");
    std::fs::write(&copy, &bytes).unwrap();
    #[cfg(windows)]
    {
        let mut permissions = path.metadata().unwrap().permissions();
        #[expect(
            clippy::permissions_set_readonly_false,
            reason = "it is about Unix, where this makes a file writable for all"
        )]
        permissions.set_readonly(false);
        std::fs::set_permissions(path, permissions).unwrap();
    }
    std::fs::rename(copy, path).unwrap();
}

#[test]
fn the_command_line_shares_its_weights_with_a_running_engine() {
    let host = host();
    let engine = headless(&host);
    let mut client = engine.client();
    let dir = engine.dir();

    ran(dir, &host, &["pull", OPEN], 0);
    assert_eq!(listed(&mut client, OPEN).state, ModelState::Downloaded);
    let job = lease(dir, &host);
    let (listed, _) = ran(dir, &host, &["list"], 0);
    assert!(listed.contains("in use"), "{listed}");
    ran(dir, &host, &["rm", OPEN], 5);
    drop(job);
    ran(dir, &host, &["rm", OPEN], 0);
    assert_eq!(
        self::listed(&mut client, OPEN).state,
        ModelState::NotDownloaded
    );
}

/// Kills the process when dropped, so a failing test leaves none.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The operating system releases what a process held, so whoever waits for
/// its download carries on with what it had.
#[test]
fn an_engine_carries_on_with_the_download_of_a_process_that_was_killed() {
    let host = host();
    let engine = headless(&host);
    let mut client = engine.client();
    client.watch_engine();
    host.script("", [Fault::Pause(100_000, Duration::from_secs(60))]);
    let pull = models(engine.dir(), &host, &["pull", OPEN])
        .spawn()
        .unwrap();
    let pull = Running(pull);
    let hash = manifest(OPEN).files[0].sha256;
    let partial = engine.dir().join(format!("models/partial/{hash}.part"));
    let began = Instant::now();
    while partial.metadata().map_or(0, |file| file.len()) < 100_000 {
        assert!(began.elapsed() < Duration::from_secs(30), "it never began");
        std::thread::sleep(Duration::from_millis(10));
    }

    let waiting = updated(&mut client, download(OPEN, false));
    assert!(
        matches!(
            waiting.state,
            ModelState::Downloading {
                received: 100_000,
                ..
            }
        ),
        "{waiting:?}"
    );
    assert_eq!(host.requests().len(), 1, "it waits for the other");
    drop(pull);

    let done = until_done(&mut client, OPEN).pop().unwrap();
    assert_eq!(done.state, ModelState::Downloaded);
    let requests = host.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].header("range"), Some("bytes=100000-"));
}
