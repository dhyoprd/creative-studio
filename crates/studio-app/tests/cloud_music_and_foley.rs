//! Ticket #282: music by ElevenLabs and by fal, and the sound that goes with a
//! video by fal, for a user who has the key of one of them, in process and over
//! JSON-RPC against `studio-app --headless`. The answers are written from their
//! documentation. `provider_contract.rs` has what every Endpoint must do.

mod common;

use std::path::Path;

use common::TestRoot;
use common::elevenlabs;
use common::fal::{
    FOLEY_ENDPOINT, MUSIC_ENDPOINT, PROMPT, copies, fal, foleys, footage, grey, recordings,
    write_greys,
};
use common::film::Film;
use common::headless::Headless;
use common::jobs::{Workspace, decode, media};
use common::secrecy::{KEY, set};
use common::sounds::{compiled, source, why_not};
use common::spoken::{agreeing_to, needs};
use common::studio::{InProcess, Studio};
use serde_json::{Value, json};
use studio_core::api::{Command, Request, RunOutcome};
use studio_core::{
    EndpointId, JobRequest, LimitUnmet, MediaSpec, NodeId, ParamValue, PixelFormat, ProviderId,
    Rational, RejectionReason, RoutingPolicy, RunNeed, UsageTerms,
};
use studio_ml::loopback::{Loopback, Received, Recording};
use studio_ml::{ELEVENLABS, FAL};

/// What `elevenlabs/music_made` is made of.
const STRINGS: &str = "Slow strings, like fog";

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

/// A film of a user who has a key of `provider` and nothing else.
fn film<'a>(studio: &'a mut dyn Studio, bundles: &Path, provider: &str) -> Film<'a> {
    studio.request(Request::new(set(provider, KEY))).unwrap();
    Film::new(studio, bundles, 24, (1080, 1920))
}

/// Turns to a new Cue of music that lasts `seconds`.
fn music(film: &mut Film<'_>, prompt: &str, seconds: Rational) -> NodeId {
    film.owner = film.create_cue(prompt, None).into();
    let music = film.add(
        "text_to_music",
        [("duration", ParamValue::Rational(seconds))],
    );
    prompted(film, music, prompt);
    film.set_output(music);
    music
}

/// Turns to a new Cue of the sound that goes with a video of one second, which
/// has a sound of its own.
fn foley(film: &mut Film<'_>) -> NodeId {
    film.owner = film.create_cue("Foley", None).into();
    let video = source(film, &footage().with_file_name("counter-sound.webm"));
    let foley = film.add("video_to_audio", []);
    film.connect((video, "media"), (foley, "video"));
    film.set_output(foley);
    foley
}

/// Feeds a Prompt Node that says `text` to `node`.
fn prompted(film: &mut Film<'_>, node: NodeId, text: &str) -> NodeId {
    let prompt = film.add("prompt", [("text", ParamValue::Text(text.to_owned()))]);
    film.connect((prompt, "text"), (node, "prompt"));
    prompt
}

fn no_key_of(provider: &str) -> RejectionReason {
    RejectionReason::KeyMissing {
        provider: ProviderId(provider.to_owned()),
    }
}

/// How long the newest Asset is, which has to be a sound alone.
fn made_length(film: &mut Film<'_>) -> Rational {
    match film.assets().pop() {
        Some((MediaSpec::Audio(sound), _)) => sound.duration,
        other => panic!("expected a sound alone, got {other:?}"),
    }
}

fn sent(server: &Loopback, method: &str, part: &str) -> Vec<Received> {
    let asked =
        |request: &Received| request.method == method && request.url.as_str().contains(part);
    server.requests().into_iter().filter(asked).collect()
}

/// What the one submission to `endpoint` of fal's asks for.
fn submitted(server: &Loopback, endpoint: &str) -> Value {
    let [submission] = &sent(server, "POST", endpoint)[..] else {
        panic!("expected one submission");
    };
    serde_json::from_slice(&submission.body).unwrap()
}

fn with_a_key_of_elevenlabs(studio: &mut dyn Studio, bundles: &Path, server: &Loopback) {
    let film = &mut film(studio, bundles, ELEVENLABS);
    let node = music(film, STRINGS, Rational::new(10, 3).unwrap());
    film.set_param(node, "instrumental", Some(ParamValue::Bool(true)));
    let chosen = compiled(film, node);
    assert_eq!(chosen.endpoint.unwrap().id.0, elevenlabs::MUSIC_ENDPOINT);
    assert_eq!(chosen.cost.unwrap().to_string(), "$0.01");

    // Its terms have exceptions, which are told.
    let policy = |commercial_only| Command::SetRoutingPolicy {
        project: film.project,
        policy: RoutingPolicy {
            commercial_only,
            ..RoutingPolicy::default()
        },
    };
    let [strict, given] = [true, false].map(policy);
    film.send(strict);
    let reason = why_not(film, elevenlabs::MUSIC_ENDPOINT);
    let RejectionReason::NotCommercial {
        terms: Some(UsageTerms::Restricted { note }),
        ..
    } = &reason
    else {
        panic!("expected its terms, got {reason:?}");
    };
    for part in ["film", "TV", "radio", "studio games"] {
        assert!(note.contains(part), "{part}: {note}");
        assert!(reason.to_string().contains(part), "{part}: {reason}");
    }
    film.send(given);

    assert_eq!(film.run(), RunOutcome::Succeeded);
    // It takes thousandths, and the music may not be shorter than asked for.
    assert_eq!(made_length(film), Rational::new(3334, 1000).unwrap());
    let [request] = &server.requests()[..] else {
        panic!("expected one request");
    };
    let expected = json!({
        "prompt": STRINGS,
        "model_id": "music_v2_5",
        "force_instrumental": true,
        "music_length_ms": 3334,
    });
    let asked: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(asked, expected);

    // It makes nothing for a video.
    foley(film);
    let reason = why_not(film, FOLEY_ENDPOINT);
    assert_eq!(reason, no_key_of(FAL));
    assert!(reason.to_string().contains("fal has no key"), "{reason}");
    assert_eq!(server.requests().len(), 1);
}

fn elevenlabs_alone() -> Loopback {
    Loopback::replay([Recording::load("elevenlabs/music_made")])
}

#[test]
fn with_a_key_of_elevenlabs_in_process() {
    in_process(elevenlabs_alone(), with_a_key_of_elevenlabs);
}

#[test]
fn with_a_key_of_elevenlabs_over_json_rpc() {
    over_json_rpc(elevenlabs_alone(), with_a_key_of_elevenlabs);
}

/// What it would rather be asked is for the user to read, and to ask for.
fn a_refused_prompt_is_told_with_the_one_suggested(
    studio: &mut dyn Studio,
    bundles: &Path,
    server: &Loopback,
) {
    let film = &mut film(studio, bundles, ELEVENLABS);
    music(film, "Slow strings by somebody famous", Rational::whole(3));

    let told = film.run_in_vain();

    for part in [
        "ElevenLabs refuses this prompt",
        "The prompt refers to an artist",
        "Slow, hazy strings that swell and fade over a quiet harbour",
    ] {
        assert!(told.contains(part), "{part}: {told}");
    }
    assert_eq!(server.requests().len(), 1, "nothing is asked for again");
    assert_eq!(film.takes(), 0);
}

#[test]
fn a_refused_prompt_is_told_with_the_one_suggested_in_process() {
    in_process(
        elevenlabs_alone(),
        a_refused_prompt_is_told_with_the_one_suggested,
    );
}

#[test]
fn a_refused_prompt_is_told_with_the_one_suggested_over_json_rpc() {
    over_json_rpc(
        elevenlabs_alone(),
        a_refused_prompt_is_told_with_the_one_suggested,
    );
}

fn with_a_key_of_fal(studio: &mut dyn Studio, bundles: &Path, server: &Loopback) {
    let film = &mut film(studio, bundles, FAL);
    let node = music(film, PROMPT, Rational::whole(1));
    film.set_param(node, "instrumental", Some(ParamValue::Bool(true)));
    let reason = why_not(film, MUSIC_ENDPOINT);
    let unmet = LimitUnmet::Instrumental;
    assert_eq!(reason, RejectionReason::LimitUnmet { unmet });
    let reason = why_not(film, elevenlabs::MUSIC_ENDPOINT);
    assert_eq!(reason, no_key_of(ELEVENLABS));

    film.set_param(node, "instrumental", None);
    let chosen = compiled(film, node);
    assert_eq!(chosen.endpoint.unwrap().id.0, MUSIC_ENDPOINT);
    assert_eq!(chosen.cost.unwrap().to_string(), "$0.20");
    assert_eq!(film.run(), RunOutcome::Succeeded);
    assert_eq!(made_length(film), Rational::whole(1));
    let expected = json!({ "prompt": PROMPT, "seed": chosen.seed, "seconds_total": 1 });
    assert_eq!(submitted(server, MUSIC_ENDPOINT), expected);

    // The video is the user's own.
    let node = foley(film);
    let prompt = prompted(film, node, &"a gull, ".repeat(300));
    let unmet = LimitUnmet::TextLength {
        given: 2400,
        most: 2000,
    };
    let reason = RejectionReason::LimitUnmet { unmet };
    assert_eq!(why_not(film, FOLEY_ENDPOINT), reason);
    let text = ParamValue::Text(PROMPT.to_owned());
    film.set_param(prompt, "text", Some(text));
    let chosen = compiled(film, node);
    assert_eq!(chosen.cost.unwrap().to_string(), "$0.02");
    let asked = needs(film);
    let [RunNeed::MediaConsent { endpoint, terms }] = &asked[..] else {
        panic!("expected to be asked for the video, got {asked:?}");
    };
    assert_eq!(*endpoint, EndpointId(FOLEY_ENDPOINT.to_owned()));
    assert!(terms.as_ref().is_some_and(|terms| terms.contains("fal")));
    assert!(sent(server, "PUT", "fal.media").is_empty());
    film.start(agreeing_to(asked)).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
    assert_eq!(made_length(film), Rational::whole(1));
    let [copy] = &sent(server, "PUT", "fal.media")[..] else {
        panic!("expected one upload");
    };
    let holds = |codec: &[u8]| copy.body.windows(codec.len()).any(|w| w == codec);
    assert!(holds(b"V_VP9") && !holds(b"A_OPUS"), "its sound stays here");
    let expected = json!({
        "video_url": copy.url.as_str().split('?').next().unwrap(),
        "duration": 1.0,
        "num_samples": 1,
        "preserve_speech": false,
        "seed": chosen.seed,
        "text_prompt": PROMPT,
    });
    assert_eq!(submitted(server, FOLEY_ENDPOINT), expected);
}

fn fal_alone() -> Loopback {
    Loopback::replay(recordings(["fal/music_made", "fal/foley_made"]))
}

#[test]
fn with_a_key_of_fal_in_process() {
    in_process(fal_alone(), with_a_key_of_fal);
}

#[test]
fn with_a_key_of_fal_over_json_rpc() {
    over_json_rpc(fal_alone(), with_a_key_of_fal);
}

/// A recording of a phone or a screen has many Frames a second at times and few
/// at others. What is heard goes with what is seen then, so the copy has every
/// Frame at its own time.
#[tokio::test]
async fn a_video_whose_rate_varies_is_seen_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("phone.mkv");
    write_greys(&video, &[0, 500, 540, 580], 1000);
    let server = Loopback::replay(foleys());
    let provider = fal(server.port());
    let workspace = Workspace::with_inputs(&[&video]);
    let endpoint = common::local::endpoint(&*provider, FOLEY_ENDPOINT);
    let request = JobRequest::VideoToAudio {
        video: media(&video),
        prompt: Some(PROMPT.to_owned()),
        seed: 0,
    };

    let submitted = provider.submit(&endpoint, &request, &workspace.workspace);
    submitted.await.unwrap();

    let copy = dir.path().join("copy.webm");
    std::fs::write(&copy, copies(&server).remove(0)).unwrap();
    let (_, frames) = decode(&copy, PixelFormat::Rgb8);
    assert_eq!(frames.len(), 24);
    for (index, frame) in frames.iter().enumerate() {
        // A Frame starts every 24th of a second.
        let shown = match index * 1000 / 24 {
            0..500 => 0,
            500..540 => 1,
            540..580 => 2,
            _ => 3,
        };
        let middle = frame.data[(24 * 64 + 32) * 3];
        let off = middle.abs_diff(grey(shown));
        assert!(off <= 4, "Frame {index} is {middle}, not {}", grey(shown));
    }
}
