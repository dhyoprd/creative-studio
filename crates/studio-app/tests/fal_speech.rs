//! Ticket #271: lines spoken by fal's Chatterbox like somebody in a recording,
//! in process and over JSON-RPC against `studio-app --headless`. The answers
//! are written from fal's documentation. `provider_contract.rs` has what every
//! Endpoint must do.

mod common;

use std::path::Path;

use common::TestRoot;
use common::fal::{
    SPEECH_ENDPOINT, TURBO_SPEECH_ENDPOINT, file_at, recordings, speak_on, uploaded_to,
};
use common::film::Film;
use common::headless::Headless;
use common::secrecy::{KEY, set};
use common::sounds::{RATE, compiled, refusals, write};
use common::spoken::{cast, in_16_bits, needs, refer, take};
use common::studio::{InProcess, Studio};
use serde_json::{Value, json};
use studio_core::api::{Command, Request};
use studio_core::{
    CompileError, LimitUnmet, NodeId, ParamValue, ProviderId, ProviderVoice, Rational,
    RejectionReason, RunNeed, SoundLayout, VoiceChoice, VoiceGap, VoiceId, WORDS_PARAM,
};
use studio_ml::loopback::{Body, Loopback, Received, Recording};
use studio_ml::{ELEVENLABS, FAL};

/// In the URL of what begins an upload, and of no other request.
const INITIATE: &str = "storage/upload/initiate";

/// What each of them says, and on which Endpoint.
const LINES: [(&str, &str); 3] = [
    ("Nobody has lit the lamp for years.", TURBO_SPEECH_ENDPOINT),
    ("Then who lit it tonight?", SPEECH_ENDPOINT),
    ("The sea did.", TURBO_SPEECH_ENDPOINT),
];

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

/// A film of a user who has a fal key and nothing else.
fn film<'a>(studio: &'a mut dyn Studio, bundles: &Path) -> Film<'a> {
    studio.request(Request::new(set(FAL, KEY))).unwrap();
    Film::new(studio, bundles, 24, (1080, 1920))
}

/// The server as it is for [`LINES`] and two recordings of somebody, whichever
/// of these it gets first.
fn server() -> Loopback {
    let mut answers = Vec::new();
    let mut of_a_line = recordings(["fal/speech_made"; 6]).into_iter();
    let mut uploads = recordings(["fal/speech_made"; 2]);
    let links = [0, 1].map(|at| uploaded_to(&uploads[at]));
    for (upload, link) in uploads.iter_mut().zip(&links) {
        upload.exchanges.truncate(2);
        upload.exchanges.push(file_at(link, b"a sound"));
    }
    for (line, endpoint) in LINES {
        for link in &links {
            let mut made = of_a_line.next().unwrap();
            made.exchanges.drain(..2);
            let Some(Body::Json(input)) = &mut made.exchanges[0].request.body else {
                panic!("a submission has an input");
            };
            *input = json!({ "text": line, "seed": u32::MAX, "audio_url": link });
            speak_on(&mut made, endpoint);
            answers.push(made);
        }
    }
    Loopback::replay(
        answers
            .into_iter()
            .chain(uploads)
            .collect::<Vec<Recording>>(),
    )
}

/// A sound of this many seconds, at one `level`.
fn lasting(seconds: f64, level: f32) -> Vec<f32> {
    vec![level; (seconds * f64::from(RATE)) as usize]
}

/// Has `voice` go by these samples, or the part of them between two half
/// seconds.
fn record(
    film: &mut Film<'_>,
    bundles: &Path,
    voice: VoiceId,
    samples: &[f32],
    halves: Option<[i64; 2]>,
) {
    let file = bundles.join(format!("{voice:?}-{}.wav", samples.len()));
    write(&file, SoundLayout::Mono, samples);
    let asset = film.import(&file);
    refer(film, voice, asset, halves);
}

/// Adds a Node in which `choice` says `text`.
fn speaks(film: &mut Film<'_>, choice: VoiceChoice, text: &str) -> NodeId {
    let prompt = film.add("prompt", [("text", ParamValue::Text(text.to_owned()))]);
    let choice = ParamValue::Voice(Some(choice));
    let speech = film.add("text_to_speech", [("voice", choice)]);
    film.connect((prompt, "text"), (speech, "text"));
    film.set_output(speech);
    speech
}

fn sent(server: &Loopback, method: &str, part: &str) -> Vec<Received> {
    let asked =
        |request: &Received| request.method == method && request.url.as_str().contains(part);
    server.requests().into_iter().filter(asked).collect()
}

/// Ana goes by all of a recording and Bo by a part of one, and they speak in
/// one Shot.
fn two_characters_speak_in_one_shot(studio: &mut dyn Studio, bundles: &Path, server: &Loopback) {
    let film = &mut film(studio, bundles);
    let (ana, ana_voice) = cast(film, "Ana");
    let (bo, bo_voice) = cast(film, "Bo");
    let (ana_sounds, bo_sounds) = (lasting(6.0, 0.25), lasting(7.5, 0.5));
    let around = [lasting(0.5, 0.0), bo_sounds.clone(), lasting(4.0, 0.0)].concat();
    record(film, bundles, ana_voice, &ana_sounds, None);
    record(film, bundles, bo_voice, &around, Some([1, 16]));
    let mix = film.add("mix", []);
    for (at, (choice, (line, endpoint))) in [ana, bo, ana].into_iter().zip(LINES).enumerate() {
        let speech = speaks(film, choice, line);
        film.connect((speech, "audio"), (mix, &format!("audio_{}", at + 1)));
        film.set_output(mix);
        let chosen = compiled(film, speech).endpoint.unwrap().id.0;
        assert!([SPEECH_ENDPOINT, TURBO_SPEECH_ENDPOINT].contains(&&*chosen));
        film.pin(speech, endpoint);
    }
    film.set_only_output(mix);

    let asked = needs(film);
    let heard_in = |voice| {
        let of = |need: &&RunNeed| matches!(need, RunNeed::VoiceConsent { voice: of, .. } if *of == voice);
        asked.iter().filter(of).count()
    };
    assert_eq!([ana_voice, bo_voice].map(heard_in), [1, 1], "{asked:?}");
    assert!(server.requests().is_empty(), "nothing leaves before");
    let outputs = take(film, asked);

    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].words, None, "fal says none");
    assert_eq!(
        sent(server, "POST", INITIATE).len(),
        2,
        "one for each sound"
    );
    let uploaded = sent(server, "PUT", "fal.media");
    let link_of = |samples: &[f32]| {
        let bytes = in_16_bits(samples);
        let of = uploaded.iter().filter(|put| put.body == bytes);
        let [put] = &Vec::from_iter(of)[..] else {
            panic!("each is uploaded once, and nothing else of it");
        };
        put.url.as_str().split('?').next().unwrap().to_owned()
    };
    let links = [&ana_sounds, &bo_sounds, &ana_sounds].map(|sounds| link_of(sounds));
    let submitted = sent(server, "POST", "queue.fal.run");
    for ((line, endpoint), link) in LINES.into_iter().zip(links) {
        let said = submitted.iter().filter(|request| {
            let input: Value = serde_json::from_slice(&request.body).unwrap();
            input["text"] == line && input["audio_url"] == link.as_str()
        });
        let paths = Vec::from_iter(said.map(|request| request.url.path()));
        assert_eq!(paths, [format!("/{endpoint}")], "{line}");
    }
}

#[test]
fn two_characters_speak_in_one_shot_in_process() {
    in_process(server(), two_characters_speak_in_one_shot);
}

#[test]
fn two_characters_speak_in_one_shot_over_json_rpc() {
    over_json_rpc(server(), two_characters_speak_in_one_shot);
}

/// What is past the limits of the Endpoint that the only Node is pinned to.
fn unmet(film: &mut Film<'_>) -> LimitUnmet {
    match &refusals(film)[..] {
        [CompileError::LimitUnmet { unmet, .. }] => unmet.clone(),
        other => panic!("expected LimitUnmet, got {other:?}"),
    }
}

/// Why `endpoint` was ruled out for the only Node, which no Endpoint can run.
fn why_not(film: &mut Film<'_>, endpoint: &str) -> RejectionReason {
    let refused = refusals(film);
    let [error] = &refused[..] else {
        panic!("expected one error, got {refused:?}");
    };
    let mut rejected = error.rejected().iter();
    let rejected = rejected.find(|rejected| rejected.endpoint.0 == endpoint);
    rejected
        .unwrap_or_else(|| panic!("{error:?}"))
        .reason
        .clone()
}

fn a_recording_has_to_be_as_long_as_it_says(
    studio: &mut dyn Studio,
    bundles: &Path,
    server: &Loopback,
) {
    let film = &mut film(studio, bundles);
    let (ana, voice) = cast(film, "Ana");
    let speech = speaks(film, ana, LINES[0].0);
    let bounds = [Rational::new(51, 10).unwrap(), Rational::whole(10)];
    for (seconds, why, told) in [
        (
            5,
            VoiceGap::ReferenceTooShort {
                given: Rational::whole(5),
                shortest: bounds[0],
            },
            ["5 s", "5.1 s"],
        ),
        (
            11,
            VoiceGap::ReferenceTooLong {
                given: Rational::whole(11),
                longest: bounds[1],
            },
            ["11 s", "10 s"],
        ),
    ] {
        record(
            film,
            bundles,
            voice,
            &lasting(f64::from(seconds), 0.25),
            None,
        );
        film.pin(speech, SPEECH_ENDPOINT);
        compiled(film, speech);

        film.pin(speech, TURBO_SPEECH_ENDPOINT);
        for length in told {
            assert!(why.to_string().contains(length), "{why}");
        }
        let expected = LimitUnmet::Voice {
            voice,
            name: "Ana".to_owned(),
            why,
        };
        assert_eq!(unmet(film), expected);
    }
    record(film, bundles, voice, &lasting(10.0, 0.25), None);
    compiled(film, speech);
    record(film, bundles, voice, &lasting(61.0, 0.25), Some([40, 56]));
    compiled(film, speech);
    record(film, bundles, voice, &lasting(61.0, 0.25), None);
    film.pin(speech, SPEECH_ENDPOINT);
    let why = unmet(film).to_string();
    assert!(
        why.contains("61 s, and each may last at most 60 s"),
        "{why}"
    );
    assert!(server.requests().is_empty());
}

#[test]
fn a_recording_has_to_be_as_long_as_it_says_in_process() {
    let server = Loopback::replay([]);
    in_process(server, a_recording_has_to_be_as_long_as_it_says);
}

#[test]
fn a_recording_has_to_be_as_long_as_it_says_over_json_rpc() {
    let server = Loopback::replay([]);
    over_json_rpc(server, a_recording_has_to_be_as_long_as_it_says);
}

/// fal has no voice of ElevenLabs', and doesn't say when a word is spoken.
fn what_fal_cannot_do_is_said(studio: &mut dyn Studio, bundles: &Path, server: &Loopback) {
    let film = &mut film(studio, bundles);
    let (bo, voice) = cast(film, "Bo");
    film.send(Command::AddVoiceBinding {
        project: film.project,
        voice,
        of: ProviderVoice {
            provider: ProviderId(ELEVENLABS.to_owned()),
            set: None,
            voice_id: "voice_bo".to_owned(),
        },
    });
    let speech = speaks(film, bo, LINES[1].0);
    let no_recording = LimitUnmet::Voice {
        voice,
        name: "Bo".to_owned(),
        why: VoiceGap::NoReferences,
    };
    for endpoint in [SPEECH_ENDPOINT, TURBO_SPEECH_ENDPOINT] {
        let unmet = no_recording.clone();
        let reason = RejectionReason::LimitUnmet { unmet };
        assert_eq!(why_not(film, endpoint), reason);
    }

    record(film, bundles, voice, &lasting(6.0, 0.5), None);
    compiled(film, speech);
    film.set_param(speech, WORDS_PARAM, Some(ParamValue::Bool(true)));
    for endpoint in [SPEECH_ENDPOINT, TURBO_SPEECH_ENDPOINT] {
        let why = why_not(film, endpoint);
        let unmet = LimitUnmet::Words;
        assert_eq!(why, RejectionReason::LimitUnmet { unmet });
    }
    assert!(server.requests().is_empty());
}

#[test]
fn what_fal_cannot_do_is_said_in_process() {
    in_process(Loopback::replay([]), what_fal_cannot_do_is_said);
}

#[test]
fn what_fal_cannot_do_is_said_over_json_rpc() {
    over_json_rpc(Loopback::replay([]), what_fal_cannot_do_is_said);
}
