//! Ticket #248: Gain, Fade and Trim/Pad/Offset, in process and over JSON-RPC.
//! What they make is checked against values worked out by hand.

mod common;

use std::path::{Path, PathBuf};

use common::film::Film;
use common::headless::Headless;
use common::sounds::{self, RATE};
use common::studio::{InProcess, Studio};
use common::{TestRoot, blob};
use studio_core::api::{Command, Reply, RunOutcome};
use studio_core::{
    AudioSpec, CompileError, Error, MediaSpec, Millionths, NodeId, ParamRange, ParamUnit,
    ParamValue, Rational, SoundLayout,
};

/// How far a sample may be from what it should be.
const TOLERANCE: f32 = 1e-6;

fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::new();
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &[]);
    check(&mut engine.client(), &engine.bundles());
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures")
        .join(name)
}

fn number(value: f64) -> ParamValue {
    ParamValue::Number(Millionths::new(value).unwrap())
}

fn millis(value: i64) -> ParamValue {
    ParamValue::Rational(Rational::new(value, 1000).unwrap())
}

/// A film whose Shot has an Asset source of `file`.
fn film_of<'a>(studio: &'a mut dyn Studio, bundles: &Path, file: &Path) -> (Film<'a>, NodeId) {
    let mut film = Film::new(studio, bundles, 24, (128, 96));
    let asset = ParamValue::Asset(film.import(file));
    let source = film.add("asset_source", [("asset", asset)]);
    (film, source)
}

/// Adds a `node_type` that is fed by the output `port` of `from`.
fn fed<const N: usize>(
    film: &mut Film<'_>,
    node_type: &str,
    from: (NodeId, &str),
    params: [(&str, ParamValue); N],
) -> NodeId {
    let node = film.add(node_type, params);
    film.connect(from, (node, "audio"));
    node
}

/// Runs the Shot for the sound that `node` makes, as its only Output Node.
fn heard(
    film: &mut Film<'_>,
    bundles: &Path,
    node: NodeId,
    layout: SoundLayout,
) -> (AudioSpec, Vec<f32>) {
    film.set_output(node);
    assert_eq!(film.run(), RunOutcome::Succeeded);
    let (spec, newest) = film.assets().pop().unwrap();
    let MediaSpec::Audio(spec) = spec else {
        panic!("expected audio, got {spec:?}");
    };
    let file = blob(&bundles.join("Lighthouse.studio"), &newest.to_hex());
    (spec, sounds::read(&file, layout))
}

fn refusals(film: &mut Film<'_>) -> Vec<CompileError> {
    let (project, owner) = (film.project, film.shot.into());
    let Error::GraphInvalid { errors, .. } = film.refusal(Command::Compile { project, owner })
    else {
        panic!("expected GraphInvalid");
    };
    errors
}

/// How long compile says that the sound of `node` is.
fn known_length(film: &mut Film<'_>, node: NodeId) -> Option<Rational> {
    let (project, owner) = (film.project, film.shot.into());
    let Reply::Compiled { dag, .. } = film.send(Command::Compile { project, owner }) else {
        panic!("expected Compiled");
    };
    let mut nodes = dag.nodes.into_iter();
    nodes.find(|of| of.id == node).unwrap().sound_length
}

fn assert_close(heard: &[f32], expected: &[f32]) {
    assert_eq!(heard.len(), expected.len());
    let apart = |(heard, expected): (&f32, &f32)| (heard - expected).abs() > TOLERANCE;
    if let Some(at) = heard.iter().zip(expected).position(apart) {
        panic!("{} and not {} at {at}", heard[at], expected[at]);
    }
}

/// Ten times as loud it is far over full scale, and a tenth of that is what it
/// was: nothing was cut off in between.
fn a_level_changes_by_decibels_and_survives_full_scale(studio: &mut dyn Studio, bundles: &Path) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("steps.wav");
    // Two channels that differ.
    let given: Vec<f32> = [0.5, -0.25, 0.9, 1.0].repeat(3000);
    sounds::write(&file, SoundLayout::Stereo, &given);
    let (mut film, source) = film_of(studio, bundles, &file);
    let film = &mut film;
    let louder = fed(film, "gain", (source, "media"), [("gain", number(20.0))]);
    let quieter = fed(film, "gain", (louder, "audio"), [("gain", number(-20.0))]);

    let (spec, samples) = heard(film, bundles, louder, SoundLayout::Stereo);
    assert_eq!(
        spec,
        AudioSpec {
            codec: "pcm_f32le".to_owned(),
            sample_rate: RATE,
            channels: 2,
            duration: Rational::new(6000, RATE).unwrap(),
        }
    );
    // 20 dB is ten times the level.
    let tenfold: Vec<f32> = given.iter().map(|sample| sample * 10.0).collect();
    assert_close(&samples, &tenfold);

    let (project, owner) = (film.project, film.shot.into());
    film.send(Command::SetOutputNode {
        project,
        owner,
        node: louder,
        output: false,
    });
    let (_, samples) = heard(film, bundles, quieter, SoundLayout::Stereo);
    assert_close(&samples, &given);
}

#[test]
fn a_level_changes_by_decibels_and_survives_full_scale_in_process() {
    in_process(a_level_changes_by_decibels_and_survives_full_scale);
}

#[test]
fn a_level_changes_by_decibels_and_survives_full_scale_over_json_rpc() {
    over_json_rpc(a_level_changes_by_decibels_and_survives_full_scale);
}

/// A steady level shows the fades themselves.
fn a_sound_fades_in_and_out_evenly(studio: &mut dyn Studio, bundles: &Path) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("steady.wav");
    sounds::write(&file, SoundLayout::Mono, &[0.8; 24_000]);
    let (mut film, source) = film_of(studio, bundles, &file);
    let film = &mut film;
    let fades = [("fade_in", millis(100)), ("fade_out", millis(250))];
    let fade = fed(film, "fade", (source, "media"), fades);

    let (spec, samples) = heard(film, bundles, fade, SoundLayout::Mono);

    assert_eq!(spec.channels, 1, "a mono sound stays mono");
    let level = |at: usize| {
        let rising = (at as f32 / 4800.0).min(1.0);
        let falling = ((24_000 - at) as f32 / 12_000.0).min(1.0);
        0.8 * rising * falling
    };
    let expected: Vec<f32> = (0..24_000).map(level).collect();
    assert_close(&samples, &expected);
}

#[test]
fn a_sound_fades_in_and_out_evenly_in_process() {
    in_process(a_sound_fades_in_and_out_evenly);
}

#[test]
fn a_sound_fades_in_and_out_evenly_over_json_rpc() {
    over_json_rpc(a_sound_fades_in_and_out_evenly);
}

/// Every sample says where it came from.
fn a_sound_is_cut_shifted_and_padded_to_the_sample(studio: &mut dyn Studio, bundles: &Path) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("ramp.wav");
    let ramp: Vec<f32> = (1..=48_000).map(|n| n as f32 / 48_000.0).collect();
    sounds::write(&file, SoundLayout::Mono, &ramp);
    let (mut film, source) = film_of(studio, bundles, &file);
    let film = &mut film;
    let params = [
        ("in_point", millis(250)),
        ("out_point", millis(500)),
        ("offset", millis(100)),
        ("length", millis(600)),
    ];
    let trim = fed(film, "trim_pad_offset", (source, "media"), params);

    let known = known_length(film, trim);
    let (spec, samples) = heard(film, bundles, trim, SoundLayout::Mono);

    let mut expected = vec![0.0; 4800];
    expected.extend(&ramp[12_000..24_000]);
    expected.resize(28_800, 0.0);
    assert!(samples == expected, "it is what it was, bit for bit");
    assert_eq!(spec.duration, Rational::new(3, 5).unwrap());
    assert_eq!(known, Some(spec.duration), "compile knew");

    // A length less than what is kept cuts nothing off, and without an out
    // point it goes on to the end.
    let (project, owner) = (film.project, film.shot.into());
    for (name, value) in [("length", Some(millis(10))), ("out_point", None)] {
        film.send(Command::SetParam {
            project,
            owner,
            node: trim,
            name: name.to_owned(),
            value,
        });
    }
    let known = known_length(film, trim);
    let (spec, samples) = heard(film, bundles, trim, SoundLayout::Mono);
    let mut expected = vec![0.0; 4800];
    expected.extend(&ramp[12_000..]);
    assert!(samples == expected);
    assert_eq!(known, Some(spec.duration));
}

#[test]
fn a_sound_is_cut_shifted_and_padded_to_the_sample_in_process() {
    in_process(a_sound_is_cut_shifted_and_padded_to_the_sample);
}

#[test]
fn a_sound_is_cut_shifted_and_padded_to_the_sample_over_json_rpc() {
    over_json_rpc(a_sound_is_cut_shifted_and_padded_to_the_sample);
}

/// A video clicks at 0.1 s and every half second after, at 44.1 kHz.
fn a_videos_sound_is_used_and_one_without_is_refused(studio: &mut dyn Studio, bundles: &Path) {
    let (mut film, source) = film_of(studio, bundles, &fixture("clicks.mp4"));
    let film = &mut film;
    let params = [("in_point", millis(500)), ("out_point", millis(700))];
    let trim = fed(film, "trim_pad_offset", (source, "media"), params);

    let known = known_length(film, trim);
    let (spec, samples) = heard(film, bundles, trim, SoundLayout::Mono);

    assert_eq!(spec.sample_rate, RATE);
    assert_eq!(spec.duration, Rational::new(1, 5).unwrap());
    assert_eq!(known, Some(spec.duration));
    let loudest = (0..samples.len()).max_by(|&a, &b| samples[a].total_cmp(&samples[b]));
    let click = loudest.unwrap().abs_diff(4800);
    assert!(click <= 2, "{click} samples off");

    let silent = ParamValue::Asset(film.import(&fixture("counter-vp9.webm")));
    let (project, owner) = (film.project, film.shot.into());
    film.send(Command::SetParam {
        project,
        owner,
        node: source,
        name: "asset".to_owned(),
        value: Some(silent),
    });
    let without = CompileError::NoSound {
        node: trim,
        port: "audio".to_owned(),
        note: None,
    };
    assert_eq!(
        without.to_string(),
        format!("Node {trim}'s input \"audio\" is given a video without sound")
    );
    assert_eq!(refusals(film), [without]);
}

#[test]
fn a_videos_sound_is_used_and_one_without_is_refused_in_process() {
    in_process(a_videos_sound_is_used_and_one_without_is_refused);
}

#[test]
fn a_videos_sound_is_used_and_one_without_is_refused_over_json_rpc() {
    over_json_rpc(a_videos_sound_is_used_and_one_without_is_refused);
}

/// Nobody knows before a Run whether a video that is still to be made will
/// have sound.
#[test]
fn a_node_given_a_new_video_without_sound_fails_and_says_why() {
    let root = TestRoot::new();
    let studio = &mut InProcess::new(&root.engine);
    let film = &mut Film::new(studio, root.bundles(), 24, (128, 96));
    let words = ParamValue::Text("A lighthouse at dusk".to_owned());
    let prompt = film.add("prompt", [("text", words)]);
    let video = film.add("text_to_video", [("duration", millis(500))]);
    film.connect((prompt, "text"), (video, "prompt"));
    let gain = fed(film, "gain", (video, "video"), []);
    film.set_output(gain);
    assert_eq!(known_length(film, gain), None);

    let why = film.run_in_vain();

    assert!(why.contains("the video it is given has no sound"), "{why}");
}

#[test]
fn what_leaves_no_sound_or_is_out_of_range_does_not_compile() {
    let root = TestRoot::new();
    let studio = &mut InProcess::new(&root.engine);
    let (mut film, source) = film_of(studio, root.bundles(), &fixture("tone.wav"));
    let film = &mut film;
    // The tone lasts 0.1 s.
    let late = [("in_point", millis(100))];
    let late = fed(film, "trim_pad_offset", (source, "media"), late);
    let backwards = [("in_point", millis(50)), ("out_point", millis(50))];
    let backwards = fed(film, "trim_pad_offset", (source, "media"), backwards);
    let loud = fed(film, "gain", (source, "media"), [("gain", number(60.5))]);

    let refused = refusals(film);

    let nothing = |node, reason: &str| CompileError::NothingToHear {
        node,
        reason: reason.to_owned(),
    };
    let range = ParamRange::whole(ParamUnit::Decibels, -60, 60);
    assert_eq!(range.to_string(), "-60 to 60 dB");
    let expected = [
        nothing(late, "keeps nothing: the sound ends before its in point"),
        nothing(
            backwards,
            "keeps nothing: its out point isn't after its in point",
        ),
        CompileError::ParamOutOfRange {
            node: loud,
            param: "gain".to_owned(),
            range,
        },
    ];
    assert_eq!(refused, expected);
}

/// Like any Cheap Node, once its key is in memory it isn't made again.
#[test]
fn what_a_sound_node_made_is_not_made_again() {
    let root = TestRoot::new();
    let studio = &mut InProcess::new(&root.engine);
    let (mut film, source) = film_of(studio, root.bundles(), &fixture("clicks.mp4"));
    let film = &mut film;
    let gain = fed(film, "gain", (source, "media"), [("gain", number(-6.0))]);
    film.set_output(gain);
    assert_eq!(film.run(), RunOutcome::Succeeded);
    let made = film.assets();

    assert_eq!(film.run(), RunOutcome::Succeeded);

    assert_eq!(film.assets(), made);
    assert_eq!(film.takes(), 1, "the same result is the same Take");
}
