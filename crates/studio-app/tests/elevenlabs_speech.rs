//! Ticket #269: speech on ElevenLabs, and its ready-made voices, in process and
//! over JSON-RPC against `studio-app --headless`. The answers are written from
//! ElevenLabs' documentation.

mod common;

use std::collections::BTreeSet;
use std::path::Path;

use common::TestRoot;
use common::elevenlabs::elevenlabs;
use common::film::Film;
use common::headless::Headless;
use common::jobs::Workspace;
use common::secrecy::{KEY, leaks, set};
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Reply, Request, RunOutcome};
use studio_core::{
    Capability, Date, Error, FailureKind, FrameStreamId, JobRequest, MediaSpec, NodeId, ParamValue,
    PlaybackSource, ProviderError, ProviderId, ProviderVoice, Rational, Reach, ReadyMadeVoice,
    RoutingPolicy, UsageTerms, VoiceChoice, VoiceSet, VoiceSource, WORDS_PARAM,
};
use studio_ml::ELEVENLABS;
use studio_ml::loopback::{Fault, Loopback, Recording};

const V4: &str = "elevenlabs/eleven-v4";
const V4_TURBO: &str = "elevenlabs/eleven-v4-turbo";

type Check = fn(&mut dyn Studio, &Path, &Loopback);

fn in_process(server: Loopback, check: Check) {
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(server.port()));
    check(&mut InProcess::new(&root.engine), root.bundles(), &server);
}

fn over_json_rpc(server: Loopback, check: Check) {
    let port = server.port().to_string();
    let flags = ["--test-loopback-port", &port];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles(), &server);
}

/// The project speaks with ElevenLabs alone.
fn elevenlabs_only(film: &mut Film<'_>, reach: Reach) {
    film.send(Command::SetRoutingPolicy {
        project: film.project,
        policy: RoutingPolicy {
            reach,
            allowed_providers: Some(BTreeSet::from([ProviderId(ELEVENLABS.to_owned())])),
            ..RoutingPolicy::default()
        },
    });
}

/// A film on ElevenLabs with a Voice that is bound there, and a line for it to
/// speak. Gives the Nodes of the text and of the speech.
fn speaking<'a>(studio: &'a mut dyn Studio, bundles: &Path, text: &str) -> (Film<'a>, [NodeId; 2]) {
    studio.request(Request::new(set(ELEVENLABS, KEY))).unwrap();
    let mut film = Film::new(studio, bundles, 24, (1080, 1920));
    elevenlabs_only(&mut film, Reach::Any);
    let voice = film.create_voice("Ada");
    let added = film.send(Command::AddVoiceBinding {
        project: film.project,
        voice,
        of: of_elevenlabs("voice_ada"),
    });
    assert!(matches!(added, Reply::Applied { .. }), "{added:?}");
    let line = film.add("prompt", [("text", ParamValue::Text(text.to_owned()))]);
    let voice = ParamValue::Voice(Some(VoiceChoice::Voice(voice)));
    let speech = film.add("text_to_speech", [("voice", voice)]);
    film.connect((line, "text"), (speech, "text"));
    film.set_output(speech);
    (film, [line, speech])
}

fn of_elevenlabs(voice_id: &str) -> ProviderVoice {
    ProviderVoice {
        provider: ProviderId(ELEVENLABS.to_owned()),
        set: None,
        voice_id: voice_id.to_owned(),
    }
}

/// The words of the newest Take, if it has any.
fn words(film: &mut Film<'_>) -> Option<Vec<String>> {
    let [take] = &film.newest_take()[..] else {
        panic!("a Take of speech has one output");
    };
    let words = take.words.as_ref()?.words().iter();
    Some(words.map(|word| word.text.clone()).collect())
}

/// What was asked of ElevenLabs' speech: the query and the body of each
/// request.
fn asked(server: &Loopback) -> Vec<(String, serde_json::Value)> {
    let requests = server.requests().into_iter();
    requests
        .filter(|request| request.url.path().contains("/v1/text-to-speech/"))
        .map(|request| {
            let query = request.url.query().unwrap_or_default().to_owned();
            (query, serde_json::from_slice(&request.body).unwrap())
        })
        .collect()
}

#[test]
fn both_models_are_in_the_catalog_with_one_set_of_voices() {
    let provider = elevenlabs(Loopback::nobody());
    let endpoints = provider.endpoints().into_iter();
    let speech: Vec<_> = endpoints
        .filter(|endpoint| endpoint.capabilities == [Capability::TextToSpeech])
        .collect();

    let ids: Vec<_> = speech.iter().map(|endpoint| &endpoint.id.0).collect();
    assert_eq!(ids, [V4, V4_TURBO]);
    for endpoint in &speech {
        let limits = &endpoint.limits.speech;
        assert_eq!(limits.own_voices, Some(VoiceSet { name: None }));
        assert_eq!(limits.longest_text, Some(10_000));
        assert!(limits.words);
        assert!(limits.languages.len() >= 90);
        let Some(UsageTerms::Restricted { note }) = &endpoint.usage_terms else {
            panic!("{:?}", endpoint.usage_terms);
        };
        assert!(
            note.contains("Free plan") && note.contains("192 kbit/s"),
            "{note}"
        );
        let price = endpoint.price.as_ref().unwrap();
        assert_eq!(price.checked, Date::new(2027, 1, 1).unwrap());
        assert_eq!(endpoint.retirement, None);
    }
}

fn speaks(studio: &mut dyn Studio, bundles: &Path, server: &Loopback) {
    let (mut film, [line, speech]) = speaking(studio, bundles, "[whispers] Hello, world!");
    film.set_param(speech, "language", Some(ParamValue::Text("en".to_owned())));
    film.set_param(speech, WORDS_PARAM, Some(ParamValue::Bool(true)));
    film.pin(speech, V4);

    assert_eq!(film.run(), RunOutcome::Succeeded);

    // The tag goes there as it is, and comes back in no word.
    let (query, body) = asked(server).remove(0);
    assert_eq!(body["text"], "[whispers] Hello, world!");
    assert_eq!(body["model_id"], "eleven_v4");
    assert_eq!(query, "output_format=wav_48000");
    assert_eq!(words(&mut film).unwrap(), ["Hello,", "world!"]);
    let [(MediaSpec::Audio(sound), _)] = &film.assets()[..] else {
        panic!("one sound was made");
    };
    assert_eq!(sound.sample_rate, 48_000);

    // The same binding speaks on the other Model.
    film.pin(speech, V4_TURBO);
    let text = |text: &str| Some(ParamValue::Text(text.to_owned()));
    film.set_param(line, "text", text("Hello, world!"));
    assert_eq!(film.run(), RunOutcome::Succeeded);
    assert_eq!(film.jobs().last().unwrap().ran_on.0, V4_TURBO);

    film.pin(speech, V4);
    film.set_param(line, "text", text("你好，世界！"));
    film.set_param(speech, "language", text("zh"));
    assert_eq!(film.run(), RunOutcome::Succeeded);
    assert_eq!(words(&mut film).unwrap(), ["你好，", "世界！"]);

    // A sigh is no word, and still a sound that was paid for.
    film.set_param(line, "text", text("[sighs]"));
    film.set_param(speech, "language", text("en"));
    film.set_param(speech, WORDS_PARAM, None);
    assert_eq!(film.run(), RunOutcome::Succeeded);
    assert_eq!(words(&mut film), None);
}

#[test]
fn it_speaks_in_process() {
    let server = Loopback::replay([Recording::load("elevenlabs/speech_made")]);
    in_process(server, speaks);
}

#[test]
fn it_speaks_over_json_rpc() {
    let server = Loopback::replay([Recording::load("elevenlabs/speech_made")]);
    over_json_rpc(server, speaks);
}

/// The key may not tell the account's plan here, so the best is tried first.
#[test]
fn a_plan_without_the_best_format_gets_the_best_it_has() {
    let server = Loopback::replay([Recording::load("elevenlabs/speech_tier_stepdown")]);
    in_process(server, |studio, bundles, server| {
        let (mut film, [_, speech]) = speaking(studio, bundles, "Step down test");
        film.pin(speech, V4);

        assert_eq!(film.run(), RunOutcome::Succeeded);

        let formats: Vec<_> = asked(server).into_iter().map(|(query, _)| query).collect();
        assert_eq!(
            formats,
            [
                "output_format=wav_48000",
                "output_format=mp3_44100_192",
                "output_format=mp3_44100_128",
            ]
        );
        let [(MediaSpec::Audio(sound), _)] = &film.assets()[..] else {
            panic!("one sound was made");
        };
        assert_eq!(sound.codec, "mp3");
    });
}

/// Nobody knows whether it was made and billed.
#[test]
fn speech_that_may_have_been_made_is_not_asked_for_again() {
    let server = Loopback::replay([Recording::load("elevenlabs/speech_made")]);
    server.script("/v1/text-to-speech/", [Fault::status(500, [])]);
    in_process(server, |studio, bundles, server| {
        let (mut film, [_, speech]) = speaking(studio, bundles, "Hello, world!");
        film.pin(speech, V4);

        film.run_in_vain();

        assert_eq!(asked(server).len(), 1);
    });
}

/// Starts to play the sample of `voice`.
fn play(film: &mut Film<'_>, voice: &ProviderVoice) -> Result<FrameStreamId, Error> {
    let source = PlaybackSource::VoiceSample {
        voice: voice.clone(),
    };
    let started = film.studio.request(Request::new(Command::StartPlayback {
        project: film.project,
        source,
        start: Rational::ZERO,
        range: None,
        looping: false,
        paused: true,
    }))?;
    let Reply::PlaybackStarted { stream } = started else {
        panic!("expected PlaybackStarted, got {started:?}");
    };
    Ok(stream)
}

fn stop(film: &mut Film<'_>, stream: FrameStreamId) {
    film.send(Command::StopPlayback {
        project: film.project,
        stream,
    });
}

fn lists_voices_and_plays_samples(studio: &mut dyn Studio, bundles: &Path, server: &Loopback) {
    let provider = ProviderId(ELEVENLABS.to_owned());
    let list = || {
        Request::new(Command::ListProviderVoices {
            provider: provider.clone(),
        })
    };
    let missing = Error::ProviderKeyMissing {
        provider: provider.clone(),
    };
    assert_eq!(studio.request(list()).unwrap_err(), missing);
    studio.request(Request::new(set(ELEVENLABS, KEY))).unwrap();

    let mut film = Film::new(studio, bundles, 24, (1080, 1920));
    let before = film.snapshot();
    let listed = film.studio.request(list()).unwrap();
    let Reply::ProviderVoices { voices, .. } = &listed else {
        panic!("expected ProviderVoices, got {listed:?}");
    };

    let told = |voice: &ReadyMadeVoice| {
        let description = voice.description.clone().unwrap();
        (voice.name.clone(), description, voice.has_sample)
    };
    let ada = (
        "Ada".to_owned(),
        "Warm, steady narrator voice.".to_owned(),
        true,
    );
    // He has no description, and only says what he is like.
    let bram = ("Bram".to_owned(), "Dutch, middle aged".to_owned(), false);
    assert_eq!(voices.iter().map(told).collect::<Vec<_>>(), [ada, bram]);
    // A sample's URL may be signed.
    let serialized = serde_json::to_string(&listed).unwrap();
    assert!(!serialized.contains("https://"), "{serialized}");

    let stream = play(&mut film, &voices[0].voice).unwrap();
    stop(&mut film, stream);
    // It is kept, and isn't downloaded again.
    let stream = play(&mut film, &voices[0].voice).unwrap();
    stop(&mut film, stream);

    let after = film.snapshot();
    assert_eq!(after.revision, before.revision);
    assert!(
        after.project.assets.is_empty(),
        "a sample is never an Asset"
    );
    assert!(film.jobs().is_empty(), "nothing of it is a Job");
    let requests = server.requests().into_iter();
    let samples: Vec<_> = requests
        .filter(|request| request.url.path().ends_with(".mp3"))
        .collect();
    assert_eq!(samples.len(), 1);
    assert_eq!(
        samples[0].key_header(),
        None,
        "the key is for ElevenLabs alone"
    );
}

#[test]
fn it_lists_voices_and_plays_samples_in_process() {
    let server = Loopback::replay([Recording::load("elevenlabs/voices_listed")]);
    in_process(server, lists_voices_and_plays_samples);
}

#[test]
fn it_lists_voices_and_plays_samples_over_json_rpc() {
    let server = Loopback::replay([Recording::load("elevenlabs/voices_listed")]);
    over_json_rpc(server, lists_voices_and_plays_samples);
}

#[test]
fn a_sample_whose_url_has_run_out_is_looked_up_again() {
    let server = Loopback::replay([Recording::load("elevenlabs/voices_listed")]);
    server.script("/sample.mp3", [Fault::status(403, [])]);
    in_process(server, |studio, bundles, server| {
        studio.request(Request::new(set(ELEVENLABS, KEY))).unwrap();
        let mut film = Film::new(studio, bundles, 24, (1080, 1920));
        film.send(Command::ListProviderVoices {
            provider: ProviderId(ELEVENLABS.to_owned()),
        });

        let stream = play(&mut film, &of_elevenlabs("voice_ada")).unwrap();
        stop(&mut film, stream);

        let last = server.requests().pop().unwrap();
        assert!(last.url.path().ends_with("/sample-2.mp3"), "{}", last.url);
    });
}

/// The host of the samples knows nothing about the key.
#[test]
fn a_sample_that_is_refused_says_nothing_about_the_key() {
    let server = Loopback::replay([Recording::load("elevenlabs/voices_listed")]);
    server.script("/sample", [Fault::status(403, [])]);
    in_process(server, |studio, bundles, _| {
        studio.request(Request::new(set(ELEVENLABS, KEY))).unwrap();
        let mut film = Film::new(studio, bundles, 24, (1080, 1920));

        let refused = play(&mut film, &of_elevenlabs("voice_ada")).unwrap_err();

        let why = refused.to_string();
        assert!(why.contains("status 403") && !why.contains("Key"), "{why}");
    });
}

#[test]
fn a_project_that_stays_on_this_machine_plays_no_sample() {
    let server = Loopback::replay([Recording::load("elevenlabs/voices_listed")]);
    in_process(server, |studio, bundles, server| {
        studio.request(Request::new(set(ELEVENLABS, KEY))).unwrap();
        let mut film = Film::new(studio, bundles, 24, (1080, 1920));
        elevenlabs_only(&mut film, Reach::LocalOnly);

        let refused = play(&mut film, &of_elevenlabs("voice_ada")).unwrap_err();

        assert!(refused.to_string().contains("Routing Policy"), "{refused}");
        assert!(server.requests().is_empty());
    });
}

#[test]
fn listing_voices_with_an_invalid_key_returns_a_typed_error() {
    let server = Loopback::replay([Recording::load("elevenlabs/voices_listed")]);
    server.script("/v2/voices", [Fault::status(401, [])]);
    in_process(server, |studio, _, _| {
        studio.request(Request::new(set(ELEVENLABS, KEY))).unwrap();
        let err = studio
            .request(Request::new(Command::ListProviderVoices {
                provider: ProviderId(ELEVENLABS.to_owned()),
            }))
            .unwrap_err();
        assert!(
            matches!(
                err,
                Error::VoicesUnavailable {
                    kind: Some(FailureKind::BadKey),
                    ..
                }
            ),
            "expected typed BadKey VoicesUnavailable, got {err:?}"
        );
    });
}

#[test]
fn provider_errors_become_typed_failures_without_leaking_keys() {
    let server = Loopback::replay([Recording::load("elevenlabs/speech_errors")]);
    let provider = elevenlabs(server.port());
    let endpoint = provider
        .endpoints()
        .into_iter()
        .find(|e| e.id.0 == V4)
        .unwrap();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    for (voice_id, expected_kind) in [
        ("voice_missing", FailureKind::InvalidRequest),
        ("voice_quota", FailureKind::NoCredit),
        ("voice_badkey", FailureKind::BadKey),
        ("voice_noperm", FailureKind::BadKey),
        ("voice_noplan", FailureKind::NoCredit),
    ] {
        let workspace = Workspace::new();
        let request = JobRequest::TextToSpeech {
            text: "Check errors".to_owned(),
            voice: VoiceSource::Id(voice_id.to_owned()),
            language: None,
            seed: 0,
        };
        let err = runtime
            .block_on(provider.submit(&endpoint, &request, &workspace.workspace))
            .expect_err("expected typed Provider error");
        let ProviderError::Failed(failure) = err else {
            panic!("expected Failed for {voice_id}, got {err:?}");
        };
        assert_eq!(failure.kind, Some(expected_kind), "{voice_id}: {failure}");
        assert!(leaks(failure.reason.as_bytes()).is_none(), "{failure}");
    }
}
