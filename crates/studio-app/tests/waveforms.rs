//! Ticket #251: waveforms, in process and over JSON-RPC.

mod common;

use std::path::Path;

use common::TestRoot;
use common::film::Film;
use common::sounds::{self, RATE, fixture, in_process, over_json_rpc};
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Event, Reply};
use studio_core::{AssetId, Error, Rational, SoundLayout, TimeRange, Waveform};

fn asked(film: &Film<'_>, asset: AssetId, seconds: i64, points: u32) -> Command {
    Command::GetWaveform {
        project: film.project,
        asset,
        range: TimeRange {
            start: Rational::ZERO,
            end: Rational::whole(seconds),
        },
        points,
    }
}

/// The waveform of the first `seconds` of `asset`, waiting for it if it isn't
/// known. Says whether it was.
fn waveform(film: &mut Film<'_>, asset: AssetId, seconds: i64, points: u32) -> (Waveform, bool) {
    let command = asked(film, asset, seconds, points);
    let mut was_known = true;
    loop {
        match film.send(command.clone()) {
            Reply::Waveform {
                asset: of,
                waveform,
            } => {
                assert_eq!(of, asset);
                return (waveform, was_known);
            }
            Reply::WaveformPending { asset: of } => assert_eq!(of, asset),
            other => panic!("expected a waveform, got {other:?}"),
        }
        assert!(was_known, "it was said to be ready");
        was_known = false;
        await_waveform(film, asset);
    }
}

fn await_waveform(film: &mut Film<'_>, wanted: AssetId) {
    while !matches!(
        film.studio.next_event(),
        Event::WaveformReady { asset, .. } if asset == wanted
    ) {}
}

/// Two seconds of silence that `loud` samples stand out from.
fn sparse(file: &Path, loud: &[(usize, f32)]) {
    let mut samples = vec![0.0; 2 * RATE as usize];
    for &(at, value) in loud {
        samples[at] = value;
    }
    sounds::write(file, SoundLayout::Mono, &samples);
}

fn a_waveform_is_worked_out_once_for_every_project(studio: &mut dyn Studio, bundles: &Path) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sparse.wav");
    // One is over full scale.
    sparse(&file, &[(24_000 + 10, 1.5), (24_000 + 999, -0.25)]);
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let song = film.import(&file);

    let (first, was_known) = waveform(film, song, 4, 8);

    assert!(!was_known);
    let mut expected = vec![[0.0, 0.0]; 8];
    expected[1] = [-0.25, 1.5];
    // The last two seconds are past its end.
    assert_eq!(first.channels, [expected]);
    // Now it is known, at any level of detail.
    let (closer, was_known) = waveform(film, song, 1, 300);
    assert!(was_known);
    let heard = |(at, point): (usize, &[f32; 2])| (*point != [0.0; 2]).then_some(at);
    let heard: Vec<usize> = closer.channels[0]
        .iter()
        .enumerate()
        .filter_map(heard)
        .collect();
    // At samples 24,010 and 24,999, with 160 of them to a point.
    assert_eq!(heard, [150, 156]);

    // Another project with the same sound has nothing to wait for.
    let (project, shot) = (film.project, film.shot);
    let elsewhere = tempfile::tempdir_in(bundles).unwrap();
    let film = &mut Film::new(film.studio, elsewhere.path(), 24, (128, 96));
    assert_ne!((film.project, film.shot), (project, shot));
    let song = film.import(&file);
    let (second, was_known) = waveform(film, song, 4, 8);
    assert!(was_known);
    assert_eq!(second, first);
}

#[test]
fn a_waveform_is_worked_out_once_for_every_project_in_process() {
    in_process(a_waveform_is_worked_out_once_for_every_project);
}

#[test]
fn a_waveform_is_worked_out_once_for_every_project_over_json_rpc() {
    over_json_rpc(a_waveform_is_worked_out_once_for_every_project);
}

#[test]
fn nothing_is_lost_with_the_cache() {
    let root = TestRoot::new();
    let studio = &mut InProcess::new(&root.engine);
    let film = &mut Film::new(studio, root.bundles(), 24, (128, 96));
    let clicks = film.import(&fixture("clicks.mp4"));
    let (first, _) = waveform(film, clicks, 2, 100);
    assert_eq!(first.channels.len(), 1, "it is mono");
    let cache = root.engine.services().cache_dir.join("waveforms");
    std::fs::remove_dir_all(cache).unwrap();

    let (second, was_known) = waveform(film, clicks, 2, 100);

    assert!(!was_known);
    assert_eq!(second, first);
}

fn what_has_no_waveform_says_why(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let still = film.import(&fixture("quadrants.png"));
    let silent = film.import(&fixture("counter-vp9.webm"));
    for asset in [still, silent] {
        let refused = film.refusal(asked(film, asset, 1, 10));
        assert_eq!(refused, Error::AssetIsSilent { asset });
    }

    let nobody = AssetId(99);
    let refused = film.refusal(asked(film, nobody, 1, 10));
    assert_eq!(refused, Error::AssetNotFound { asset: nobody });

    let tone = film.import(&fixture("tone.wav"));
    for (seconds, points) in [(1, 0), (1, 10_001), (0, 10), (-1, 10)] {
        let refused = film.refusal(asked(film, tone, seconds, points));
        assert!(
            matches!(refused, Error::InvalidArgument { .. }),
            "{refused}"
        );
    }
}

#[test]
fn what_has_no_waveform_says_why_in_process() {
    in_process(what_has_no_waveform_says_why);
}

#[test]
fn what_has_no_waveform_says_why_over_json_rpc() {
    over_json_rpc(what_has_no_waveform_says_why);
}

/// What is in the way is told once, and is no reason not to try again.
#[test]
fn a_file_that_is_gone_for_a_while_is_looked_at_again() {
    let root = TestRoot::new();
    let studio = &mut InProcess::new(&root.engine);
    let film = &mut Film::new(studio, root.bundles(), 24, (128, 96));
    let song = film.import(&fixture("tone.opus"));
    let blob = film.snapshot().project.assets[0].blob;
    let bundle = root.bundles().join("Lighthouse.studio");
    let blob = common::blob(&bundle, &blob.to_hex());
    let bytes = std::fs::read(&blob).unwrap();
    std::fs::remove_file(&blob).unwrap();

    let command = asked(film, song, 1, 10);
    let Reply::WaveformPending { .. } = film.send(command.clone()) else {
        panic!("nobody knows yet");
    };
    await_waveform(film, song);

    let refused = film.refusal(command);
    let Error::Storage { message } = refused else {
        panic!("expected Storage, got {refused:?}");
    };
    assert!(message.contains("cannot read the sound"), "{message}");

    std::fs::write(&blob, bytes).unwrap();
    let (heard, was_known) = waveform(film, song, 1, 10);
    assert!(!was_known);
    assert_ne!(heard.channels[0][0], [0.0; 2]);
}
