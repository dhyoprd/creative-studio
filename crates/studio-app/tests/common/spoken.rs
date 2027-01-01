//! Lines that a Cue has a Voice say, and the sounds that a Voice goes by.

use std::path::{Path, PathBuf};

use studio_core::api::{Command, RunOutcome};
use studio_core::{
    AssetId, BlobHash, Error, MediaSpec, MediaWriter, NodeId, ParamValue, Rational, RunAcceptance,
    RunNeed, SampleDepth, SoundFormat, SoundLayout, TakeOutput, TimeRange, VideoSpec, VoiceChoice,
    VoiceId, VoiceReference,
};
use studio_media::Writer;
use studio_ml::test_provider::SpokenStamp;

use super::blob;
use super::film::Film;
use super::sounds::{RATE, read, write};

/// The samples of a recording of two seconds, in steps that 16 bits have.
pub fn recorded() -> Vec<f32> {
    let step = |index: usize| (index / 100 % 64) as f32 / 128.0;
    Vec::from_iter((0..RATE as usize * 2).map(step))
}

pub fn recording(bundles: &Path) -> PathBuf {
    let file = bundles.join("mara.wav");
    write(&file, SoundLayout::Mono, &recorded());
    file
}

/// From one to another, both counted in half seconds.
pub fn half_seconds(range: [i64; 2]) -> Option<TimeRange> {
    let [start, end] = range.map(|half| Rational::new(half, 2).unwrap());
    Some(TimeRange { start, end })
}

/// Has `voice` go by `asset`, or the part of it between two half seconds.
pub fn refer(film: &mut Film<'_>, voice: VoiceId, asset: AssetId, halves: Option<[i64; 2]>) {
    let range = halves.and_then(half_seconds);
    film.send(Command::SetVoiceReferences {
        project: film.project,
        voice,
        references: vec![VoiceReference { asset, range }],
    });
}

/// A Character with a new Voice, both called `name`.
pub fn cast(film: &mut Film<'_>, name: &str) -> (VoiceChoice, VoiceId) {
    let character = film.create_character(name);
    let voice = film.create_voice(name);
    film.send(Command::SetCharacterVoice {
        project: film.project,
        character,
        voice: Some(voice),
    });
    (VoiceChoice::Character(character), voice)
}

/// Turns to a new Cue, in which `choice` says `text`. Returns the Prompt Node
/// and the one that speaks.
pub fn line(film: &mut Film<'_>, choice: VoiceChoice, text: &str) -> (NodeId, NodeId) {
    let cues = film.snapshot().project.cues.len();
    film.owner = film.create_cue(&format!("Line {cues}"), None).into();
    let text = ParamValue::Text(text.to_owned());
    let prompt = film.add("prompt", [("text", text)]);
    let choice = ParamValue::Voice(Some(choice));
    let speech = film.add("text_to_speech", [("voice", choice)]);
    film.connect((prompt, "text"), (speech, "text"));
    film.set_output(speech);
    (prompt, speech)
}

/// What the owner needs agreed to before it Runs.
pub fn needs(film: &mut Film<'_>) -> Vec<RunNeed> {
    match film.start(None) {
        Err(Error::AcceptanceRequired { needs, .. }) => needs,
        other => panic!("expected AcceptanceRequired, got {other:?}"),
    }
}

pub fn agreeing_to(items: Vec<RunNeed>) -> Option<RunAcceptance> {
    Some(RunAcceptance {
        items,
        ..RunAcceptance::default()
    })
}

/// Runs the owner, agreeing to `items`, and returns what its newest Take holds.
pub fn take(film: &mut Film<'_>, items: Vec<RunNeed>) -> Vec<TakeOutput> {
    film.start(agreeing_to(items)).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
    film.newest_take()
}

/// What `node` made for the Take that holds `outputs`, and its content.
pub fn made(film: &mut Film<'_>, outputs: &[TakeOutput], node: NodeId) -> (MediaSpec, BlobHash) {
    let output = outputs.iter().find(|output| output.node == node).unwrap();
    let assets = film.snapshot().project.assets;
    let asset = assets.iter().find(|asset| asset.id == output.asset);
    let asset = asset.unwrap();
    (asset.spec.clone(), asset.blob)
}

pub fn video_spec(spec: &MediaSpec) -> &VideoSpec {
    match spec {
        MediaSpec::Video(video) => video,
        other => panic!("expected a video, got {other:?}"),
    }
}

/// Runs the owner, agreeing to `items`, and returns the speech it made.
pub fn speech(film: &mut Film<'_>, bundles: &Path, items: Vec<RunNeed>) -> SpokenStamp {
    film.start(agreeing_to(items)).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
    let (_, newest) = film.assets().pop().unwrap();
    let file = blob(&bundles.join("Lighthouse.studio"), &newest.to_hex());
    SpokenStamp::read(&read(&file, SoundLayout::Mono)).expect("speech")
}

/// The bytes of `samples` as 16-bit WAV.
pub fn in_16_bits(samples: &[f32]) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("cut.wav");
    let format = SoundFormat {
        sample_rate: RATE,
        layout: SoundLayout::Mono,
    };
    let mut sink = Writer::new()
        .create_sound(&file, format, SampleDepth::Int16)
        .unwrap();
    sink.write(samples).unwrap();
    sink.finish().unwrap();
    std::fs::read(file).unwrap()
}
