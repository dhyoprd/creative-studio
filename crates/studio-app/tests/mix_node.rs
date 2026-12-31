//! Ticket #249: the Mix Node lays sounds out in time, in process and over
//! JSON-RPC. What it makes is checked against values worked out by hand.

mod common;

use std::path::Path;

use common::TestRoot;
use common::film::Film;
use common::sounds::{
    self, RATE, assert_close, film_of, heard, in_process, known_length, number, over_json_rpc,
    refusals,
};
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Reply};
use studio_core::{CacheKey, CompileError, NodeId, ParamValue, Place, Rational, SoundLayout};

fn after(seconds: Rational) -> ParamValue {
    ParamValue::Place(Place::After(seconds))
}

fn at(seconds: Rational) -> ParamValue {
    ParamValue::Place(Place::At(seconds))
}

/// Writes a sound that is `level` throughout, for this many samples.
fn steady(dir: &Path, name: &str, level: f32, samples: usize) -> std::path::PathBuf {
    let file = dir.join(name);
    sounds::write(&file, SoundLayout::Mono, &vec![level; samples]);
    file
}

fn import(film: &mut Film<'_>, file: &Path) -> NodeId {
    let asset = ParamValue::Asset(film.import(file));
    film.add("asset_source", [("asset", asset)])
}

/// Adds a Mix of what the `sources` put out, in order on its inputs.
fn mix_of<const N: usize>(
    film: &mut Film<'_>,
    sources: &[NodeId],
    params: [(&str, ParamValue); N],
) -> NodeId {
    let mix = film.add("mix", params);
    for (index, &source) in sources.iter().enumerate() {
        film.connect((source, "media"), (mix, &format!("audio_{}", index + 1)));
    }
    mix
}

/// Each `(level, samples)` in turn.
fn steps(steps: &[(f32, usize)]) -> Vec<f32> {
    let step = |&(level, samples): &(f32, usize)| std::iter::repeat_n(level, samples);
    steps.iter().flat_map(step).collect()
}

/// Three lines, one after the other. Nobody has to know how long the first is.
fn sounds_are_laid_out_back_to_back(studio: &mut dyn Studio, bundles: &Path) {
    let dir = tempfile::tempdir().unwrap();
    let (mut film, first) = film_of(studio, bundles, &steady(dir.path(), "1.wav", 0.1, 10_000));
    let film = &mut film;
    let second = import(film, &steady(dir.path(), "2.wav", 0.2, 5000));
    let third = import(film, &steady(dir.path(), "3.wav", 0.4, 7000));
    let places = || {
        [
            ("audio_2_place", after(Rational::new(1, 100).unwrap())),
            ("audio_3_place", after(Rational::ZERO)),
        ]
    };
    let mix = mix_of(film, &[first, second, third], places());
    let alone = mix_of(film, &[first, second, third], places());
    for silenced in ["audio_1_silenced", "audio_3_silenced"] {
        film.set_param(alone, silenced, Some(ParamValue::Bool(true)));
    }

    let known = known_length(film, mix);
    let (spec, samples) = heard(film, bundles, mix, SoundLayout::Mono);
    assert_close(
        &samples,
        &steps(&[(0.1, 10_000), (0.0, 480), (0.2, 5000), (0.4, 7000)]),
    );
    assert_eq!(spec.channels, 1, "none of them is stereo");
    assert_eq!(known, Some(spec.duration), "compile knew");

    // A longer first line moves the others.
    let longer = ParamValue::Asset(film.import(&steady(dir.path(), "1b.wav", 0.3, 30_000)));
    film.set_param(first, "asset", Some(longer));
    let (spec, samples) = heard(film, bundles, mix, SoundLayout::Mono);
    assert_close(
        &samples,
        &steps(&[(0.3, 30_000), (0.0, 480), (0.2, 5000), (0.4, 7000)]),
    );

    // The second line alone is where it was, in as long a sound.
    let (alone, samples) = heard(film, bundles, alone, SoundLayout::Mono);
    assert_close(&samples, &steps(&[(0.0, 30_480), (0.2, 5000), (0.0, 7000)]));
    assert_eq!(alone.duration, spec.duration);
}

#[test]
fn sounds_are_laid_out_back_to_back_in_process() {
    in_process(sounds_are_laid_out_back_to_back);
}

#[test]
fn sounds_are_laid_out_back_to_back_over_json_rpc() {
    over_json_rpc(sounds_are_laid_out_back_to_back);
}

/// What overlaps is added up and goes over full scale. A mono sound is as loud
/// on both sides of a stereo one.
fn sounds_overlap_and_add_up(studio: &mut dyn Studio, bundles: &Path) {
    let dir = tempfile::tempdir().unwrap();
    let wide = dir.path().join("wide.wav");
    sounds::write(&wide, SoundLayout::Stereo, &[0.8, -0.2].repeat(20_000));
    let (mut film, wide) = film_of(studio, bundles, &wide);
    let film = &mut film;
    let narrow = import(film, &steady(dir.path(), "narrow.wav", 0.05, 9600));
    let params = [
        ("audio_2_gain", number(20.0)),
        ("audio_2_place", after(Rational::new(-1, 5).unwrap())),
        ("audio_3_place", at(Rational::new(1, 2).unwrap())),
    ];
    let mix = mix_of(film, &[wide, narrow, narrow], params);

    let (spec, samples) = heard(film, bundles, mix, SoundLayout::Stereo);

    // The second starts 9600 before the first ends, ten times as loud.
    let mut expected = [0.8, -0.2].repeat(10_400);
    expected.extend([1.3, 0.3].repeat(9600));
    expected.extend([0.0, 0.0].repeat(4000));
    expected.extend([0.05, 0.05].repeat(9600));
    assert_eq!(spec.channels, 2);
    assert_eq!(spec.sample_rate, RATE);
    assert_close(&samples, &expected);
}

#[test]
fn sounds_overlap_and_add_up_in_process() {
    in_process(sounds_overlap_and_add_up);
}

#[test]
fn sounds_overlap_and_add_up_over_json_rpc() {
    over_json_rpc(sounds_overlap_and_add_up);
}

fn key(film: &mut Film<'_>, node: NodeId) -> CacheKey {
    let (project, owner) = (film.project, film.shot.into());
    let Reply::Compiled { dag, .. } = film.send(Command::Compile { project, owner }) else {
        panic!("expected Compiled");
    };
    let mut nodes = dag.nodes.into_iter();
    nodes.find(|of| of.id == node).unwrap().key
}

#[test]
fn an_input_that_nothing_is_on_changes_nothing() {
    let root = TestRoot::new();
    let studio = &mut InProcess::new(&root.engine);
    let dir = tempfile::tempdir().unwrap();
    let file = steady(dir.path(), "1.wav", 0.1, 100);
    let (mut film, source) = film_of(studio, root.bundles(), &file);
    let film = &mut film;
    let mix = mix_of(film, &[source], []);
    let before = key(film, mix);

    film.set_param(mix, "audio_8_gain", Some(number(3.0)));
    film.set_param(mix, "audio_5_silenced", Some(ParamValue::Bool(true)));
    assert_eq!(key(film, mix), before);

    film.set_param(mix, "audio_1_gain", Some(number(3.0)));
    assert_ne!(key(film, mix), before);
}

#[test]
fn a_mix_of_nothing_or_from_before_the_start_does_not_compile() {
    let root = TestRoot::new();
    let studio = &mut InProcess::new(&root.engine);
    let dir = tempfile::tempdir().unwrap();
    let file = steady(dir.path(), "1.wav", 0.1, 100);
    let (mut film, source) = film_of(studio, root.bundles(), &file);
    let film = &mut film;
    let empty = mix_of(film, &[], []);
    let early = [("audio_1_place", at(Rational::new(-1, 10).unwrap()))];
    let early = mix_of(film, &[source], early);

    let nothing = |node, reason: &str| CompileError::NothingToHear {
        node,
        reason: reason.to_owned(),
    };
    assert_eq!(
        refusals(film),
        [
            nothing(empty, "has no sound to mix: connect one"),
            nothing(early, "places audio_1 before the start"),
        ]
    );
}
