//! Test Provider Keys, and the search for them in everything the engine says
//! and writes (ADR-0034).

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use studio_core::api::{Command, Event, Reply, Request};
use studio_core::{
    EditRate, Format, NodeTypeId, ParamValue, PortRef, ProviderId, ProviderKey, Rational,
};
use studio_ml::loopback::{Body, Fault, Loopback, Recording, Reply as Answer};
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use super::files_under;
use super::studio::Studio;

/// Obviously no real key, and long enough not to turn up by chance.
pub const KEY: &str = "not-a-real-key-fal-4f1c9b";
pub const NEW_KEY: &str = "not-a-real-key-either-77d2e0";
/// What a Provider calls the account of either key, which is the user's own
/// too.
pub const ACCOUNT: &str = "not-a-real-account-5b21e8";
/// What it calls another one.
pub const OTHER_ACCOUNT: &str = "not-a-real-account-either-c07a13";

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
    let recordings = ["fal/key_works", "elevenlabs/key_works"].map(Recording::load);
    Loopback::replay(recordings.map(with_account))
}

/// `recording`, with [`ACCOUNT`] where an answer names the user's account.
pub fn with_account(recording: Recording) -> Recording {
    of_account(recording, ACCOUNT)
}

/// `recording`, with `account` where an answer names the user's.
pub fn of_account(mut recording: Recording, account: &str) -> Recording {
    for exchange in &mut recording.exchanges {
        if let Some(Body::Json(answer)) = &mut exchange.response.body {
            for id in ["user_id", "workspace_id"] {
                if let Some(id) = answer.get_mut(id) {
                    *id = account.into();
                }
            }
        }
    }
    recording
}

/// Everything logged at any level in this process, but for the frames that a
/// JSON-RPC client sends and gets.
#[derive(Clone, Default)]
pub struct Log(Arc<Mutex<Vec<u8>>>);

impl Log {
    /// Keeps the log from now on. A process can do so once.
    pub fn keep() -> Log {
        let log = Log::default();
        let writer = log.clone();
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish()
            .with(filter_fn(|record| {
                !record.target().starts_with("tungstenite")
            }))
            .init();
        log
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.0.lock().unwrap().clone()
    }
}

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The test key or account found in `bytes`, if there is one.
pub fn leaks(bytes: &[u8]) -> Option<&'static str> {
    let secrets = [KEY, NEW_KEY, ACCOUNT, OTHER_ACCOUNT];
    secrets.into_iter().find(|secret| {
        bytes
            .windows(secret.len())
            .any(|window| window == secret.as_bytes())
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
/// refused, with a project open meanwhile that runs one Job. The engine takes
/// `vendors` for the Providers' hosts. Returns every reply, error and event.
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
    tell(studio, check("fal")).unwrap();
    checks += 1;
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
                owner: shot.into(),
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
            owner: shot.into(),
            from: PortRef::new(prompt, "text"),
            to: PortRef::new(video, "prompt"),
        },
        Command::SetOutputNode {
            project,
            owner: shot.into(),
            node: video,
            output: true,
        },
        Command::Run {
            project,
            owner: shot.into(),
            targets: None,
            acceptance: None,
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
    for _ in 0..5 + checks {
        heard.push_str(&format!("{:?}\n", studio.next_engine_event()));
    }
    heard
}
