//! Ticket #269: speech and ready-made voices on ElevenLabs.
//!
//! Covers `eleven_v4` and `eleven_v4_turbo` sharing one voice set, character
//! timings becoming word timings (including `[whispers]` exclusion and CJK
//! scripts), plan-based output format selection and step-down, ready-made voice
//! listing and sample playback (never becoming an Asset), and typed Provider
//! errors, both in process and over JSON-RPC against `studio-app --headless`.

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
    Capability, Date, Error, FailureKind, JobRequest, MediaSpec, ParamValue, PlaybackSource,
    ProviderError, ProviderId, ProviderVoice, Rational, RoutingPolicy, RoutingPreset, UsageTerms,
    VoiceChoice, VoiceSet, VoiceSource, WORDS_PARAM,
};
use studio_ml::ELEVENLABS;
use studio_ml::loopback::{Loopback, Recording, scan_recordings};

const V4: &str = "elevenlabs/eleven-v4";
const V4_TURBO: &str = "elevenlabs/eleven-v4-turbo";
const VOICE_ADA: &str = "voice_ada";

type Check = fn(&mut dyn Studio, &Path, &Loopback);

fn in_process(vendor: Loopback, check: Check) {
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(vendor.port()));
    check(&mut InProcess::new(&root.engine), root.bundles(), &vendor);
}

fn over_json_rpc(vendor: Loopback, check: Check) {
    let port = vendor.port().to_string();
    let flags = ["--test-loopback-port", &port];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles(), &vendor);
}

fn elevenlabs_only(film: &mut Film<'_>, preset: RoutingPreset) {
    film.send(Command::SetRoutingPolicy {
        project: film.project,
        policy: RoutingPolicy {
            preset,
            allowed_providers: Some(BTreeSet::from([ProviderId(ELEVENLABS.to_owned())])),
            ..RoutingPolicy::default()
        },
    });
}

fn add_bound_voice(film: &mut Film<'_>, name: &str, voice_id: &str) -> studio_core::VoiceId {
    let Reply::VoiceCreated { voice, .. } = film.send(Command::CreateVoice {
        project: film.project,
        name: name.to_owned(),
    }) else {
        panic!("expected VoiceCreated");
    };
    film.send(Command::AddVoiceBinding {
        project: film.project,
        voice,
        of: ProviderVoice {
            provider: ProviderId(ELEVENLABS.to_owned()),
            set: None,
            voice_id: voice_id.to_owned(),
        },
    });
    voice
}

fn speak_walk(studio: &mut dyn Studio, bundles: &Path, vendor: &Loopback) {
    studio
        .request(Request::new(set(ELEVENLABS, KEY)))
        .expect("set ElevenLabs key");

    // 1. Check catalog entries for eleven_v4 and eleven_v4_turbo.
    let Reply::Endpoints { endpoints, .. } = studio
        .request(Request::new(Command::ListEndpoints {
            capability: Capability::TextToSpeech,
            project: None,
        }))
        .expect("list TTS endpoints")
    else {
        panic!("expected Endpoints");
    };
    let el_endpoints: Vec<_> = endpoints
        .iter()
        .filter(|e| e.provider.0 == ELEVENLABS)
        .collect();
    let v4 = el_endpoints
        .iter()
        .find(|e| e.id.0 == V4)
        .expect("eleven_v4 in catalog");
    let turbo = el_endpoints
        .iter()
        .find(|e| e.id.0 == V4_TURBO)
        .expect("eleven_v4_turbo in catalog");

    assert_eq!(v4.limits.speech.own_voices, Some(VoiceSet { name: None }));
    assert_eq!(
        v4.limits.speech.own_voices, turbo.limits.speech.own_voices,
        "one binding serves both models"
    );
    assert_eq!(v4.limits.speech.longest_text, Some(100_000));
    assert!(v4.limits.speech.words && turbo.limits.speech.words);
    assert!(v4.limits.speech.languages.len() >= 90);
    assert!(matches!(
        v4.usage_terms,
        Some(UsageTerms::Restricted { .. })
    ));
    assert!(matches!(
        turbo.usage_terms,
        Some(UsageTerms::Restricted { .. })
    ));
    let checked = Date::new(2027, 1, 1).unwrap();
    assert_eq!(v4.price.as_ref().unwrap().checked, checked);
    assert_eq!(turbo.price.as_ref().unwrap().checked, checked);
    assert!(v4.retirement.is_none() && turbo.retirement.is_none());

    // 2. Speak `[whispers] Hello, world!` on eleven_v4 (Quality preset, Pro plan -> WAV 48kHz).
    let mut film = Film::new(studio, bundles, 24, (1080, 1920));
    elevenlabs_only(&mut film, RoutingPreset::Quality);
    let voice = add_bound_voice(&mut film, "Ada", VOICE_ADA);
    let line = film.add(
        "prompt",
        [(
            "text",
            ParamValue::Text("[whispers] Hello, world!".to_owned()),
        )],
    );
    let speak = film.add(
        "text_to_speech",
        [
            ("voice", ParamValue::Voice(Some(VoiceChoice::Voice(voice)))),
            ("language", ParamValue::Text("en".to_owned())),
            (WORDS_PARAM, ParamValue::Bool(true)),
        ],
    );
    film.connect((line, "text"), (speak, "text"));
    film.set_output(speak);

    assert_eq!(film.run(), RunOutcome::Succeeded);

    // Verify tag sent unchanged in the request body.
    let tts_req = vendor
        .requests()
        .into_iter()
        .find(|req| req.url.path().contains("/v1/text-to-speech/"))
        .expect("TTS request sent");
    let body: serde_json::Value = serde_json::from_slice(&tts_req.body).unwrap();
    assert_eq!(body["text"], "[whispers] Hello, world!");
    assert_eq!(body["model_id"], "eleven_v4");
    assert!(
        tts_req
            .url
            .query()
            .unwrap()
            .contains("output_format=wav_48000")
    );

    // Verify WAV 48kHz audio asset and word timings excluding `[whispers]`.
    let [(MediaSpec::Audio(audio), _)] = &film.assets()[..] else {
        panic!("expected one speech audio asset");
    };
    assert_eq!(audio.sample_rate, 48_000);
    let Reply::Takes { takes, .. } = film.send(Command::ListTakes {
        project: film.project,
        owner: film.shot.into(),
    }) else {
        panic!("expected Takes");
    };
    let words = takes.last().unwrap().outputs[0]
        .words
        .as_ref()
        .expect("Take carries word timings");
    let texts: Vec<_> = words.words().iter().map(|w| w.text.as_str()).collect();
    assert_eq!(texts, ["Hello,", "world!"]);

    // 3. Switch to Economy preset with the SAME binding -> routes to eleven_v4_turbo!
    elevenlabs_only(&mut film, RoutingPreset::Economy);
    film.send(Command::SetParam {
        project: film.project,
        owner: film.shot.into(),
        node: line,
        name: "text".to_owned(),
        value: Some(ParamValue::Text("Hello, world!".to_owned())),
    });
    assert_eq!(film.run(), RunOutcome::Succeeded);
    let jobs = film.jobs();
    assert_eq!(jobs.last().unwrap().ran_on.0, V4_TURBO);

    // 4. Chinese text (spaceless script) on eleven_v4 produces timed words.
    elevenlabs_only(&mut film, RoutingPreset::Quality);
    film.send(Command::SetParam {
        project: film.project,
        owner: film.shot.into(),
        node: line,
        name: "text".to_owned(),
        value: Some(ParamValue::Text("你好，世界！".to_owned())),
    });
    film.send(Command::SetParam {
        project: film.project,
        owner: film.shot.into(),
        node: speak,
        name: "language".to_owned(),
        value: Some(ParamValue::Text("zh".to_owned())),
    });
    assert_eq!(film.run(), RunOutcome::Succeeded);
    let Reply::Takes { takes, .. } = film.send(Command::ListTakes {
        project: film.project,
        owner: film.shot.into(),
    }) else {
        panic!("expected Takes");
    };
    let cjk_words = takes.last().unwrap().outputs[0]
        .words
        .as_ref()
        .expect("CJK word timings");
    let cjk_texts: Vec<_> = cjk_words.words().iter().map(|w| w.text.as_str()).collect();
    assert_eq!(cjk_texts, ["你", "好，", "世", "界！"]);
}

#[test]
fn speech_with_words_tags_and_shared_voices_in_process() {
    let vendor = Loopback::replay([Recording::load("elevenlabs/speech_made")]);
    in_process(vendor, speak_walk);
}

#[test]
fn speech_with_words_tags_and_shared_voices_over_json_rpc() {
    let vendor = Loopback::replay([Recording::load("elevenlabs/speech_made")]);
    over_json_rpc(vendor, speak_walk);
}

#[test]
fn restricted_key_steps_down_to_allowed_output_format() {
    let vendor = Loopback::replay([Recording::load("elevenlabs/speech_tier_stepdown")]);
    in_process(vendor, |studio, bundles, vendor| {
        studio.request(Request::new(set(ELEVENLABS, KEY))).unwrap();
        let mut film = Film::new(studio, bundles, 24, (1080, 1920));
        elevenlabs_only(&mut film, RoutingPreset::Quality);
        let voice = add_bound_voice(&mut film, "Ada", VOICE_ADA);
        let line = film.add(
            "prompt",
            [("text", ParamValue::Text("Step down test".to_owned()))],
        );
        let speak = film.add(
            "text_to_speech",
            [("voice", ParamValue::Voice(Some(VoiceChoice::Voice(voice))))],
        );
        film.connect((line, "text"), (speak, "text"));
        film.set_output(speak);

        assert_eq!(film.run(), RunOutcome::Succeeded);

        let formats: Vec<String> = vendor
            .requests()
            .into_iter()
            .filter(|r| r.url.path().contains("/v1/text-to-speech/"))
            .map(|r| r.url.query().unwrap_or_default().to_owned())
            .collect();
        assert_eq!(
            formats,
            [
                "output_format=wav_48000",
                "output_format=mp3_44100_192",
                "output_format=mp3_44100_128",
            ]
        );
        let [(MediaSpec::Audio(audio), _)] = &film.assets()[..] else {
            panic!("expected one MP3 asset");
        };
        assert_eq!(audio.codec, "mp3");
    });
}

fn voices_and_sample_walk(studio: &mut dyn Studio, bundles: &Path, vendor: &Loopback) {
    // Without a key, listing ready-made voices reports ProviderKeyMissing.
    let missing = studio
        .request(Request::new(Command::ListProviderVoices {
            provider: ProviderId(ELEVENLABS.to_owned()),
        }))
        .unwrap_err();
    assert_eq!(
        missing,
        Error::ProviderKeyMissing {
            provider: ProviderId(ELEVENLABS.to_owned()),
        }
    );

    studio.request(Request::new(set(ELEVENLABS, KEY))).unwrap();
    let mut film = Film::new(studio, bundles, 24, (1080, 1920));
    let Reply::Snapshot { snapshot: before } = film
        .studio
        .request(Request::new(Command::Snapshot {
            project: film.project,
        }))
        .unwrap()
    else {
        panic!("expected Snapshot");
    };

    let Reply::ProviderVoices { provider, voices } = film
        .studio
        .request(Request::new(Command::ListProviderVoices {
            provider: ProviderId(ELEVENLABS.to_owned()),
        }))
        .expect("list ready-made voices")
    else {
        panic!("expected ProviderVoices");
    };
    assert_eq!(provider.0, ELEVENLABS);
    assert_eq!(voices.len(), 2);
    assert_eq!(voices[0].name, "Ada");
    assert_eq!(
        voices[0].description.as_deref(),
        Some("Warm, steady narrator voice.")
    );
    assert!(voices[0].has_sample);
    assert_eq!(voices[1].name, "Bram");
    assert!(!voices[1].has_sample);

    // No raw URLs leak into the wire JSON.
    let serialized = serde_json::to_string(&voices).unwrap();
    assert!(!serialized.contains("https://"), "{serialized}");

    // Play Ada's sample: succeeds, creates NO Asset, bumps NO revision, and
    // does NOT send the ElevenLabs API key to the sample CDN host.
    let Reply::PlaybackStarted { stream } = film
        .studio
        .request(Request::new(Command::StartPlayback {
            project: film.project,
            source: PlaybackSource::VoiceSample {
                voice: voices[0].voice.clone(),
            },
            start: Rational::ZERO,
            range: None,
            looping: false,
            paused: true,
        }))
        .expect("start voice sample playback")
    else {
        panic!("expected PlaybackStarted");
    };
    film.studio
        .request(Request::new(Command::StopPlayback {
            project: film.project,
            stream,
        }))
        .unwrap();

    let Reply::Snapshot { snapshot: after } = film
        .studio
        .request(Request::new(Command::Snapshot {
            project: film.project,
        }))
        .unwrap()
    else {
        panic!("expected Snapshot");
    };
    assert_eq!(after.revision, before.revision, "no revision bump");
    assert!(after.project.assets.is_empty(), "samples are never Assets");
    assert!(film.jobs().is_empty(), "listing and samples cost no Jobs");

    let sample_req = vendor
        .requests()
        .into_iter()
        .find(|r| r.url.host_str() == Some("storage.googleapis.com"))
        .expect("sample downloaded from CDN");
    assert_eq!(
        sample_req.key_header(),
        None,
        "API key must never go to sample CDN host"
    );
}

#[test]
fn ready_made_voices_and_samples_in_process() {
    let vendor = Loopback::replay([Recording::load("elevenlabs/voices_listed")]);
    in_process(vendor, voices_and_sample_walk);
}

#[test]
fn ready_made_voices_and_samples_over_json_rpc() {
    let vendor = Loopback::replay([Recording::load("elevenlabs/voices_listed")]);
    over_json_rpc(vendor, voices_and_sample_walk);
}

#[test]
fn provider_errors_become_typed_failures_without_leaking_keys() {
    let vendor = Loopback::replay([Recording::load("elevenlabs/speech_errors")]);
    let provider = elevenlabs(vendor.port());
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

#[test]
fn all_checked_in_recordings_have_no_secrets_or_personal_data() {
    let findings = scan_recordings(&Recording::folder());
    assert!(findings.is_empty(), "found secrets: {findings:#?}");
}
