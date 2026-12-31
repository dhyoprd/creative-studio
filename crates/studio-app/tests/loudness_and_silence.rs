//! Ticket #250: Loudness Normalize and Silence Trim, in process and over
//! JSON-RPC. The measurement itself is checked where it is made, against the
//! EBU's test cases.

mod common;

use std::f64::consts::TAU;
use std::path::Path;

use common::TestRoot;
use common::sounds::{
    self, RATE, assert_close, fed, film_of, heard, in_process, known_length, millis, number,
    over_json_rpc,
};
use common::studio::{InProcess, Studio};
use studio_core::{Rational, SoundLayout};

/// Three seconds of a stereo tone of 1 kHz that peaks at `dbfs`, which is as
/// many LUFS.
fn tone(dbfs: f64) -> Vec<f32> {
    let level = 10_f64.powf(dbfs / 20.0);
    let sample = |at: u32| level * (TAU * 1000.0 * f64::from(at) / f64::from(RATE)).sin();
    (0..3 * RATE)
        .flat_map(|at| [sample(at) as f32; 2])
        .collect()
}

/// By how many decibels `made` is louder than `given`, which it must be all
/// through.
fn louder_by(made: &[f32], given: &[f32]) -> f64 {
    let at = |samples: &[f32]| f64::from(samples.iter().fold(0.0_f32, |a, b| a.max(b.abs())));
    let factor = at(made) / at(given);
    let expected: Vec<f32> = given.iter().map(|s| s * factor as f32).collect();
    assert_close(made, &expected);
    20.0 * factor.log10()
}

fn a_sound_is_brought_to_a_loudness_but_never_over_its_peak(
    studio: &mut dyn Studio,
    bundles: &Path,
) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("tone.wav");
    let given = tone(-23.0);
    sounds::write(&file, SoundLayout::Stereo, &given);
    let (mut film, source) = film_of(studio, bundles, &file);
    let film = &mut film;
    let normalize = fed(film, "loudness_normalize", (source, "media"), []);

    let known = known_length(film, normalize);
    let (spec, samples) = heard(film, bundles, normalize, SoundLayout::Stereo);
    let by = louder_by(&samples, &given);
    assert!((by - 9.0).abs() <= 0.1, "from -23 to -14 LUFS, not {by} dB");
    assert_eq!(known, Some(spec.duration));

    // At 0 LUFS the tone would peak at 0 dBTP.
    film.set_param(normalize, "target", Some(number(0.0)));
    let (_, samples) = heard(film, bundles, normalize, SoundLayout::Stereo);
    let by = louder_by(&samples, &given);
    assert!((by - 22.0).abs() <= 0.2, "up to -1 dBTP, not {by} dB");
}

#[test]
fn a_sound_is_brought_to_a_loudness_but_never_over_its_peak_in_process() {
    in_process(a_sound_is_brought_to_a_loudness_but_never_over_its_peak);
}

#[test]
fn a_sound_is_brought_to_a_loudness_but_never_over_its_peak_over_json_rpc() {
    over_json_rpc(a_sound_is_brought_to_a_loudness_but_never_over_its_peak);
}

/// Nothing can be said of how loud it is.
#[test]
fn a_sound_too_short_to_measure_is_not_changed() {
    let root = TestRoot::new();
    let studio = &mut InProcess::new(&root.engine);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("short.wav");
    let given = &tone(-23.0)[..28_800];
    sounds::write(&file, SoundLayout::Stereo, given);
    let (mut film, source) = film_of(studio, root.bundles(), &file);
    let film = &mut film;
    let normalize = fed(film, "loudness_normalize", (source, "media"), []);

    let (_, samples) = heard(film, root.bundles(), normalize, SoundLayout::Stereo);

    assert!(samples == given);
}

fn silence_is_cut_from_the_ends_and_pauses_stay(studio: &mut dyn Studio, bundles: &Path) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("line.wav");
    // A hiss at -60 dB, two words and a pause between them.
    let (hiss, word) = (0.001, 0.5);
    let mut given = vec![hiss; 24_000];
    given.extend([word; 4800]);
    given.extend([hiss; 30_240]);
    given.extend([-word; 4800]);
    given.extend([hiss; 2400]);
    sounds::write(&file, SoundLayout::Mono, &given);
    let (mut film, source) = film_of(studio, bundles, &file);
    let film = &mut film;
    let trim = fed(film, "silence_trim", (source, "media"), []);
    assert_eq!(known_length(film, trim), None, "nobody has listened yet");

    // A margin of 0.1 s fits before, but there is only half of it after.
    let (_, samples) = heard(film, bundles, trim, SoundLayout::Mono);
    assert!(samples == given[24_000 - 4800..]);

    film.set_param(trim, "margin", Some(millis(0)));
    let (spec, samples) = heard(film, bundles, trim, SoundLayout::Mono);
    assert!(samples == given[24_000..24_000 + 39_840]);
    assert_eq!(spec.duration, Rational::new(39_840, RATE).unwrap());

    // The hiss is over -70 dB, so all of it counts.
    film.set_param(trim, "threshold", Some(number(-70.0)));
    let (_, samples) = heard(film, bundles, trim, SoundLayout::Mono);
    assert!(samples == given);
}

#[test]
fn silence_is_cut_from_the_ends_and_pauses_stay_in_process() {
    in_process(silence_is_cut_from_the_ends_and_pauses_stay);
}

#[test]
fn silence_is_cut_from_the_ends_and_pauses_stay_over_json_rpc() {
    over_json_rpc(silence_is_cut_from_the_ends_and_pauses_stay);
}

#[test]
fn nothing_can_be_cut_from_silence() {
    let root = TestRoot::new();
    let studio = &mut InProcess::new(&root.engine);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hiss.wav");
    sounds::write(&file, SoundLayout::Mono, &[0.001; 4800]);
    let (mut film, source) = film_of(studio, root.bundles(), &file);
    let trim = fed(&mut film, "silence_trim", (source, "media"), []);
    film.set_output(trim);

    let why = film.run_in_vain();

    let expected = "the sound is all silence: nothing in it is over -50 dB";
    assert!(why.contains(expected), "{why}");
}
