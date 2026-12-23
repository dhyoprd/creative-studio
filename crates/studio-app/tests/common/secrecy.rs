//! Test Provider Keys, and the search for them in everything the engine says
//! and writes (ADR-0034).

use std::collections::BTreeMap;
use std::path::Path;

use studio_core::api::{Command, Reply, Request};
use studio_core::{EditRate, Format, ProviderId, ProviderKey};
use studio_ml::loopback::{Body, Fault, Loopback, Recording, Reply as Answer};

use super::files_under;
use super::studio::Studio;

/// Obviously no real key, and long enough not to turn up by chance.
pub const KEY: &str = "not-a-real-key-fal-4f1c9b";
pub const NEW_KEY: &str = "not-a-real-key-either-77d2e0";

pub fn id(provider: &str) -> ProviderId {
    ProviderId(provider.to_owned())
}

pub fn set(provider: &str, key: &str) -> Command {
    Command::SetProviderKey {
        provider: id(provider),
        key: ProviderKey::parse(key).unwrap(),
    }
}

pub fn clear(provider: &str) -> Command {
    Command::ClearProviderKey {
        provider: id(provider),
    }
}

pub fn check(provider: &str) -> Command {
    Command::CheckProviderKey {
        provider: id(provider),
    }
}

/// Stands in for both cloud Providers, and accepts any key unless told
/// otherwise.
pub fn vendors() -> Loopback {
    Loopback::replay(["fal/key_works", "elevenlabs/key_works"].map(Recording::load))
}

/// The test key found in `bytes`, if there is one.
pub fn leaks(bytes: &[u8]) -> Option<&'static str> {
    [KEY, NEW_KEY].into_iter().find(|key| {
        bytes
            .windows(key.len())
            .any(|window| window == key.as_bytes())
    })
}

pub fn assert_no_file_leaks(dir: &Path, except: Option<&Path>) {
    let files = files_under(dir);
    assert!(!files.is_empty(), "nothing in {}", dir.display());
    for file in files {
        if Some(file.as_path()) != except {
            let leaked = leaks(&std::fs::read(&file).unwrap());
            assert_eq!(leaked, None, "in {}", file.display());
        }
    }
}

/// Ways for a Provider to answer a check of `key` that repeat it, or lose
/// it on the way.
fn indiscretions(key: &str) -> Vec<Vec<Fault>> {
    let quoting = |status| {
        Fault::Answer(Answer {
            status,
            headers: BTreeMap::from([("x-you-sent".to_owned(), key.to_owned())]),
            body: Some(Body::Text(format!("no such key: {key}"))),
        })
    };
    let elsewhere = format!("https://elsewhere.example/?key={key}");
    vec![
        vec![],
        vec![quoting(401)],
        vec![quoting(403)],
        vec![quoting(418)],
        vec![quoting(503); 3],
        vec![Fault::redirect(&elsewhere)],
        vec![Fault::Drop; 3],
        vec![Fault::Truncate(5); 3],
    ]
}

/// Uses the engine while keys are set, checked, replaced, cleared and
/// refused, with a project open meanwhile. The engine takes `vendors` for the
/// Providers' hosts. Returns every reply, error and event.
pub fn use_with_keys(studio: &mut dyn Studio, vendors: &Loopback, bundles: &Path) -> String {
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
    let mut checks = 0;
    for (provider, key) in [("fal", KEY), ("elevenlabs", NEW_KEY)] {
        for faults in indiscretions(key) {
            vendors.script("", faults);
            tell(studio, check(provider)).unwrap();
            checks += 1;
        }
    }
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
    tell(studio, check("fal")).unwrap();
    checks += 1;
    tell(studio, set("test", KEY)).unwrap_err();
    for _ in 0..2 {
        heard.push_str(&format!("{:?}\n", studio.next_event()));
    }
    for _ in 0..5 + checks {
        heard.push_str(&format!("{:?}\n", studio.next_engine_event()));
    }
    heard
}
