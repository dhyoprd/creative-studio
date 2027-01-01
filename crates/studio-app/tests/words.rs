//! Ticket #267: when each word is said, through the Command/Event API against
//! the test Provider, whose speech gives every character of a text a twentieth
//! of a second. The main walk runs in process and over JSON-RPC.

mod common;

use std::path::Path;
use std::time::Duration;

use common::TestRoot;
use common::film::Film;
use common::headless::Headless;
use common::sounds::{compiled, fed, fixture, known_length, millis, refusals, source};
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Event, NodeOutcome, RunOutcome};
use studio_core::{
    FailureKind, JobState, LimitUnmet, MediaKind, NodeId, ParamValue, Rational, RejectionReason,
    RunAcceptance, RunNeed, Usd, VoiceChoice, WhyMissed, Word,
};
use studio_ml::test_provider::{
    ALIGNMENT_ENDPOINT, OTHER_MODEL_VOICES_ENDPOINT, SPEECH_ENDPOINT, VOICES_ENDPOINT, fail_marker,
    mistime_marker, only_on,
};

const LINE: &str = "Nobody has lit the lamp for years.";
/// What is left of [`LINE`] once "Nobody " is cut off.
const REST: &str = "has lit the lamp for years.";
/// Where that starts, in milliseconds.
const CUT: i64 = 350;

fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::with_config(|config| config.providers.test_provider.sounds = true);
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let flags = ["--test-provider-sounds"];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles());
}

/// A Prompt Node with `text`.
fn prompt(film: &mut Film<'_>, text: &str) -> NodeId {
    let text = ParamValue::Text(text.to_owned());
    film.add("prompt", [("text", text)])
}

/// Turns to a new Cue, in which Bo says `text`. Returns the Node that speaks.
fn line(film: &mut Film<'_>, text: &str) -> NodeId {
    let cue = film.create_cue("Line", None);
    film.owner = cue.into();
    let voice = film.create_voice(&format!("Bo {cue}"));
    film.bind(voice, "bo-1");
    let text = prompt(film, text);
    let choice = ParamValue::Voice(Some(VoiceChoice::Voice(voice)));
    let speech = film.add("text_to_speech", [("voice", choice)]);
    film.connect((text, "text"), (speech, "text"));
    speech
}

/// Finds the words of `text` in the sound that is put out on `from`.
fn align(film: &mut Film<'_>, from: (NodeId, &str), text: &str) -> NodeId {
    let text = prompt(film, text);
    let aligned = fed(film, "alignment", from, []);
    film.connect((text, "text"), (aligned, "text"));
    aligned
}

/// The words of `text`, each character of which takes a twentieth of a second.
fn at_an_even_pace(text: &str) -> Vec<Word> {
    let at = |characters: usize| Rational::new(characters as i64, 20).unwrap();
    let mut from = 0;
    let words = text.split(' ').map(|word| {
        let (start, end) = (from, from + word.chars().count());
        from = end + 1;
        Word {
            text: word.to_owned(),
            start: at(start),
            end: at(end),
        }
    });
    words.collect()
}

/// The words on the newest Take of what the owner has just Run.
fn words_taken(film: &mut Film<'_>) -> Option<Vec<Word>> {
    let [output] = &film.newest_take()[..] else {
        panic!("expected one output");
    };
    output.words.as_ref().map(|words| words.words().to_vec())
}

/// Runs the owner with `node` as its only Output Node and returns the words on
/// its Take.
fn words_of(film: &mut Film<'_>, node: NodeId) -> Option<Vec<Word>> {
    film.set_only_output(node);
    assert_eq!(film.run(), RunOutcome::Succeeded);
    words_taken(film)
}

fn a_line_that_was_cut_is_aligned_again(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (640, 360));
    let speech = line(film, LINE);
    assert_eq!(words_of(film, speech), Some(at_an_even_pace(LINE)));
    // It came with its words, so nothing is paid again to insist on them.
    film.set_param(speech, "word_timings", Some(ParamValue::Bool(true)));
    assert_eq!(words_of(film, speech), Some(at_an_even_pace(LINE)));
    assert_eq!(film.jobs().len(), 1);

    // Cut, it is as it was said, but nobody knows when any more.
    let trimmed = fed(
        film,
        "trim_pad_offset",
        (speech, "audio"),
        [("in_point", millis(CUT))],
    );
    assert_eq!(words_of(film, trimmed), None);
    assert_eq!(film.jobs().len(), 1, "the line is in the cache");

    // It is priced by the second, and nobody can tell how long speech will be.
    let aligned = align(film, (trimmed, "audio"), REST);
    film.set_only_output(aligned);
    let open = RunNeed::OpenCost { node: aligned };
    film.start(Some(RunAcceptance {
        items: vec![open],
        ..RunAcceptance::default()
    }))
    .unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
    assert_eq!(words_taken(film), Some(at_an_even_pace(REST)));
    assert_eq!(film.jobs().len(), 2);

    // The Take has the sound that was aligned itself.
    let takes = film.snapshot().project.cues[0].takes.clone();
    let made = Vec::from_iter(takes.iter().map(|take| take.outputs[0].asset));
    let assets = film.snapshot().project.assets;
    let blob = |id| assets.iter().find(|asset| asset.id == id).unwrap().blob;
    assert_eq!(blob(made[2]), blob(made[1]));
    assert_ne!(blob(made[1]), blob(made[0]));

    // All of it is there again once the project is.
    let (path, shot, owner) = (bundles.join("Lighthouse.studio"), film.shot, film.owner);
    let project = film.project;
    film.send(Command::CloseProject { project });
    let film = &mut Film::reopened(film.studio, &path, shot);
    film.owner = owner;
    assert_eq!(words_taken(film), Some(at_an_even_pace(REST)));
    assert_eq!(film.snapshot().project.cues[0].takes, takes);
}

#[test]
fn a_line_that_was_cut_is_aligned_again_in_process() {
    in_process(a_line_that_was_cut_is_aligned_again);
}

#[test]
fn a_line_that_was_cut_is_aligned_again_over_json_rpc() {
    over_json_rpc(a_line_that_was_cut_is_aligned_again);
}

/// What an Endpoint says of the times is put right within a tenth of a second,
/// and fails its Job beyond that.
#[test]
fn times_past_the_end_of_the_sound_are_put_right_or_fail_the_job() {
    in_process(|studio, bundles| {
        let film = &mut Film::new(studio, bundles, 24, (640, 360));
        let late = |by| format!("{LINE} {}", mistime_marker(by));
        let speech = line(film, &late(10));
        let node = compiled(film, speech);
        assert_eq!(node.endpoint.unwrap().id.0, VOICES_ENDPOINT);
        let words = words_of(film, speech).unwrap();
        let end = words.last().unwrap().end;
        let spoken = Rational::new(late(10).chars().count() as i64, 20).unwrap();
        assert_eq!(end, spoken, "as long as the sound");

        let speech = line(film, &late(11));
        film.set_output(speech);
        let why = film.run_in_vain();
        assert!(
            why.contains("goes on for 110 ms after the sound has ended"),
            "{why}"
        );
        let job = film.jobs().pop().unwrap();
        assert_eq!(job.state, JobState::Failed);
        assert!(film.snapshot().project.cues[1].takes.is_empty());
    });
}

/// Only Endpoints that give word timings are left once a Node insists on them,
/// for a fallback too.
#[test]
fn a_node_may_insist_on_its_words() {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.sounds = true;
        config.providers.test_provider.other_model = true;
    });
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (640, 360));
    let down = only_on(VOICES_ENDPOINT, &fail_marker(FailureKind::Unavailable));
    let speech = line(film, &format!("{LINE} {down}"));
    film.set_output(speech);
    film.send(Command::SetNodeRouting {
        project: film.project,
        owner: film.owner,
        node: speech,
        model: None,
        allow_other_models: true,
    });
    assert_eq!(film.run(), RunOutcome::Succeeded);
    assert_eq!(words_taken(film), None, "the fallback gives none");

    // What the fallback made is as good as none now.
    film.set_param(speech, "word_timings", Some(ParamValue::Bool(true)));
    let node = compiled(film, speech);
    assert_eq!(node.endpoint.unwrap().id.0, VOICES_ENDPOINT);
    film.start(None).unwrap();
    let missed = loop {
        match film.studio.next_event() {
            Event::NodeFinished {
                outcome: NodeOutcome::Failed { missed, .. },
                ..
            } => break missed,
            Event::RunFinished { outcome, .. } => panic!("expected a failure, got {outcome:?}"),
            _ => {}
        }
    };
    film.finish();
    let silent = RejectionReason::LimitUnmet {
        unmet: LimitUnmet::Words,
    };
    let other = missed
        .iter()
        .find(|m| m.endpoint.0 == OTHER_MODEL_VOICES_ENDPOINT);
    assert_eq!(
        other.expect("it was considered").why,
        WhyMissed::RuledOut { reason: silent }
    );

    film.pin(speech, SPEECH_ENDPOINT);
    assert!(!refusals(film).is_empty());
}

/// The sound of a video is aligned, and is all that is put out of it. It costs
/// by how long the sound is, which compile knows.
#[test]
fn the_sound_of_a_video_is_aligned() {
    in_process(|studio, bundles| {
        let film = &mut Film::new(studio, bundles, 24, (128, 96));
        let video = source(film, &fixture("counter-sound.webm"));
        let aligned = align(film, (video, "media"), "one two");
        film.set_output(aligned);

        let node = compiled(film, aligned);
        assert_eq!(node.endpoint.unwrap().id.0, ALIGNMENT_ENDPOINT);
        assert_eq!(known_length(film, aligned), Rational::new(3, 2).ok());
        assert_eq!(node.cost.unwrap().usd, Usd::from_nanos(15_000_000));
        assert_eq!(film.run(), RunOutcome::Succeeded);

        let words = words_taken(film).unwrap();
        assert_eq!(words[1].end, Rational::new(3, 2).unwrap());
        let (kind, _) = film.media().pop().unwrap();
        assert_eq!(kind, MediaKind::Audio);
    });
}

/// A Job that outlives the engine leaves everything its Node puts out in the
/// cache, the sound that was given included, although that is in no Asset.
#[test]
fn an_alignment_survives_a_restart() {
    for file in ["tone.wav", "counter-sound.webm"] {
        is_picked_up_after_a_restart(file);
    }
}

/// Aligns what is made of the fixture `file`: a sound is trimmed first, and of
/// a video the sound is taken.
fn is_picked_up_after_a_restart(file: &str) {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.sounds = true;
        config.providers.test_provider.latency = Duration::from_secs(3600);
    });
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (128, 96));
    let source = source(film, &fixture(file));
    let aligned = match file.ends_with("wav") {
        true => {
            let cut = [("in_point", millis(10))];
            let trimmed = fed(film, "trim_pad_offset", (source, "media"), cut);
            align(film, (trimmed, "audio"), "one two")
        }
        false => align(film, (source, "media"), "one two"),
    };
    film.set_output(aligned);
    film.start(None).unwrap();
    film.job_once(|job| job.state == JobState::Submitted);
    let shot = film.shot;

    let root = root.restart_with(|config| config.providers.test_provider.sounds = true);

    let mut studio = InProcess::new(&root.engine);
    let path = root.bundles().join("Lighthouse.studio");
    let film = &mut Film::reopened(&mut studio, &path, shot);
    film.job_once(|job| job.state == JobState::Succeeded);
    assert_eq!(film.run(), RunOutcome::Succeeded);
    assert_eq!(film.jobs().len(), 1, "it isn't submitted again");
    assert_eq!(words_taken(film).unwrap().len(), 2);
}
