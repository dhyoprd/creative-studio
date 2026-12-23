//! Test Provider Keys, and the search for them in everything the engine says
//! and writes (ADR-0034).

use std::collections::BTreeMap;
use std::path::Path;

use studio_core::api::{Command, Event, Reply, Request};
use studio_core::{
    EditRate, Format, NodeTypeId, ParamValue, PortRef, ProviderId, ProviderKey, Rational,
};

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
/// project open meanwhile that runs one Job. Returns every reply, error and
/// event.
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
            primary_format: Format::new(128, 96).unwrap(),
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
    ] {
        tell(studio, command).unwrap();
    }
    tell(studio, set("test", KEY)).unwrap_err();
    let created = tell(
        studio,
        Command::CreateShot {
            project,
            name: "Lighthouse".to_owned(),
            scene: None,
            index: None,
        },
    );
    let Ok(Reply::ShotCreated { shot, .. }) = created else {
        panic!("expected ShotCreated, got {created:?}");
    };
    let mut add = |node_type: &str, name: &str, value| {
        let added = tell(
            studio,
            Command::AddNode {
                project,
                shot,
                node_type: NodeTypeId::new(node_type),
                params: BTreeMap::from([(name.to_owned(), value)]),
            },
        );
        let Ok(Reply::NodeAdded { node, .. }) = added else {
            panic!("expected NodeAdded, got {added:?}");
        };
        node
    };
    let half_second = ParamValue::Rational(Rational::new(1, 2).unwrap());
    let prompt = add("prompt", "text", ParamValue::Text("A lighthouse".into()));
    let video = add("text_to_video", "duration", half_second);
    for command in [
        Command::Connect {
            project,
            shot,
            from: PortRef::new(prompt, "text"),
            to: PortRef::new(video, "prompt"),
        },
        Command::SetOutputNode {
            project,
            shot,
            node: video,
            output: true,
        },
        Command::Run {
            project,
            shot,
            targets: None,
        },
    ] {
        tell(studio, command).unwrap();
    }
    let mut events = Vec::new();
    while !matches!(events.last(), Some(Event::RunFinished { .. })) {
        events.push(studio.next_event());
    }
    let listed = tell(studio, Command::ListJobs { project }).unwrap();
    assert!(
        matches!(&listed, Reply::Jobs { jobs, .. } if jobs.len() == 1),
        "the ledger holds the Job: {listed:?}"
    );
    tell(studio, Command::CloseProject { project }).unwrap();
    assert!(
        events.iter().any(|e| matches!(e, Event::JobUpdated { .. })),
        "{events:?}"
    );
    heard.push_str(&format!("{events:?}\n"));
    for _ in 0..5 {
        heard.push_str(&format!("{:?}\n", studio.next_engine_event()));
    }
    heard
}
