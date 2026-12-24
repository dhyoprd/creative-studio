//! Tickets #117 and #118, API side: setting, clearing, listing and checking
//! Provider Keys, and the engine-level subscription they are announced on, as
//! walks written against a [`Studio`] and run in process and over JSON-RPC
//! against the real `studio-app --headless`. A server on this machine stands
//! in for the Providers. A last test searches everything the headless
//! engine says and writes for the key (ADR-0034); `provider_key_secrecy` does
//! the same in process.

mod common;

use std::fs::File;

use common::TestRoot;
use common::headless::Headless;
use common::secrecy::{
    KEY, NEW_KEY, assert_no_file_leaks, check, clear, id, leaks, set, use_with_keys, vendors,
};
use common::studio::{InProcess, Studio};
use serde_json::json;
use studio_core::api::{Command, ConnectionCommand, ConnectionReply, EngineEvent, Reply, Request};
use studio_core::{Error, JobLimit, KeyCheck, KeySource, KeyStatus, ProviderStatus, Revision};
use studio_ml::loopback::{Fault, Loopback, Recording};

fn status(provider: &str, name: &str, key: KeyStatus) -> ProviderStatus {
    ProviderStatus {
        provider: id(provider),
        name: name.to_owned(),
        key,
        // What each lets its smallest accounts do.
        job_limit: match provider {
            "fal" => Some(2),
            "elevenlabs" => Some(3),
            _ => None,
        }
        .map(|max| JobLimit { max, chosen: false }),
    }
}

fn set_in(source: KeySource, last_check: Option<KeyCheck>) -> KeyStatus {
    KeyStatus::Set { source, last_check }
}

fn list(studio: &mut dyn Studio) -> Vec<ProviderStatus> {
    match studio.request(Request::new(Command::ListProviders)) {
        Ok(Reply::Providers { providers }) => providers,
        other => panic!("expected Providers, got {other:?}"),
    }
}

/// The four Providers of a test build, fal's key standing as `fal`.
fn providers(fal: KeyStatus) -> Vec<ProviderStatus> {
    vec![
        status("fal", "fal", fal),
        status("elevenlabs", "ElevenLabs", KeyStatus::Missing),
        status("test", "test", KeyStatus::NotNeeded),
        status("local", "local", KeyStatus::NotNeeded),
    ]
}

/// Sets, replaces and clears fal's key, which `source` then holds. No
/// project is open.
fn walk(studio: &mut dyn Studio, source: KeySource) {
    assert_eq!(list(studio), providers(KeyStatus::Missing));
    studio.watch_engine();

    let is_set = set_in(source, None);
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

/// Lets fal run five Jobs at once, and hears of it.
fn five_jobs_at_fal(studio: &mut dyn Studio) {
    studio.watch_engine();
    let limit = |provider, max| Command::SetProviderJobLimit {
        provider: id(provider),
        max: Some(max),
    };
    let expected = ProviderStatus {
        job_limit: Some(JobLimit {
            max: 5,
            chosen: true,
        }),
        ..status("fal", "fal", KeyStatus::Missing)
    };

    let reply = studio.request(Request::new(limit("fal", 5)));

    let status = expected.clone();
    assert_eq!(reply, Ok(Reply::ProviderUpdated { status }));
    let status = expected.clone();
    assert_eq!(
        studio.next_engine_event(),
        EngineEvent::ProviderUpdated { status }
    );
    assert!(list(studio).contains(&expected));
    for refused in [limit("fal", 0), limit("fal", 65), limit("nobody", 1)] {
        let refused = studio.request(Request::new(refused));
        assert!(
            matches!(refused, Err(Error::InvalidArgument { .. })),
            "{refused:?}"
        );
    }
    assert!(list(studio).contains(&expected));
}

#[test]
fn how_many_jobs_a_provider_runs_is_the_users_choice_in_process() {
    let root = TestRoot::new();

    five_jobs_at_fal(&mut InProcess::new(&root.engine));
}

#[test]
fn how_many_jobs_a_provider_runs_outlives_the_headless_engine() {
    let engine = Headless::start();
    five_jobs_at_fal(&mut engine.client());

    let engine = Headless::start_in(engine.stop());

    let mut listed = list(&mut engine.client()).into_iter();
    let fal = listed.find(|status| status.provider == id("fal")).unwrap();
    let five = JobLimit {
        max: 5,
        chosen: true,
    };
    assert_eq!(fal.job_limit, Some(five));
}

/// Checks fal's key, or ElevenLabs', and returns what the Providers list then
/// says, which the reply and the event must say too.
fn checked(studio: &mut dyn Studio, provider: &str) -> KeyCheck {
    let reply = studio.request(Request::new(check(provider)));
    let Ok(Reply::ProviderUpdated { status }) = reply else {
        panic!("expected ProviderUpdated, got {reply:?}");
    };
    let event = studio.next_engine_event();
    let listed = list(studio);
    assert!(listed.contains(&status), "{status:?} in {listed:?}");
    match &status.key {
        KeyStatus::Set {
            last_check: Some(found),
            ..
        } => {
            let found = found.clone();
            assert_eq!(event, EngineEvent::ProviderUpdated { status });
            found
        }
        other => panic!("expected a check's result, got {other:?}"),
    }
}

/// Checks keys that work, are bad, are limited or can't be asked about, with
/// `vendors` standing in for the Providers.
fn check_walk(studio: &mut dyn Studio, vendors: &Loopback, source: KeySource) {
    let refused = studio.request(Request::new(check("fal")));
    let missing = Error::ProviderKeyMissing {
        provider: id("fal"),
    };
    assert_eq!(refused, Err(missing));
    let refused = studio.request(Request::new(check("test")));
    let keyless = Error::ProviderTakesNoKey {
        provider: id("test"),
    };
    assert_eq!(refused, Err(keyless));
    assert!(vendors.requests().is_empty(), "there was no key to ask of");

    studio.watch_engine();
    for (provider, key) in [("fal", KEY), ("elevenlabs", NEW_KEY)] {
        studio.request(Request::new(set(provider, key))).unwrap();
        studio.next_engine_event();
    }

    for provider in ["fal", "elevenlabs"] {
        assert_eq!(checked(studio, provider), KeyCheck::Works);
        for (status, expected) in [
            (401, "rejected"),
            (403, "restricted"),
            (429, "undecided"),
            (500, "undecided"),
        ] {
            let busy = [("retry-after", "60".to_owned())];
            vendors.script("", [Fault::status(status, busy)]);
            let found = checked(studio, provider);
            let said = serde_json::to_value(&found).unwrap();
            assert_eq!(said["result"], expected, "{provider} {status}: {found:?}");
        }
        vendors.script("", vec![Fault::Drop; 3]);
        let found = checked(studio, provider);
        assert!(
            matches!(found, KeyCheck::NoConnection { .. }),
            "{provider}: {found:?}"
        );
        assert_eq!(checked(studio, provider), KeyCheck::Works);
    }

    // Another key hasn't been checked, whatever was found of the last one.
    studio.request(Request::new(set("fal", NEW_KEY))).unwrap();
    assert_eq!(list(studio)[0].key, set_in(source, None));
    let sent: Vec<_> = vendors
        .requests()
        .iter()
        .filter_map(|request| Some(request.header(request.key_header()?)?.to_owned()))
        .collect();
    assert_eq!(sent.first(), Some(&format!("Key {KEY}")));
    assert_eq!(sent.last().map(String::as_str), Some(NEW_KEY));
}

#[test]
fn keys_are_checked_in_process() {
    let vendors = vendors();
    let root = looped_to(vendors.port());
    let mut studio = InProcess::new(&root.engine);

    check_walk(&mut studio, &vendors, KeySource::Memory);
}

#[test]
fn keys_are_checked_over_json_rpc() {
    let vendors = vendors();
    let port = vendors.port().to_string();
    let flags = ["--test-loopback-port", &port];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    let mut client = engine.client();

    let path = engine.keys_file();
    check_walk(&mut client, &vendors, KeySource::File { path });
}

/// An engine in this process that takes `port` for every Provider's host.
fn looped_to(port: u16) -> TestRoot {
    TestRoot::with_config(|config| config.providers.loopback_port = Some(port))
}

/// Each recorded refusal is read as what it is.
#[test]
fn recorded_refusals_are_told_apart() {
    for (recording, provider, expected) in [
        ("fal/key_rejected", "fal", "rejected"),
        ("elevenlabs/key_rejected", "elevenlabs", "rejected"),
        ("elevenlabs/key_restricted", "elevenlabs", "restricted"),
    ] {
        let vendor = Loopback::replay([Recording::load(recording)]);
        let root = looped_to(vendor.port());
        let mut studio = InProcess::new(&root.engine);
        studio.watch_engine();
        studio.request(Request::new(set(provider, KEY))).unwrap();
        studio.next_engine_event();

        let found = checked(&mut studio, provider);

        let said = serde_json::to_value(&found).unwrap();
        assert_eq!(said["result"], expected, "{recording}: {found:?}");
        assert_eq!(vendor.requests().len(), 1, "no use in asking again");
    }
}

#[test]
fn a_check_without_a_connection_says_nothing_about_the_key() {
    let root = looped_to(Loopback::nobody());
    let mut studio = InProcess::new(&root.engine);
    studio.watch_engine();
    studio.request(Request::new(set("fal", KEY))).unwrap();
    studio.next_engine_event();

    let found = checked(&mut studio, "fal");

    let KeyCheck::NoConnection { reason } = found else {
        panic!("expected NoConnection, got {found:?}");
    };
    assert!(reason.contains("api.fal.ai"), "{reason}");
}

/// A headless engine's operator can edit the file while it runs.
#[test]
fn a_result_does_not_outlive_a_key_changed_in_the_file() {
    let vendors = vendors();
    let port = vendors.port().to_string();
    let flags = ["--test-loopback-port", &port];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    let mut client = engine.client();
    client.watch_engine();
    client.request(Request::new(set("fal", KEY))).unwrap();
    client.next_engine_event();
    assert_eq!(checked(&mut client, "fal"), KeyCheck::Works);

    let path = engine.keys_file();
    let edited = std::fs::read_to_string(&path)
        .unwrap()
        .replace(KEY, NEW_KEY);
    std::fs::write(&path, edited).unwrap();

    let source = KeySource::File { path };
    assert_eq!(list(&mut client)[0].key, set_in(source, None));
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
        matches!(&listed[0].key, KeyStatus::Set { source: KeySource::File { path }, .. }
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
    assert_eq!(list(&mut client), providers(set_in(source, None)));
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

    let event = asked.next_engine_event();
    let EngineEvent::ProviderUpdated { status } = event else {
        panic!("expected ProviderUpdated, got {event:?}");
    };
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
    let vendors = vendors();
    let engine = Headless::start_as(tempfile::tempdir().unwrap(), |process| {
        process.args(["--test-loopback-port", &vendors.port().to_string()]);
        // Asking for more must not get the frames that bring a key logged.
        process
            .env("RUST_LOG", "trace")
            .stderr(File::create(&log).unwrap());
    });
    let mut client = engine.client();

    let heard = use_with_keys(&mut client, &vendors, &engine.bundles());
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
