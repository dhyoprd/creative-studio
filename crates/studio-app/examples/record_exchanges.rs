//! Records the exchanges with real Providers that the tests replay
//! (`crates/studio-ml/recordings`). Whoever has the keys runs it:
//!
//! ```text
//! FAL_KEY=... ELEVENLABS_API_KEY=... ELEVENLABS_RESTRICTED_KEY=... \
//!     cargo run -p studio-app --example record_exchanges
//! ```
//!
//! `ELEVENLABS_RESTRICTED_KEY` is one without the User permission. A
//! recording whose variable isn't set is left as it is. Every call it makes
//! is free.
//!
//! An engine like the app's makes the calls, through a recorder on this
//! machine that passes them on. The recorder takes out keys, account ids and
//! signed URLs before anything is written, and refuses to write what still
//! looks like a secret. Read the diff all the same before you commit it.

use std::path::Path;
use std::process::ExitCode;

use studio_app::AppConfig;
use studio_core::api::{Command, Reply, Request};
use studio_core::{KeyCheck, KeyStatus, ProviderId, ProviderKey};
use studio_ml::ProvidersConfig;
use studio_ml::loopback::{Recorder, Recording};

/// One recording to make: a check of one key.
struct Scenario {
    recording: &'static str,
    provider: &'static str,
    key: Key,
    /// Whether the check found what the recording is there to show.
    shows: fn(&KeyCheck) -> bool,
}

enum Key {
    /// The value of this environment variable.
    Variable(&'static str),
    /// Nobody's, in the form of the Provider's keys.
    MadeUp(&'static str),
}

const SCENARIOS: &[Scenario] = &[
    Scenario {
        recording: "fal/key_works",
        provider: "fal",
        key: Key::Variable("FAL_KEY"),
        shows: |found| *found == KeyCheck::Works,
    },
    Scenario {
        recording: "fal/key_rejected",
        provider: "fal",
        key: Key::MadeUp("00000000-0000-4000-8000-000000000000:00000000000000000000000000000000"),
        shows: |found| *found == KeyCheck::Rejected,
    },
    Scenario {
        recording: "elevenlabs/key_works",
        provider: "elevenlabs",
        key: Key::Variable("ELEVENLABS_API_KEY"),
        shows: |found| *found == KeyCheck::Works,
    },
    Scenario {
        recording: "elevenlabs/key_rejected",
        provider: "elevenlabs",
        key: Key::MadeUp("sk_000000000000000000000000000000000000000000000000"),
        shows: |found| *found == KeyCheck::Rejected,
    },
    Scenario {
        recording: "elevenlabs/key_restricted",
        provider: "elevenlabs",
        key: Key::Variable("ELEVENLABS_RESTRICTED_KEY"),
        // Not a refusal for another reason, such as this machine's address.
        shows: |found| matches!(found, KeyCheck::Restricted { reason } if reason.contains("permission")),
    },
];

fn main() -> ExitCode {
    let folder = Recording::folder();
    let mut failed = false;
    for scenario in SCENARIOS {
        let name = scenario.recording;
        let key = match scenario.key {
            Key::MadeUp(key) => key.to_owned(),
            Key::Variable(variable) => match std::env::var(variable) {
                Ok(key) => key,
                Err(_) => {
                    println!("{name}: left as it is, as {variable} isn't set");
                    continue;
                }
            },
        };
        match record(scenario, &key, &ProvidersConfig::default(), &folder) {
            Ok(()) => println!("{name}: recorded"),
            Err(error) => {
                eprintln!("{name}: left as it is: {error}");
                failed = true;
            }
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Plays `scenario` with `key` and writes its recording under `folder`. The
/// requests go on to the Providers as `hosts` says.
fn record(
    scenario: &Scenario,
    key: &str,
    hosts: &ProvidersConfig,
    folder: &Path,
) -> Result<(), String> {
    let key = ProviderKey::parse(key).map_err(|error| error.to_string())?;
    let recorder = Recorder::start(hosts).map_err(|error| error.to_string())?;
    let cache = tempfile::tempdir().map_err(|error| error.to_string())?;
    let mut config = AppConfig::new(cache.path().to_owned());
    config.providers.loopback_port = Some(recorder.port());
    let engine = studio_app::compose(&config).map_err(|error| error.to_string())?;
    let provider = ProviderId(scenario.provider.to_owned());
    let checked = engine
        .request(Request::new(Command::SetProviderKey {
            provider: provider.clone(),
            key: key.clone(),
        }))
        .and_then(|_| engine.request(Request::new(Command::CheckProviderKey { provider })));
    engine.shutdown();

    let recording = recorder.take(&[key]).map_err(|error| error.to_string())?;
    let found = match checked.map_err(|error| error.to_string())? {
        Reply::ProviderUpdated { status } => match status.key {
            KeyStatus::Set {
                last_check: Some(found),
                ..
            } => found,
            other => return Err(format!("the key wasn't checked: {other:?}")),
        },
        other => return Err(format!("the key wasn't checked: {other:?}")),
    };
    if !(scenario.shows)(&found) {
        return Err(format!("the check found something else: {found:?}"));
    }
    if recording.exchanges.len() != 1 {
        return Err("it took more than one request; try again later".to_owned());
    }
    recording
        .save(folder, scenario.recording)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use studio_ml::loopback::{Fault, Loopback, Source, scan_recordings};

    use super::*;

    const KEY: &str = "3f2b8c1d-9e4a-4b7c-8d6e-5f0a1b2c3d4e:0f1e2d3c4b5a69788796a5b4c3d2e1f0";

    fn passing_on_to(vendor: &Loopback) -> ProvidersConfig {
        ProvidersConfig {
            loopback_port: Some(vendor.port()),
            ..ProvidersConfig::default()
        }
    }

    #[test]
    fn every_scenario_writes_a_recording_that_replays_and_holds_no_secret() {
        let folder = tempfile::tempdir().unwrap();
        for scenario in SCENARIOS {
            let expected = Recording::load(scenario.recording);
            let vendor = Loopback::replay([expected.clone()]);

            record(scenario, KEY, &passing_on_to(&vendor), folder.path()).unwrap();

            let file = folder.path().join(format!("{}.json", scenario.recording));
            let written: Recording = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
            assert_eq!(written.source, Source::Recorded);
            assert_eq!(written.exchanges, expected.exchanges);
        }
        let found = scan_recordings(folder.path());
        assert!(found.is_empty(), "{found:#?}");
    }

    #[test]
    fn a_scenario_that_goes_otherwise_leaves_its_recording_alone() {
        let folder = tempfile::tempdir().unwrap();
        for fault in [Fault::status(401, []), Fault::status(503, [])] {
            let vendor = Loopback::replay([Recording::load("fal/key_works")]);
            vendor.script("", [fault]);

            let refused = record(&SCENARIOS[0], KEY, &passing_on_to(&vendor), folder.path());

            assert!(refused.is_err());
            assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
        }
    }
}
