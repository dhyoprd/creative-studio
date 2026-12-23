//! Ticket #117, API side: setting, clearing and listing Provider Keys, and
//! the engine-level subscription they are announced on, as one walk written
//! against a [`Studio`] and run in process and over JSON-RPC against the real
//! `studio-app --headless`. A last test searches everything the headless
//! engine says and writes for the key (ADR-0034); `provider_key_secrecy` does
//! the same in process.

mod common;

use std::fs::File;

use common::TestRoot;
use common::headless::Headless;
use common::secrecy::{KEY, NEW_KEY, assert_no_file_leaks, clear, id, leaks, set, use_with_keys};
use common::studio::{InProcess, Studio};
use serde_json::json;
use studio_core::api::{Command, ConnectionCommand, ConnectionReply, EngineEvent, Reply, Request};
use studio_core::{Error, KeySource, KeyStatus, ProviderStatus, Revision};

fn status(provider: &str, name: &str, key: KeyStatus) -> ProviderStatus {
    ProviderStatus {
        provider: id(provider),
        name: name.to_owned(),
        key,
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

#[test]
fn no_reply_event_log_line_or_project_file_of_a_headless_engine_holds_a_key() {
    let logs = tempfile::tempdir().unwrap();
    let log = logs.path().join("stderr.log");
    let engine = Headless::start_as(tempfile::tempdir().unwrap(), |process| {
        // Asking for more must not get the frames that bring a key logged.
        process
            .env("RUST_LOG", "trace")
            .stderr(File::create(&log).unwrap());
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
