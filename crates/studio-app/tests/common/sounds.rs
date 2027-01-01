//! Sounds that tests write, and what the engine makes of them, read back.

use std::path::{Path, PathBuf};

use studio_core::api::{Command, Reply, RunOutcome};
use studio_core::{
    AudioSpec, CompileError, DagNode, EditRate, Error, Format, JobRequest, MediaReader, MediaSpec,
    MediaWriter, Millionths, NodeId, ParamValue, Rational, RejectionReason, SampleDepth,
    SoundFormat, SoundLayout, VideoCodec, VideoEncoding, VideoSound,
};
use studio_media::{Decoding, Reader, Writer};
use studio_ml::test_provider::Frames;

use super::film::Film;
use super::headless::Headless;
use super::studio::{InProcess, Studio};
use super::{TestRoot, blob};

pub const RATE: u32 = SoundFormat::PROJECT.sample_rate;

/// Writes `samples`, interleaved, to `file` as 48 kHz float.
pub fn write(file: &Path, layout: SoundLayout, samples: &[f32]) {
    let format = SoundFormat {
        sample_rate: RATE,
        layout,
    };
    let mut sink = Writer::new()
        .create_sound(file, format, SampleDepth::Float32)
        .unwrap();
    sink.write(samples).unwrap();
    sink.finish().unwrap();
}

/// Writes a video of 128 by 96 pixels to `file`, as WebM: a second of what the
/// test Provider makes of `prompt`, with `samples` of one channel as its sound.
pub fn write_video(file: &Path, prompt: &str, samples: &[f32]) {
    let frames = Frames::new(&JobRequest::TextToVideo {
        audio: None,
        prompt: prompt.to_owned(),
        duration: Rational::whole(1),
        frame_size: Format::new(128, 96).unwrap(),
        resolution: None,
        rate: EditRate::new(24, 1).unwrap(),
        camera: None,
        characters: Vec::new(),
        controls: Vec::new(),
        seed: 7,
    });
    let frames = frames.unwrap();
    let encoding = VideoEncoding {
        codec: VideoCodec::Vp9,
        ..frames.encoding()
    };
    let sound = SoundFormat {
        sample_rate: RATE,
        layout: SoundLayout::Mono,
    };
    let writer = Writer::new();
    let mut sink = writer.create_with_sound(file, &encoding, sound).unwrap();
    for frame in frames.iter() {
        sink.write_frame(&frame).unwrap();
    }
    sink.write_sound(samples).unwrap();
    sink.finish().unwrap();
}

/// All of the sound of `file` at 48 kHz, interleaved.
pub fn read(file: &Path, layout: SoundLayout) -> Vec<f32> {
    let format = SoundFormat {
        sample_rate: RATE,
        layout,
    };
    let reader = Reader::new(Decoding::Software);
    let mut stream = reader.open_sound(file, format).unwrap();
    let mut samples = Vec::new();
    let mut block = vec![0.0; 4096 * layout.channels()];
    loop {
        let count = stream.read(&mut block).unwrap();
        if count == 0 {
            return samples;
        }
        samples.extend_from_slice(&block[..count * layout.channels()]);
    }
}

/// What there is to hear in the video `file`.
pub fn sound_of(file: &Path) -> Option<VideoSound> {
    let reader = Reader::new(Decoding::Software);
    reader.measure_sound(file, &|| false).unwrap()
}

/// How far a sample may be from what it should be.
pub const TOLERANCE: f32 = 1e-6;

pub fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::new();
    check(&mut InProcess::new(&root.engine), root.bundles());
}

pub fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &[]);
    check(&mut engine.client(), &engine.bundles());
}

/// Sound from the test Provider, as if it were in the cloud.
pub fn in_process_from_the_cloud(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.sounds = true;
        config.providers.test_provider.cloud = true;
    });
    check(&mut InProcess::new(&root.engine), root.bundles());
}

/// [`in_process_from_the_cloud`], over JSON-RPC.
pub fn over_json_rpc_from_the_cloud(check: fn(&mut dyn Studio, &Path)) {
    let flags = ["--test-provider-sounds", "--test-provider-cloud"];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles());
}

pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures")
        .join(name)
}

pub fn number(value: f64) -> ParamValue {
    ParamValue::Number(Millionths::new(value).unwrap())
}

pub fn millis(value: i64) -> ParamValue {
    ParamValue::Rational(Rational::new(value, 1000).unwrap())
}

/// A film whose Shot has an Asset source of `file`.
pub fn film_of<'a>(studio: &'a mut dyn Studio, bundles: &Path, file: &Path) -> (Film<'a>, NodeId) {
    let mut film = Film::new(studio, bundles, 24, (128, 96));
    let source = source(&mut film, file);
    (film, source)
}

/// Adds an Asset source of `file`.
pub fn source(film: &mut Film<'_>, file: &Path) -> NodeId {
    let asset = ParamValue::Asset(film.import(file));
    film.add("asset_source", [("asset", asset)])
}

/// Adds a `node_type` that is fed by the output `port` of `from`.
pub fn fed<const N: usize>(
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
pub fn heard(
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
    (spec, read(&file, layout))
}

pub fn refusals(film: &mut Film<'_>) -> Vec<CompileError> {
    let (project, owner) = (film.project, film.owner);
    let Error::GraphInvalid { errors, .. } = film.refusal(Command::Compile { project, owner })
    else {
        panic!("expected GraphInvalid");
    };
    errors
}

/// Why `endpoint` was ruled out for the only Node of the owner that no Endpoint
/// can run.
pub fn why_not(film: &mut Film<'_>, endpoint: &str) -> RejectionReason {
    let refused = refusals(film);
    let [error] = &refused[..] else {
        panic!("expected one error, got {refused:?}");
    };
    let mut rejected = error.rejected().iter();
    let rejected = rejected.find(|rejected| rejected.endpoint.0 == endpoint);
    let rejected = rejected.unwrap_or_else(|| panic!("{error:?}"));
    rejected.reason.clone()
}

/// How long compile says that the sound of `node` is.
pub fn known_length(film: &mut Film<'_>, node: NodeId) -> Option<Rational> {
    compiled(film, node).sound_length
}

/// What compile makes of `node`.
pub fn compiled(film: &mut Film<'_>, node: NodeId) -> DagNode {
    let (project, owner) = (film.project, film.owner);
    let Reply::Compiled { dag, .. } = film.send(Command::Compile { project, owner }) else {
        panic!("expected Compiled");
    };
    let mut nodes = dag.nodes.into_iter();
    nodes.find(|of| of.id == node).unwrap()
}

pub fn assert_close(heard: &[f32], expected: &[f32]) {
    assert_within(heard, expected, TOLERANCE);
}

/// Checks that no sample is further than `tolerance` from what it should be.
pub fn assert_within(heard: &[f32], expected: &[f32], tolerance: f32) {
    assert_eq!(heard.len(), expected.len());
    let apart = |(heard, expected): (&f32, &f32)| (heard - expected).abs() > tolerance;
    if let Some(at) = heard.iter().zip(expected).position(apart) {
        panic!("{} and not {} at {at}", heard[at], expected[at]);
    }
}

/// The samples of `sound` with silence after them, for `length` seconds.
pub fn filled_up(mut sound: Vec<f32>, length: Rational) -> Vec<f32> {
    let samples = length.num() * i64::from(RATE) / i64::from(length.den());
    let samples = usize::try_from(samples).unwrap();
    assert!(samples > sound.len(), "there is something to fill up");
    sound.resize(samples, 0.0);
    sound
}
