//! Ticket #123: sound effects made on ElevenLabs. A Shot yields a Take that
//! holds only sound, which the Timeline refuses in words, in process and over
//! JSON-RPC against the real `studio-app --headless`; and what the adapter
//! promises beyond the `Provider` contract about money and keys. A server on
//! this machine stands in for ElevenLabs.

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use common::TestRoot;
use common::elevenlabs::{
    ENDPOINT, PROMPT, elevenlabs, elevenlabs_with, endpoint, sound, sound_of,
};
use common::film::Film;
use common::headless::Headless;
use common::jobs::Workspace;
use common::secrecy::{KEY, leaks, set};
use common::studio::{InProcess, Studio};
use serde_json::json;
use studio_core::api::{Command, Reply, Request, RunOutcome};
use studio_core::{
    AssetId, BlobHash, Capability, ClipSource, CompileError, Error, FailureKind, JobState,
    MediaSpec, ParamValue, PlaybackSource, ProviderError, ProviderId, Rational, RejectionReason,
    RunNeed, TakeId, TrackKind, Usd,
};
use studio_ml::loopback::{Body, Fault, Loopback, Recording, Reply as Answer};

/// In the URL of a request for a sound, and of no other.
const SOUND: &str = "/v1/sound-generation";

fn made() -> Loopback {
    Loopback::replay([Recording::load("elevenlabs/sound_made")])
}

/// The bytes of the sound in `elevenlabs/sound_made`.
fn the_sound() -> Vec<u8> {
    let recording = Recording::load("elevenlabs/sound_made");
    let sound = recording.exchanges[0].response.body.as_ref();
    sound.expect("a sound").bytes()
}

/// A project whose one Shot has a prompt feeding a Sound effect Output Node,
/// half a second long. Nothing else makes sounds, so it isn't pinned.
fn a_sound<'a>(studio: &'a mut dyn Studio, bundles: &Path) -> Film<'a> {
    a_sound_of(studio, bundles, Rational::new(1, 2).unwrap())
}

fn a_sound_of<'a>(studio: &'a mut dyn Studio, bundles: &Path, duration: Rational) -> Film<'a> {
    let mut film = Film::new(studio, bundles, 24, (1080, 1920));
    let prompt = film.add("prompt", [("text", ParamValue::Text(PROMPT.to_owned()))]);
    let node = film.add(
        "sound_effect",
        [("duration", ParamValue::Rational(duration))],
    );
    film.connect((prompt, "text"), (node, "prompt"));
    film.set_output(node);
    film
}

type Check = fn(&mut dyn Studio, &Path, &Loopback);

/// Runs `check` on an engine in this process that takes `vendor` for
/// ElevenLabs.
fn in_process(vendor: Loopback, check: Check) {
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(vendor.port()));
    check(&mut InProcess::new(&root.engine), root.bundles(), &vendor);
}

/// The same with the real headless engine.
fn over_json_rpc(vendor: Loopback, check: Check) {
    let port = vendor.port().to_string();
    let flags = ["--test-loopback-port", &port];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles(), &vendor);
}

/// The only Asset and the only Take.
fn made_in(film: &mut Film<'_>) -> (AssetId, TakeId) {
    let (project, shot) = (film.project, film.shot);
    let Reply::Snapshot { snapshot } = film.send(Command::Snapshot { project }) else {
        panic!("expected Snapshot");
    };
    let Reply::Takes { takes, .. } = film.send(Command::ListTakes {
        project,
        owner: shot.into(),
    }) else {
        panic!("expected Takes");
    };
    let ([asset], [take]) = (&snapshot.project.assets[..], &takes[..]) else {
        panic!("expected one Asset and one Take, got {snapshot:?} and {takes:?}");
    };
    assert_eq!(take.outputs.len(), 1);
    assert_eq!(take.outputs[0].asset, asset.id);
    (asset.id, take.id)
}

fn a_sound_becomes_a_take_that_the_timeline_refuses(
    studio: &mut dyn Studio,
    bundles: &Path,
    vendor: &Loopback,
) {
    let set = set(studio_ml::ELEVENLABS, KEY);
    studio.request(Request::new(set)).unwrap();
    let mut film = a_sound(studio, bundles);

    assert_eq!(film.run(), RunOutcome::Succeeded);

    let [(MediaSpec::Audio(spec), blob)] = &film.assets()[..] else {
        panic!("expected one sound");
    };
    assert_eq!(*blob, BlobHash::of(&the_sound()), "byte for byte");
    assert_eq!((&*spec.codec, spec.sample_rate), ("mp3", 44_100));
    let [job] = &film.jobs()[..] else {
        panic!("expected one Job");
    };
    assert_eq!((job.state, &*job.ran_on.0), (JobState::Succeeded, ENDPOINT));
    // Half a second at $0.008. What ElevenLabs says of its cost is in
    // credits, so it isn't taken for dollars.
    assert_eq!(job.est_cost.usd, "0.004".parse::<Usd>().unwrap());
    assert_eq!(job.actual_cost_usd, None);
    let [request] = &vendor.requests()[..] else {
        panic!("expected one request");
    };
    assert_eq!(request.header("xi-api-key"), Some(KEY));

    // The same again is free, and the same Take.
    assert_eq!(film.run(), RunOutcome::Succeeded);
    assert_eq!(vendor.requests().len(), 1);

    let (asset, take) = made_in(&mut film);
    let (project, shot) = (film.project, film.shot);
    let track = film.send(Command::AddTrack {
        project,
        kind: TrackKind::Video,
    });
    let Reply::TrackAdded { track, .. } = track else {
        panic!("expected TrackAdded, got {track:?}");
    };
    let mut place = |source| {
        film.studio.request(Request::new(Command::PlaceClip {
            project,
            track,
            source,
            start: Rational::ZERO,
            in_point: Rational::ZERO,
            out_point: Rational::new(1, 2).unwrap(),
            with_sound: false,
        }))
    };
    let of_the_shot = ClipSource::Shot {
        shot,
        pinned_take: None,
        output: None,
    };
    let audio_only = Error::TakeIsAudioOnly {
        owner: shot.into(),
        take,
    };
    let asset_refused = place(ClipSource::Asset { asset }).unwrap_err();
    assert_eq!(place(of_the_shot), Err(audio_only.clone()));
    assert_eq!(asset_refused, Error::AssetIsAudio { asset });
    for refused in [asset_refused, audio_only.clone()] {
        let why = refused.to_string();
        assert!(why.contains("audio") && why.contains("Timeline"), "{why}");
    }
    let played = film.studio.request(Request::new(Command::StartPlayback {
        project,
        source: PlaybackSource::Shot { shot, take: None },
        start: Rational::ZERO,
        range: None,
        looping: false,
        paused: true,
    }));
    assert!(matches!(played, Ok(Reply::PlaybackStarted { .. })));
}

#[test]
fn a_sound_becomes_a_take_that_the_timeline_refuses_in_process() {
    in_process(made(), a_sound_becomes_a_take_that_the_timeline_refuses);
}

#[test]
fn a_sound_becomes_a_take_that_the_timeline_refuses_over_json_rpc() {
    over_json_rpc(made(), a_sound_becomes_a_take_that_the_timeline_refuses);
}

fn without_a_key_nothing_is_sent(studio: &mut dyn Studio, bundles: &Path, vendor: &Loopback) {
    let mut film = a_sound(studio, bundles);

    let refused = film.start(None).unwrap_err();

    let Error::GraphInvalid { errors, .. } = &refused else {
        panic!("expected to hear of the key, got {refused:?}");
    };
    let [CompileError::NoEligibleEndpoint { rejected, .. }] = &errors[..] else {
        panic!("expected to hear of the key, got {errors:?}");
    };
    let provider = ProviderId(studio_ml::ELEVENLABS.to_owned());
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0].reason, RejectionReason::KeyMissing { provider });
    let why = errors[0].to_string();
    assert!(why.contains("elevenlabs has no key"), "{why}");
    assert!(vendor.requests().is_empty());
    assert_eq!(film.jobs(), []);
}

#[test]
fn without_a_key_nothing_is_sent_in_process() {
    in_process(made(), without_a_key_nothing_is_sent);
}

#[test]
fn without_a_key_nothing_is_sent_over_json_rpc() {
    over_json_rpc(made(), without_a_key_nothing_is_sent);
}

#[test]
fn a_sound_as_long_as_the_model_likes_asks_for_no_duration() {
    let mut recording = Recording::load("elevenlabs/sound_made");
    let Some(Body::Json(asked)) = &mut recording.exchanges[0].request.body else {
        panic!("a request in JSON");
    };
    asked.as_object_mut().unwrap().remove("duration_seconds");
    in_process(Loopback::replay([recording]), |studio, bundles, _| {
        let set = set(studio_ml::ELEVENLABS, KEY);
        studio.request(Request::new(set)).unwrap();
        let mut film = a_sound_of(studio, bundles, Rational::ZERO);

        assert_eq!(film.run(), RunOutcome::Succeeded);

        let est_cost = film.jobs()[0].est_cost;
        assert_eq!(est_cost.to_string(), "$0.06");
    });
}

/// Whatever ElevenLabs says or doesn't say once it may have made the sound,
/// there is no second request.
#[test]
fn a_lost_answer_leaves_the_job_unknown_and_is_never_asked_for_again() {
    for fault in [
        Fault::Drop,
        Fault::Truncate(20),
        Fault::status(500, []),
        Fault::status(503, []),
        Fault::status(504, []),
        Fault::redirect("https://api.elevenlabs.io/elsewhere"),
    ] {
        let vendor = made();
        vendor.script(SOUND, [fault.clone()]);
        in_process(vendor, |studio, bundles, vendor| {
            let set = set(studio_ml::ELEVENLABS, KEY);
            studio.request(Request::new(set)).unwrap();
            let mut film = a_sound(studio, bundles);

            film.run_in_vain();

            let [job] = &film.jobs()[..] else {
                panic!("expected one Job");
            };
            assert_eq!(job.state, JobState::Unknown);
            let again = film.start(None);
            let Err(Error::AcceptanceRequired { needs, .. }) = again else {
                panic!("expected to be asked, got {again:?}");
            };
            assert!(
                matches!(needs[..], [RunNeed::RepeatUnknownJob { job: id, .. }] if id == job.id)
            );
            assert_eq!(vendor.requests().len(), 1);
        });
    }
}

#[test]
fn a_request_elevenlabs_did_not_take_is_sent_again() {
    let vendor = made();
    vendor.script(SOUND, vec![Fault::status(429, []); 2]);
    in_process(vendor, |studio, bundles, vendor| {
        let set = set(studio_ml::ELEVENLABS, KEY);
        studio.request(Request::new(set)).unwrap();
        let mut film = a_sound(studio, bundles);

        assert_eq!(film.run(), RunOutcome::Succeeded);

        assert_eq!(vendor.requests().len(), 3);
        assert_eq!(film.jobs().len(), 1);
    });
}

#[test]
fn an_answer_that_is_no_sound_fails_the_job() {
    for body in [None, Some(Body::Text("Not a sound.".to_owned()))] {
        let mut recording = Recording::load("elevenlabs/sound_made");
        recording.exchanges[0].response.body = body;
        in_process(Loopback::replay([recording]), |studio, bundles, _| {
            let set = set(studio_ml::ELEVENLABS, KEY);
            studio.request(Request::new(set)).unwrap();
            let mut film = a_sound(studio, bundles);

            let why = film.run_in_vain();

            assert!(why.contains("cannot ingest the Job's output"), "{why}");
            assert_eq!(film.jobs()[0].state, JobState::Failed);
            assert_eq!((film.takes(), film.media()), (0, Vec::new()));
        });
    }
}

/// The sound is lost with the engine that asked for it, and may have been
/// billed. The next engine doesn't ask for it by itself.
#[test]
fn a_job_the_engine_did_not_see_through_is_unknown_to_the_next() {
    let vendor = made();
    vendor.script(SOUND, [Fault::Delay(Duration::from_secs(8))]);
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(vendor.port()));
    let mut studio = InProcess::new(&root.engine);
    let set_key = set(studio_ml::ELEVENLABS, KEY);
    studio.request(Request::new(set_key)).unwrap();
    let mut film = a_sound(&mut studio, root.bundles());
    film.start(None).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while vendor.requests().is_empty() {
        assert!(Instant::now() < deadline, "nothing was asked for");
        std::thread::sleep(Duration::from_millis(10));
    }
    let project = film.project;
    assert_eq!(film.jobs()[0].state, JobState::Submitting);
    let since = Instant::now();
    film.send(Command::CloseProject { project });
    assert!(
        since.elapsed() < Duration::from_secs(7),
        "it isn't waited for"
    );
    let bundle = std::fs::read_dir(root.bundles()).unwrap().next();
    let bundle = bundle.unwrap().unwrap().path();

    let root = root.restart();
    let (project, _) = root.open(&bundle).unwrap();

    let Ok(Reply::Jobs { jobs, .. }) = root.send(Command::ListJobs { project }) else {
        panic!("expected Jobs");
    };
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].state, JobState::Unknown);
    assert_eq!(vendor.requests().len(), 1);
}

/// A client can tell the user what a sound costs and what it may be used
/// for.
#[test]
fn its_endpoint_says_what_it_costs_and_what_its_sounds_may_be_used_for() {
    let provider = elevenlabs(Loopback::nobody());

    let endpoints = provider.endpoints();
    assert_eq!(
        endpoints.len(),
        6,
        "sound effects, music, two speech Models, cloning and alignment"
    );
    let endpoint = endpoints
        .iter()
        .find(|e| e.id.0 == ENDPOINT)
        .expect("sound effects Endpoint");

    assert_eq!(endpoint.capabilities, [Capability::TextToSoundEffect]);
    assert!(!endpoint.local && !endpoint.takes_seed);
    assert!(endpoint.price.is_some() && endpoint.output_rights.is_some());
    let terms = format!("{:?}", endpoint.usage_terms);
    for part in ["paid plan", "elevenlabs.io", "sold or shared by itself"] {
        assert!(terms.contains(part), "{part}: {terms}");
    }
    assert!(!provider.can_resume());
    assert_eq!(provider.jobs_at_once(), Some(3));
}

#[tokio::test]
async fn a_failure_without_a_key_names_the_key() {
    let vendor = made();
    let provider = elevenlabs_with(vendor.port(), None);
    let workspace = Workspace::new();

    let refused = provider
        .submit(&endpoint(&*provider), &sound(PROMPT), &workspace.workspace)
        .await
        .unwrap_err();

    assert_eq!(refused.kind(), Some(FailureKind::BadKey));
    assert!(
        refused
            .to_string()
            .contains("no ElevenLabs Provider Key is set"),
        "{refused}"
    );
    assert!(vendor.requests().is_empty());
}

/// Core paces every Job at ElevenLabs by it, so the adapter doesn't wait.
#[tokio::test]
async fn a_request_told_to_wait_says_for_how_long() {
    let vendor = made();
    vendor.script(SOUND, [Fault::busy(3)]);
    let provider = elevenlabs(vendor.port());
    let workspace = Workspace::new();

    let refused = provider
        .submit(&endpoint(&*provider), &sound(PROMPT), &workspace.workspace)
        .await
        .unwrap_err();

    assert_eq!(refused.kind(), Some(FailureKind::Overloaded));
    assert_eq!(workspace.reported.waits(), [Duration::from_secs(3)]);
    assert_eq!(vendor.requests().len(), 1);
}

#[tokio::test]
async fn an_error_never_holds_the_key() {
    let vendor = made();
    let quoting = Fault::Answer(Answer {
        status: 401,
        headers: BTreeMap::new(),
        body: Some(Body::Json(
            json!({ "detail": { "message": format!("no such key: {KEY}") } }),
        )),
    });
    vendor.script(SOUND, [quoting]);
    let provider = elevenlabs(vendor.port());

    let refused = provider
        .submit(
            &endpoint(&*provider),
            &sound(PROMPT),
            &Workspace::new().workspace,
        )
        .await
        .unwrap_err();

    assert!(refused.to_string().contains("no such key"), "{refused}");
    assert_eq!(leaks(format!("{refused:?} {refused}").as_bytes()), None);
}

/// Anything over the longest sound is no sound of ElevenLabs', and it may
/// have been billed all the same.
#[tokio::test]
async fn an_answer_without_end_is_given_up() {
    let vendor = made();
    vendor.script(SOUND, [Fault::Endless]);
    let provider = elevenlabs(vendor.port());
    let workspace = Workspace::new();
    let half = Rational::new(1, 2).ok();

    let given_up = provider
        .submit(
            &endpoint(&*provider),
            &sound_of(PROMPT, half),
            &workspace.workspace,
        )
        .await;

    assert!(
        matches!(given_up, Err(ProviderError::Unanswered { .. })),
        "{given_up:?}"
    );
    assert!(workspace.is_empty());
}
