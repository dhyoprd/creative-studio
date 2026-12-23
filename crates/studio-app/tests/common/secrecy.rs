//! Test Provider Keys, and the search for them in everything the engine says
//! and writes (ADR-0034).

use std::path::Path;

use studio_core::api::{Command, Reply, Request};
use studio_core::{EditRate, Format, ProviderId, ProviderKey};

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

/// Uses the engine while keys are set, replaced, cleared and refused, with a
/// project open meanwhile. Returns every reply, error and event.
pub fn use_with_keys(studio: &mut dyn Studio, bundles: &Path) -> String {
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
