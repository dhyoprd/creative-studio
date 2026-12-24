//! Records the exchanges with real Providers that the tests replay
//! (`crates/studio-ml/recordings`). Whoever has the keys runs it:
//!
//! ```text
//! FAL_KEY=... ELEVENLABS_API_KEY=... ELEVENLABS_RESTRICTED_KEY=... \
//!     cargo run -p studio-app --example record_exchanges
//! ```
//!
//! `ELEVENLABS_RESTRICTED_KEY` is one without the User permission. A
//! recording whose variable isn't set is left as it is.
//!
//! Every call it makes is free, unless it is told that it may spend money:
//!
//! ```text
//! FAL_KEY=... cargo run -p studio-app --example record_exchanges -- --paid
//! ```
//!
//! That also makes the few stills on fal whose exchanges are recorded, and
//! says what they cost at most before it sends anything.
//!
//! An engine like the app's makes the checks, and the shipped adapter the
//! stills, through a recorder on this machine that passes the calls on. The
//! recorder takes out keys, account ids and
//! signed URLs before anything is written, and refuses to write what still
//! looks like a secret. Read the diff all the same before you commit it.

use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use studio_app::AppConfig;
use studio_core::api::{Command, Reply, Request};
use studio_core::{
    CancelOutcome, CancelSignal, EndpointDescriptor, Format, Frame, FrameStreamId, JobHandle,
    JobPhase, JobRequest, JobStatus, JobWorkspace, KeyCheck, KeyReader, KeyStatus, PhaseSink,
    PreviewSink, Provider, ProviderId, ProviderKey, SecretError, Usd,
};
use studio_media::{Decoding, Reader, Writer};
use studio_ml::ProvidersConfig;
use studio_ml::local::Devices;
use studio_ml::loopback::{Recorder, Recording};
use studio_ml::weights::{Store, StoreConfig};

/// One recording of a check of one key. It is free.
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

/// One recording of a still made on fal, which costs money.
struct Still {
    recording: &'static str,
    /// What to make. Each still has another prompt, so that a test which
    /// replays several recordings gets the right one's answers.
    prompt: &'static str,
    cancel: Cancel,
}

/// When to cancel a still.
#[derive(Clone, Copy, PartialEq)]
enum Cancel {
    /// Once it is made, which changes nothing.
    Late,
    /// As soon as it is submitted. The recording is of one that never ran.
    AtOnce,
    /// Once it runs. The recording is of one that stopped then, and shows
    /// what fal says it billed for it.
    Running,
}

const FAL_STILLS: &str = "fal-ai/z-image/turbo";
/// The size of the stills, along both sides: small, as the recording has the
/// file in it.
const SIDE: u32 = 256;

const STILLS: &[Still] = &[
    Still {
        recording: "fal/still_made",
        prompt: "A lighthouse at dusk",
        cancel: Cancel::Late,
    },
    Still {
        recording: "fal/still_cancelled",
        prompt: "A lighthouse nobody waits for",
        cancel: Cancel::AtOnce,
    },
    Still {
        recording: "fal/still_cancelled_running",
        prompt: "A lighthouse somebody gives up",
        cancel: Cancel::Running,
    },
];

/// How long to wait between two polls of a still.
const PACE: Duration = Duration::from_millis(200);
/// How long a still may take.
const PATIENCE: Duration = Duration::from_secs(300);

fn main() -> ExitCode {
    let folder = Recording::folder();
    let mut failed = false;
    let paid = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [flag] if flag == "--paid" => true,
        _ => {
            eprintln!("usage: record_exchanges [--paid]");
            return ExitCode::FAILURE;
        }
    };
    let stills_key = std::env::var("FAL_KEY").ok().filter(|_| paid);
    match &stills_key {
        Some(_) => println!("{}", cost_of_the_stills()),
        None => println!("the stills on fal: left as they are; they need FAL_KEY and --paid"),
    }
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
    for still in stills_key.iter().flat_map(|_| STILLS) {
        let name = still.recording;
        let key = stills_key.as_deref().unwrap_or_default();
        match record_still(still, key, &ProvidersConfig::default(), &folder, PACE) {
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

/// The user, for the adapter alone, with nothing but this key of fal's.
struct OneKey(ProviderKey);

impl KeyReader for OneKey {
    fn read(&self, provider: &ProviderId) -> Result<Option<ProviderKey>, SecretError> {
        Ok((provider.0 == studio_ml::FAL).then(|| self.0.clone()))
    }
}

/// Remembers the phase a Job is in, and shows no Previews.
#[derive(Default)]
struct Sinks(Mutex<Option<JobPhase>>);

impl PhaseSink for Sinks {
    fn enter(&self, phase: JobPhase) {
        *self.0.lock().unwrap() = Some(phase);
    }
}

impl PreviewSink for Sinks {
    fn open_stream(&self) -> FrameStreamId {
        FrameStreamId(1)
    }

    fn push(&self, _: FrameStreamId, _: &Frame) {}
}

/// The adapter for stills on fal and its Endpoint, with `key`. The requests
/// go on to `hosts`.
fn fal(key: ProviderKey, hosts: &ProvidersConfig) -> (Arc<dyn Provider>, EndpointDescriptor) {
    let serves_stills = |provider: Arc<dyn Provider>| {
        let mut endpoints = provider.endpoints().into_iter();
        let endpoint = endpoints.find(|endpoint| endpoint.id.0 == FAL_STILLS)?;
        Some((provider, endpoint))
    };
    // It asks for no Model of this machine, so nothing makes the folder.
    let nowhere = StoreConfig {
        dir: "no-models".into(),
        licences_file: "no-licences.json".into(),
        jobs_download: false,
    };
    let weights = Arc::new(Store::new(nowhere, Vec::new(), hosts));
    let devices = Devices::cpu_only();
    let providers = studio_ml::providers(hosts, Arc::new(OneKey(key)), weights, devices);
    providers
        .into_iter()
        .find_map(serves_stills)
        .expect("stills on fal")
}

/// What [`STILLS`] cost at most: fal may bill a started megapixel as a whole
/// one, and one that was cancelled as any other.
fn cost_of_the_stills() -> String {
    let key = ProviderKey::parse("none").expect("a key");
    let (_, endpoint) = fal(key, &ProvidersConfig::default());
    let each = endpoint.price.expect("a price a megapixel").amount;
    let all = Usd::from_nanos(each.as_nanos() * STILLS.len() as u64);
    format!(
        "making {} stills of {SIDE} by {SIDE} with {FAL_STILLS}, for ${each} each at most \
         and ${all} in all",
        STILLS.len(),
    )
}

/// Makes `still` with `key`, polling it every `pace`, and writes its
/// recording under `folder`. The requests go on to fal as `hosts` says.
fn record_still(
    still: &Still,
    key: &str,
    hosts: &ProvidersConfig,
    folder: &Path,
    pace: Duration,
) -> Result<(), String> {
    let key = ProviderKey::parse(key).map_err(|error| error.to_string())?;
    let recorder = Recorder::start(hosts).map_err(|error| error.to_string())?;
    let through_it = ProvidersConfig {
        loopback_port: Some(recorder.port()),
        ..ProvidersConfig::default()
    };
    let (provider, endpoint) = fal(key.clone(), &through_it);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let made = runtime.block_on(async {
        let making = make(still, &*provider, &endpoint, pace);
        let gave_up = |_| Err("fal took too long".to_owned());
        tokio::time::timeout(PATIENCE, making)
            .await
            .unwrap_or_else(gave_up)
    });

    let recording = recorder.take(&[key]);
    made?;
    let mut recording = recording.map_err(|error| error.to_string())?;
    // The same news twice is of no use to a test.
    recording.exchanges.dedup();
    recording
        .save(folder, still.recording)
        .map_err(|error| error.to_string())
}

/// Submits `still`, cancels it when it says and polls it to its end, which
/// must be the one its recording is there to show.
async fn make(
    still: &Still,
    provider: &dyn Provider,
    endpoint: &EndpointDescriptor,
    pace: Duration,
) -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let sinks = Arc::new(Sinks::default());
    let workspace = JobWorkspace {
        dir: dir.path().to_owned(),
        inputs: Vec::new(),
        media_reader: Arc::new(Reader::new(Decoding::Software)),
        media_writer: Arc::new(Writer::new()),
        previews: sinks.clone(),
        phases: sinks.clone(),
        cancel: CancelSignal::default(),
    };
    let request = JobRequest::TextToImage {
        prompt: still.prompt.to_owned(),
        frame_size: Format::new(SIDE, SIDE).map_err(|error| error.to_string())?,
        resolution: None,
        seed: 0,
    };
    let job = provider
        .submit(endpoint, &request, &workspace)
        .await
        .map_err(|error| error.to_string())?;
    let cancel = async |job: &JobHandle| {
        let cancelled = provider.cancel(job).await;
        cancelled.map_err(|error| error.to_string())
    };
    let mut cancelled = None;
    if still.cancel == Cancel::AtOnce {
        cancelled = Some(cancel(&job).await?);
    }
    let ended = loop {
        let status = provider.poll(&job, &workspace).await;
        let status = status.map_err(|error| error.to_string())?;
        if status.is_terminal() {
            break status;
        }
        let running = *sinks.0.lock().unwrap() == Some(JobPhase::Running);
        if still.cancel == Cancel::Running && running && cancelled.is_none() {
            cancelled = Some(cancel(&job).await?);
        } else {
            tokio::time::sleep(pace).await;
        }
    };
    if still.cancel == Cancel::Late {
        cancelled = Some(cancel(&job).await?);
    }
    let as_wanted = match still.cancel {
        Cancel::Late => matches!(ended, JobStatus::Succeeded { .. }),
        Cancel::AtOnce => {
            cancelled == Some(CancelOutcome::Honoured) && ended == JobStatus::Cancelled
        }
        Cancel::Running => {
            cancelled == Some(CancelOutcome::NotHonoured) && ended == JobStatus::Cancelled
        }
    };
    match as_wanted {
        true => Ok(()),
        false => Err(format!(
            "it went otherwise, and may have been billed: the cancel was {cancelled:?} and the \
             Job ended {ended:?}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use studio_ml::loopback::{Body, Fault, Loopback, Source, scan_recordings};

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
    fn every_still_writes_a_recording_that_replays_and_holds_no_secret() {
        let folder = tempfile::tempdir().unwrap();
        for still in STILLS {
            let expected = Recording::load(still.recording);
            let vendor = Loopback::replay([expected.clone()]);
            let hosts = passing_on_to(&vendor);

            record_still(still, KEY, &hosts, folder.path(), Duration::ZERO).unwrap();

            let file = folder.path().join(format!("{}.json", still.recording));
            let written: Recording = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
            assert_eq!(written.source, Source::Recorded);
            assert_eq!(written.exchanges, expected.exchanges);
        }
        let found = scan_recordings(folder.path());
        assert!(found.is_empty(), "{found:#?}");
    }

    /// One that was too late to cancel is no recording of a cancelled one.
    #[test]
    fn a_still_that_goes_otherwise_leaves_its_recording_alone() {
        let folder = tempfile::tempdir().unwrap();
        let mut finished = Recording::load("fal/still_made");
        let Some(Body::Json(input)) = &mut finished.exchanges[0].request.body else {
            panic!("the submission comes first");
        };
        input["prompt"] = STILLS[1].prompt.into();
        let vendor = Loopback::replay([finished]);

        let refused = record_still(
            &STILLS[1],
            KEY,
            &passing_on_to(&vendor),
            folder.path(),
            Duration::ZERO,
        );

        assert!(refused.unwrap_err().contains("may have been billed"));
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
    }

    #[test]
    fn what_the_stills_cost_is_said_for_the_worst_case() {
        assert_eq!(
            cost_of_the_stills(),
            "making 3 stills of 256 by 256 with fal-ai/z-image/turbo, for $0.005 each at most \
             and $0.015 in all"
        );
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
