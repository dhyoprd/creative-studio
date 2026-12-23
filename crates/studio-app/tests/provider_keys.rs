//! Ticket #117, API side: setting, clearing and listing Provider Keys, and
//! the engine-level subscription they are announced on, as one walk written
//! against a [`Studio`] and run in process and over JSON-RPC against the real
//! `studio-app --headless`. A last test searches everything the engine says
//! and writes for the key (ADR-0034).

mod common;

use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use common::headless::Headless;
use common::studio::{InProcess, Studio};
use common::{TestRoot, files_under};
use serde_json::json;
use studio_core::api::{Command, ConnectionCommand, ConnectionReply, EngineEvent, Reply, Request};
use studio_core::{
    EditRate, Error, Format, KeySource, KeyStatus, ProviderId, ProviderKey, ProviderStatus,
    Revision,
};

/// Obviously no real key, and long enough not to turn up by chance.
const KEY: &str = "not-a-real-key-fal-4f1c9b";
const NEW_KEY: &str = "not-a-real-key-either-77d2e0";

fn id(provider: &str) -> ProviderId {
    ProviderId(provider.to_owned())
}

fn status(provider: &str, name: &str, key: KeyStatus) -> ProviderStatus {
    ProviderStatus {
        provider: id(provider),
        name: name.to_owned(),
        key,
    }
}

fn set(provider: &str, key: &str) -> Command {
    Command::SetProviderKey {
        provider: id(provider),
        key: ProviderKey::parse(key).unwrap(),
    }
}

fn clear(provider: &str) -> Command {
    Command::ClearProviderKey {
        provider: id(provider),
    }
}

fn list(studio: &mut dyn Studio) -> Vec<ProviderStatus> {
    match studio.request(Request::new(Command::ListProviders)) {
        Ok(Reply::Providers { providers }) => providers,
        other => panic!("expected Providers, got {other:?}"),
    }
}

/// The three Providers of a test build, fal's key standing as `fal`.
fn providers(fal: KeyStatus) -> Vec<ProviderStatus> {
    vec![
        status("fal", "fal", fal),
        status("elevenlabs", "ElevenLabs", KeyStatus::Missing),
        status("test", "test", KeyStatus::NotNeeded),
    ]
}

/// Sets, replaces and clears fal's key, which `source` then holds. No
/// project is open.
fn walk(studio: &mut dyn Studio, source: KeySource) {
    assert_eq!(list(studio), providers(KeyStatus::Missing));
    studio.watch_engine();

    let is_set = KeyStatus::Set { source };
    for (command, key) in [
        (set("fal", KEY), is_set.clone()),
        (set("fal", NEW_KEY), is_set),
        (clear("fal"), KeyStatus::Missing),
    ] {
        let expected = status("fal", "fal", key.clone());
        assert_eq!(
            studio.request(Request::new(command)),
            Ok(Reply::ProviderUpdated {
                status: expected.clone()
            })
        );
        assert_eq!(
            studio.next_engine_event(),
            EngineEvent::ProviderUpdated { status: expected }
        );
        assert_eq!(list(studio), providers(key));
    }

    for command in [set("test", KEY), clear("test")] {
        assert_eq!(
            studio.request(Request::new(command)),
            Err(Error::ProviderTakesNoKey {
                provider: id("test")
            })
        );
    }
    let refused = studio.request(Request::new(set("fal", KEY)).expecting(Revision(1)));
    assert!(
        matches!(refused, Err(Error::InvalidRequest { .. })),
        "it is about no project, so no revision: {refused:?}"
    );
    assert_eq!(list(studio), providers(KeyStatus::Missing));
}

#[test]
fn keys_are_set_and_cleared_in_process() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);

    walk(&mut studio, KeySource::Memory);
}

#[test]
fn keys_are_set_and_cleared_over_json_rpc() {
    let engine = Headless::start();
    let mut client = engine.client();

    let path = engine.keys_file();
    walk(&mut client, KeySource::File { path });
}

#[test]
fn a_headless_engine_keeps_a_key_across_a_restart() {
    let engine = Headless::start();
    engine
        .client()
        .request(Request::new(set("fal", KEY)))
        .unwrap();

    let engine = Headless::start_in(engine.stop());

    let listed = list(&mut engine.client());
    assert!(
        matches!(&listed[0].key, KeyStatus::Set { source: KeySource::File { path } }
            if path.file_name() == engine.keys_file().file_name()),
        "{listed:?}"
    );
}

#[test]
fn a_variable_in_the_engines_environment_wins_and_refuses_a_change() {
    let engine = Headless::start_as(tempfile::tempdir().unwrap(), |process| {
        process.env("FAL_KEY", KEY);
    });
    let mut client = engine.client();

    let source = KeySource::Environment {
        variable: "FAL_KEY".to_owned(),
    };
    assert_eq!(list(&mut client), providers(KeyStatus::Set { source }));
    for command in [set("fal", NEW_KEY), clear("fal")] {
        let refused = client.request(Request::new(command)).unwrap_err();
        assert_eq!(
            refused,
            Error::ProviderKeyOverridden {
                provider: id("fal"),
                variable: "FAL_KEY".to_owned(),
            }
        );
        assert!(refused.to_string().contains("FAL_KEY"), "{refused}");
    }
    assert!(!engine.keys_file().exists());
}

#[test]
fn only_connections_that_ask_are_sent_engine_events() {
    let engine = Headless::start();
    let mut asked = engine.client();
    let mut stopped = engine.client();
    let mut never_asked = engine.client();
    asked.watch_engine();
    stopped.watch_engine();
    assert_eq!(
        stopped.connection(ConnectionCommand::UnsubscribeEngine),
        Ok(ConnectionReply::EngineUnsubscribed)
    );

    never_asked.request(Request::new(set("fal", KEY))).unwrap();

    let EngineEvent::ProviderUpdated { status } = asked.next_engine_event();
    assert_eq!(status.provider, id("fal"));
    // The event was published before the setter's reply, so by the reply to
    // a later request it would have arrived.
    list(&mut stopped);
    list(&mut never_asked);
    assert_eq!(stopped.queued_notifications(), 0);
    assert_eq!(never_asked.queued_notifications(), 0);
}

/// Requests that hold a key but can't be read, or are refused.
fn unreadable_requests() -> Vec<serde_json::Value> {
    vec![
        json!({ "method": "set_provider_key", "params": KEY }),
        json!({ "method": "set_provider_key", "params": [KEY] }),
        json!({ "method": "set_provider_key", "params": { "key": KEY } }),
        json!({ "method": "set_provider_key", "params": { "provider": [KEY], "key": KEY } }),
        json!({ "method": "set_provider_key", "params": { "provider": "fal", "key": [KEY] } }),
        json!({
            "method": "set_provider_key",
            "params": { "provider": "fal", "key": format!("{KEY} {KEY}") }
        }),
        json!({ "method": "set_provider_key", "expect_revision": KEY,
            "params": { "provider": "fal", "key": KEY } }),
        json!({ "method": "set_provider_key",
            "params": { "provider": "test", "key": KEY } }),
    ]
}

#[test]
fn a_request_that_cannot_be_read_is_refused_without_quoting_the_key() {
    let engine = Headless::start();
    let mut client = engine.client();

    for request in unreadable_requests() {
        let refused = client.call(request.clone()).unwrap_err();
        assert!(refused.data.is_some(), "a typed error for {request}");
    }

    assert_eq!(leaks(client.transcript().as_bytes()), None);
    assert_eq!(list(&mut client), providers(KeyStatus::Missing));
}

/// The test key found in `bytes`, if there is one.
fn leaks(bytes: &[u8]) -> Option<&'static str> {
    [KEY, NEW_KEY].into_iter().find(|key| {
        bytes
            .windows(key.len())
            .any(|window| window == key.as_bytes())
    })
}

fn assert_no_file_leaks(dir: &Path, except: Option<&Path>) {
    let files = files_under(dir);
    assert!(!files.is_empty(), "nothing in {}", dir.display());
    for file in files {
        if Some(file.as_path()) != except {
            let leaked = leaks(&std::fs::read(&file).unwrap());
            assert_eq!(leaked, None, "in {}", file.display());
        }
    }
}

/// Uses the engine while keys are set, replaced, cleared and refused, with a
/// project open meanwhile. Returns every reply, error and event.
fn use_with_keys(studio: &mut dyn Studio, bundles: &Path) -> String {
    let mut heard = String::new();
    let mut tell = |studio: &mut dyn Studio, command: Command| {
        let reply = studio.request(Request::new(command));
        heard.push_str(&format!("{reply:?}\n"));
        match &reply {
            Ok(reply) => heard.push_str(&serde_json::to_string(reply).unwrap()),
            Err(error) => heard.push_str(&format!("{error}\n")),
        }
        reply
    };
    studio.watch_engine();
    tell(studio, set("fal", KEY)).unwrap();
    tell(studio, set("elevenlabs", NEW_KEY)).unwrap();
    let created = tell(
        studio,
        Command::CreateProject {
            path: bundles.to_owned(),
            name: "secrecy".to_owned(),
            script: "Open on a lighthouse.".to_owned(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(1080, 1920).unwrap(),
        },
    );
    let Ok(Reply::Opened { project, .. }) = created else {
        panic!("expected Opened, got {created:?}");
    };
    studio.watch(project);
    for command in [
        Command::SetScript {
            project,
            script: "Cut to the keeper.".to_owned(),
        },
        set("fal", NEW_KEY),
        Command::ListProviders,
        Command::ListNodeTypes,
        Command::Undo { project },
        Command::Snapshot { project },
        clear("fal"),
        set("fal", KEY),
        Command::CloseProject { project },
    ] {
        tell(studio, command).unwrap();
    }
    tell(studio, set("test", KEY)).unwrap_err();
    for _ in 0..2 {
        heard.push_str(&format!("{:?}\n", studio.next_event()));
    }
    for _ in 0..5 {
        heard.push_str(&format!("{:?}\n", studio.next_engine_event()));
    }
    heard
}

#[test]
fn no_reply_event_log_line_or_project_file_of_a_headless_engine_holds_a_key() {
    let logs = tempfile::tempdir().unwrap();
    let log = logs.path().join("stderr.log");
    let engine = Headless::start_as(tempfile::tempdir().unwrap(), |process| {
        process.stderr(File::create(&log).unwrap());
    });
    let mut client = engine.client();

    let heard = use_with_keys(&mut client, &engine.bundles());
    for request in unreadable_requests() {
        client.call(request).unwrap_err();
    }

    assert!(heard.contains("ProviderUpdated"));
    assert_eq!(leaks(heard.as_bytes()), None);
    assert!(client.transcript().contains("provider_updated"));
    assert_eq!(leaks(client.transcript().as_bytes()), None);
    let logged = std::fs::read(&log).unwrap();
    assert!(!logged.is_empty(), "the engine logged nothing");
    assert_eq!(leaks(&logged), None);
    // The one file that may hold a key does, so the search can find one.
    let keys_file = engine.keys_file();
    assert!(leaks(&std::fs::read(&keys_file).unwrap()).is_some());
    assert_no_file_leaks(engine.dir(), Some(&keys_file));
}

/// Everything logged at any level in this process.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn no_reply_event_log_line_or_project_file_in_process_holds_a_key() {
    let log = Log::default();
    let writer = log.clone();
    // Other tests of this file may log to it too, which only widens the search.
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .init();
    tracing::trace!("the log is kept");
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);

    let heard = use_with_keys(&mut studio, root.bundles());

    assert!(heard.contains("ProviderUpdated"));
    assert_eq!(leaks(heard.as_bytes()), None);
    let logged = log.0.lock().unwrap().clone();
    assert!(!logged.is_empty(), "nothing was logged");
    assert_eq!(leaks(&logged), None);
    assert_no_file_leaks(root.bundles(), None);
}
