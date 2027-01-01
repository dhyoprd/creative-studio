//! Ticket #281: music from a text and the sound that goes with a video, through
//! the Command/Event API against the test Provider, whose tones tell what it was
//! asked for. The main walk runs in process and over JSON-RPC.

mod common;

use std::path::Path;

use common::film::Film;
use common::headless::Headless;
use common::sounds::{compiled, fixture, read, refusals, source};
use common::spoken::{agreeing_to, needs};
use common::studio::{InProcess, Studio};
use common::{TestRoot, blob};
use studio_core::api::{Command, RunOutcome};
use studio_core::{
    BlobHash, CompileError, EndpointId, LimitUnmet, MediaSpec, NodeId, ParamValue, PortRef,
    Rational, RunNeed, SoundLayout,
};
use studio_ml::test_provider::{FOLEY_ENDPOINT, LONGEST_FOLEY, MUSIC_ENDPOINT, SoundStamp};

const MUSIC: &str = "Slow strings, like fog";
const FOLEY: &str = "Waves on rocks, and a gull";

/// Sound from the test Provider, as if it were in the cloud.
fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.sounds = true;
        config.providers.test_provider.cloud = true;
    });
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let flags = ["--test-provider-sounds", "--test-provider-cloud"];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles());
}

fn film<'a>(studio: &'a mut dyn Studio, bundles: &Path) -> Film<'a> {
    Film::new(studio, bundles, 24, (128, 96))
}

fn seconds(seconds: i64) -> ParamValue {
    ParamValue::Rational(Rational::whole(seconds))
}

/// Feeds a Prompt Node that says `text` to `node`.
fn prompted(film: &mut Film<'_>, node: NodeId, text: &str) {
    let prompt = film.add("prompt", [("text", ParamValue::Text(text.to_owned()))]);
    film.connect((prompt, "text"), (node, "prompt"));
}

/// Runs the owner, agreeing to `items`. Returns what its newest Take's one
/// output tells, and how long that is.
fn heard(film: &mut Film<'_>, bundles: &Path, items: Vec<RunNeed>) -> (SoundStamp, Rational) {
    film.start(agreeing_to(items)).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
    assert_eq!(film.newest_take().len(), 1);
    let (spec, newest) = film.assets().pop().unwrap();
    let MediaSpec::Audio(sound) = spec else {
        panic!("expected a sound alone, got {spec:?}");
    };
    let file = blob(&bundles.join("Lighthouse.studio"), &newest.to_hex());
    let stamp = SoundStamp::read(&read(&file, SoundLayout::Mono)).expect("three tones");
    (stamp, sound.duration)
}

/// What compile says the Job of `node` costs, and by which Endpoint.
fn cost(film: &mut Film<'_>, node: NodeId) -> (String, EndpointId) {
    let compiled = compiled(film, node);
    let cost = compiled.cost.unwrap().to_string();
    (cost, compiled.endpoint.unwrap().id)
}

fn music_and_foley_are_takes_of_cues(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut film(studio, bundles);
    film.owner = film.create_cue("Music", None).into();
    let music = film.add("text_to_music", []);
    prompted(film, music, MUSIC);
    film.set_output(music);

    // As long as the Model likes, which may be its longest: five minutes.
    let endpoint = EndpointId(MUSIC_ENDPOINT.to_owned());
    assert_eq!(cost(film, music), ("$0.50".to_owned(), endpoint));
    for (length, expected) in [(61, "$0.20"), (60, "$0.10"), (2, "$0.10")] {
        film.set_param(music, "duration", Some(seconds(length)));
        assert_eq!(cost(film, music).0, expected, "{length} s");
    }
    film.set_param(music, "instrumental", Some(ParamValue::Bool(true)));
    let seed = compiled(film, music).seed;
    let (stamp, length) = heard(film, bundles, Vec::new());
    assert_eq!(stamp, SoundStamp::music(MUSIC, true, seed));
    assert_eq!(length, Rational::whole(2));
    film.set_param(music, "instrumental", None);
    let (sung, _) = heard(film, bundles, Vec::new());
    assert_eq!(sung, SoundStamp::music(MUSIC, false, seed));
    assert_eq!(film.takes(), 2);

    // The user's own video, which has a sound that nobody asked about.
    film.owner = film.create_cue("Foley", None).into();
    let file = fixture("counter-sound.webm");
    let content = BlobHash::of(&std::fs::read(&file).unwrap());
    let video = source(film, &file);
    let (MediaSpec::Video(spec), _) = film.assets().pop().unwrap() else {
        panic!("expected a video");
    };
    let foley = film.add("video_to_audio", []);
    film.connect((video, "media"), (foley, "video"));
    film.set_output(foley);
    let node = compiled(film, foley);
    let cents = 2.0 * spec.duration.num() as f64 / f64::from(spec.duration.den());
    let estimate = node.cost.unwrap();
    assert_eq!(estimate.usd.as_nanos(), (cents * 1e7).round() as u64);
    assert!(!estimate.minimum, "its length is known");
    let consent = vec![RunNeed::MediaConsent {
        endpoint: EndpointId(FOLEY_ENDPOINT.to_owned()),
        terms: None,
    }];
    assert_eq!(needs(film), consent);
    let (stamp, length) = heard(film, bundles, consent);
    assert_eq!(stamp, SoundStamp::foley("", content, node.seed));
    assert_eq!(length, spec.duration);
    prompted(film, foley, FOLEY);
    let (stamp, _) = heard(film, bundles, Vec::new());
    assert_eq!(stamp, SoundStamp::foley(FOLEY, content, node.seed));
}

#[test]
fn music_and_foley_are_takes_of_cues_in_process() {
    in_process(music_and_foley_are_takes_of_cues);
}

#[test]
fn music_and_foley_are_takes_of_cues_over_json_rpc() {
    over_json_rpc(music_and_foley_are_takes_of_cues);
}

fn lengths_are_held_to_what_the_endpoint_makes(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut film(studio, bundles);
    let music = film.add("text_to_music", [("duration", seconds(301))]);
    prompted(film, music, MUSIC);
    film.set_output(music);
    let (asked, longest) = (Rational::whole(301), Rational::whole(300));
    let refused = |node, endpoint: &str, asked, longest| CompileError::LimitUnmet {
        node,
        endpoint: EndpointId(endpoint.to_owned()),
        unmet: LimitUnmet::Duration { asked, longest },
    };
    film.pin(music, MUSIC_ENDPOINT);
    let prompt = film.add("prompt", []);
    let silent = film.add("text_to_music", []);
    film.connect((prompt, "text"), (silent, "prompt"));
    let reason = "has no text to make music from".to_owned();
    let node = silent;
    assert!(refusals(film).contains(&CompileError::NothingToHear { node, reason }));
    film.set_param(prompt, "text", Some(ParamValue::Text(MUSIC.to_owned())));
    let too_long = refused(music, MUSIC_ENDPOINT, asked, longest);
    assert_eq!(refusals(film), [too_long]);

    // A video that isn't made yet is as long as its Endpoint will make it.
    film.turn_to(film.shot);
    let cue = film.create_cue("Foley", None);
    film.owner = cue.into();
    let (asked, longest) = (Rational::whole(6), Rational::whole(LONGEST_FOLEY));
    let video = film.add("text_to_video", [("duration", seconds(6))]);
    prompted(film, video, "A lighthouse at dusk");
    let foley = film.add("video_to_audio", []);
    film.connect((video, "video"), (foley, "video"));
    film.set_output(foley);
    film.pin(foley, FOLEY_ENDPOINT);
    let too_long = refused(foley, FOLEY_ENDPOINT, asked, longest);
    assert_eq!(refusals(film), std::slice::from_ref(&too_long));
    film.set_param(video, "duration", Some(seconds(4)));
    assert_eq!(cost(film, foley).0, "$0.08");

    // How long what comes out of another Node is isn't known before.
    film.set_param(video, "duration", Some(seconds(6)));
    let project = film.project;
    let owner = film.owner;
    film.send(Command::Disconnect {
        project,
        owner,
        from: PortRef::new(video, "video"),
        to: PortRef::new(foley, "video"),
    });
    let edges = film.add("edges", []);
    film.connect((video, "video"), (edges, "media"));
    film.connect((edges, "edges"), (foley, "video"));
    assert_eq!(cost(film, foley).0, "at least $0.00");
    let open = needs(film);
    film.start(agreeing_to(open)).unwrap();
    let outcome = format!("{:?}", film.finish().0);
    assert!(
        outcome.contains("it makes at most 5 s, not 6 s"),
        "{outcome}"
    );
    let ran: Vec<NodeId> = film.jobs().iter().filter_map(|job| job.node).collect();
    assert_eq!(ran, [video], "no foley was submitted");
}

#[test]
fn lengths_are_held_to_what_the_endpoint_makes_in_process() {
    in_process(lengths_are_held_to_what_the_endpoint_makes);
}
