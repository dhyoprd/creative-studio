//! Ticket #208: the Edges Node draws what is in an imported still or video,
//! in process and over JSON-RPC.

mod common;

use std::path::{Path, PathBuf};

use common::film::Film;
use common::headless::Headless;
use common::jobs::decode;
use common::studio::{InProcess, Studio};
use common::{TestRoot, blob};
use studio_core::api::{Command, RunOutcome};
use studio_core::{
    CompileError, Error, Frame, MediaSpec, MediaWriter, Millionths, NodeId, ParamValue,
    PixelFormat, Rational, VideoCodec, VideoEncoding,
};
use studio_media::Writer;

fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::new();
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &[]);
    check(&mut engine.client(), &engine.bundles());
}

fn crates() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn painting() -> PathBuf {
    crates().join("studio-ml/tests/fixtures/rembrandt.png")
}

/// What OpenCV draws of the [`painting`]: see `studio-vfx/reference`.
fn reference(low: u32, high: u32) -> Frame {
    let name = format!("studio-vfx/tests/fixtures/outlines-{low}-{high}.png");
    decode(&crates().join(name), PixelFormat::Rgb8).1.remove(0)
}

/// The Edges of `file`, imported, the only output of its Shot.
fn edges_of(film: &mut Film, file: &Path) -> NodeId {
    let asset = ParamValue::Asset(film.import(file));
    let source = film.add("asset_source", [("asset", asset)]);
    let edges = film.add("edges", []);
    film.connect((source, "media"), (edges, "media"));
    film.set_output(edges);
    edges
}

/// Runs the Shot and reads the newest Asset.
fn drawn(film: &mut Film, bundles: &Path) -> (MediaSpec, Vec<Frame>) {
    film.start(None).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
    let (_, newest) = film.assets().pop().unwrap();
    let file = blob(&bundles.join("Lighthouse.studio"), &newest.to_hex());
    decode(&file, PixelFormat::Rgb8)
}

fn assert_same(drawn: &Frame, expected: &Frame) {
    assert_eq!(
        (drawn.width, drawn.height),
        (expected.width, expected.height)
    );
    let pairs = drawn.data.iter().zip(&expected.data);
    let others = pairs.filter(|(drawn, expected)| drawn != expected).count();
    assert_eq!(others, 0, "samples that differ");
}

fn a_painting_has_the_outlines_opencv_draws(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let edges = edges_of(film, &painting());

    let (spec, frames) = drawn(film, bundles);
    let MediaSpec::Image(image) = spec else {
        panic!("expected a still, got {spec:?}");
    };
    assert_eq!(image.codec, "png", "it is lossless");
    assert_same(&frames[0], &reference(100, 200));

    let (project, shot) = (film.project, film.shot);
    let set = |film: &mut Film, name: &str, threshold: f64| {
        film.send(Command::SetParam {
            project,
            owner: shot.into(),
            node: edges,
            name: name.to_owned(),
            value: Some(ParamValue::Number(Millionths::new(threshold).unwrap())),
        })
    };
    set(film, "low_threshold", 20.0);
    set(film, "high_threshold", 60.0);
    assert_same(&drawn(film, bundles).1[0], &reference(20, 60));

    set(film, "low_threshold", 60.5);
    let refused = film.refusal(Command::Compile {
        project,
        owner: shot.into(),
    });
    let Error::GraphInvalid { errors, .. } = refused else {
        panic!("expected GraphInvalid, got {refused:?}");
    };
    let reversed = CompileError::ParamsOutOfOrder {
        node: edges,
        low: "low_threshold".to_owned(),
        high: "high_threshold".to_owned(),
    };
    assert_eq!(errors, [reversed]);
}

#[test]
fn a_painting_has_the_outlines_opencv_draws_in_process() {
    in_process(a_painting_has_the_outlines_opencv_draws);
}

#[test]
fn a_painting_has_the_outlines_opencv_draws_over_json_rpc() {
    over_json_rpc(a_painting_has_the_outlines_opencv_draws);
}

/// Each Frame by itself, at the time it had.
fn a_videos_outlines_are_as_long_and_in_time(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("footage.mkv");
    let painting = decode(&painting(), PixelFormat::Rgb8).1.remove(0);
    let nothing = Frame {
        data: vec![70; painting.data.len()],
        ..painting.clone()
    };
    let at = |millis| Rational::new(millis, 1000).unwrap();
    let encoding = VideoEncoding {
        codec: VideoCodec::Ffv1,
        width: painting.width,
        height: painting.height,
        frame_rate: Rational::whole(3),
        format: painting.format,
        color: painting.color,
    };
    let mut sink = Writer::new()
        .create_timed(&file, &encoding, at(1000))
        .unwrap();
    for (starts, frame) in [(0, &painting), (100, &nothing), (700, &painting)] {
        let pts = at(starts);
        let frame = frame.clone();
        sink.write_frame(&Frame { pts, ..frame }).unwrap();
    }
    sink.finish().unwrap();
    edges_of(film, &file);

    let (spec, frames) = drawn(film, bundles);

    let source = decode(&file, PixelFormat::Rgb8).0;
    assert_eq!(spec, source, "as large, as long and lossless");
    let times: Vec<_> = frames.iter().map(|frame| frame.pts).collect();
    assert_eq!(times, [0, 100, 700].map(at));
    assert_same(&frames[0], &reference(100, 200));
    assert!(frames[1].data.iter().all(|&sample| sample == 0));
    assert_same(&frames[2], &reference(100, 200));
}

#[test]
fn a_videos_outlines_are_as_long_and_in_time_in_process() {
    in_process(a_videos_outlines_are_as_long_and_in_time);
}

#[test]
fn a_videos_outlines_are_as_long_and_in_time_over_json_rpc() {
    over_json_rpc(a_videos_outlines_are_as_long_and_in_time);
}
