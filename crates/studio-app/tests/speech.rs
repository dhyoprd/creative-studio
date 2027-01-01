//! Ticket #266: lines spoken in a Voice, through the Command/Event API against
//! the test Provider, whose speech tells which text, voice and seed it heard.
//! The main walks run in process and over JSON-RPC.

mod common;

use std::path::{Path, PathBuf};

use common::film::Film;
use common::headless::Headless;
use common::sounds::{RATE, compiled, read, refusals, write};
use common::studio::{InProcess, Studio};
use common::{TestRoot, blob};
use studio_core::api::{Command, Event, NodeOutcome, Reply, RunOutcome};
use studio_core::{
    AssetId, BlobHash, CompileError, EndpointId, Error, FailureKind, LimitUnmet, MediaWriter,
    ModelId, NodeId, ParamValue, ProviderId, ProviderVoice, Rational, RejectionReason,
    RunAcceptance, RunNeed, SampleDepth, SoundFormat, SoundLayout, TimeRange, ToldVoice,
    VoiceChoice, VoiceGap, VoiceId, VoiceRecording, VoiceReference, WhyMissed,
};
use studio_media::Writer;
use studio_ml::test_provider::{
    LONGEST_TEXT, MODEL, OTHER_MODEL_VOICES_ENDPOINT, PROVIDER, SPEECH_ENDPOINT, SpokenStamp,
    VOICES_ENDPOINT, fail_marker, only_on,
};

const LINE: &str = "Nobody has lit the lamp for years.";
const ANSWER: &str = "Then who lit it tonight?";

/// Speech from the test Provider, as if it were in the cloud.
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

/// The samples of a recording of two seconds, in steps that 16 bits have.
fn recorded() -> Vec<f32> {
    let step = |index: usize| (index / 100 % 64) as f32 / 128.0;
    Vec::from_iter((0..RATE as usize * 2).map(step))
}

fn recording(bundles: &Path) -> PathBuf {
    let file = bundles.join("mara.wav");
    write(&file, SoundLayout::Mono, &recorded());
    file
}

fn create_voice(film: &mut Film<'_>, name: &str) -> VoiceId {
    let (project, name) = (film.project, name.to_owned());
    match film.send(Command::CreateVoice { project, name }) {
        Reply::VoiceCreated { voice, .. } => voice,
        other => panic!("expected VoiceCreated, got {other:?}"),
    }
}

/// From one to another, both counted in half seconds.
fn half_seconds(range: [i64; 2]) -> Option<TimeRange> {
    let [start, end] = range.map(|half| Rational::new(half, 2).unwrap());
    Some(TimeRange { start, end })
}

/// Has `voice` go by `asset`, or the part of it between two half seconds.
fn refer(film: &mut Film<'_>, voice: VoiceId, asset: AssetId, halves: Option<[i64; 2]>) {
    let range = halves.and_then(half_seconds);
    film.send(Command::SetVoiceReferences {
        project: film.project,
        voice,
        references: vec![VoiceReference { asset, range }],
    });
}

fn bind(film: &mut Film<'_>, voice: VoiceId, voice_id: &str) {
    film.send(Command::AddVoiceBinding {
        project: film.project,
        voice,
        of: ProviderVoice {
            provider: ProviderId(PROVIDER.to_owned()),
            set: None,
            voice_id: voice_id.to_owned(),
        },
    });
}

/// A Character with a new Voice, both called `name`.
fn cast(film: &mut Film<'_>, name: &str) -> (VoiceChoice, VoiceId) {
    let character = film.create_character(name);
    let voice = create_voice(film, name);
    film.send(Command::SetCharacterVoice {
        project: film.project,
        character,
        voice: Some(voice),
    });
    (VoiceChoice::Character(character), voice)
}

/// Turns to a new Cue, in which `choice` says `text`. Returns the Prompt Node
/// and the one that speaks.
fn line(film: &mut Film<'_>, choice: VoiceChoice, text: &str) -> (NodeId, NodeId) {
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
fn needs(film: &mut Film<'_>) -> Vec<RunNeed> {
    match film.start(None) {
        Err(Error::AcceptanceRequired { needs, .. }) => needs,
        other => panic!("expected AcceptanceRequired, got {other:?}"),
    }
}

fn agreeing_to(items: Vec<RunNeed>) -> Option<RunAcceptance> {
    Some(RunAcceptance {
        items,
        ..RunAcceptance::default()
    })
}

/// Runs the owner, agreeing to `items`, and returns the speech it made.
fn speech(film: &mut Film<'_>, bundles: &Path, items: Vec<RunNeed>) -> SpokenStamp {
    film.start(agreeing_to(items)).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
    let (_, newest) = film.assets().pop().unwrap();
    let file = blob(&bundles.join("Lighthouse.studio"), &newest.to_hex());
    SpokenStamp::read(&read(&file, SoundLayout::Mono)).expect("speech")
}

/// The bytes of `samples` as 16-bit WAV.
fn in_16_bits(samples: &[f32]) -> Vec<u8> {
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

/// Ana goes by a recording of the user's, and Bo by a voice of the Provider's
/// own. Each speaks in their own Cue.
fn two_characters_speak(studio: &mut dyn Studio, bundles: &Path) {
    let file = recording(bundles);
    let film = &mut Film::new(studio, bundles, 24, (640, 360));
    let recording = film.import(&file);
    let content = BlobHash::of(&std::fs::read(&file).unwrap());
    let (ana, ana_voice) = cast(film, "Ana");
    refer(film, ana_voice, recording, Some([1, 3]));
    let (bo, bo_voice) = cast(film, "Bo");
    bind(film, bo_voice, "bo-1");

    // Bo sends nothing of the user's, so nothing is asked.
    let (_, speaks) = line(film, bo, ANSWER);
    let node = compiled(film, speaks);
    assert_eq!(node.endpoint.unwrap().id.0, VOICES_ENDPOINT);
    assert!(matches!(
        node.voice.unwrap().told,
        ToldVoice::Bound { bound_to } if bound_to.voice_id == "bo-1"
    ));
    assert_eq!(node.cost.unwrap().to_string(), "$0.0024", "24 characters");
    let heard = speech(film, bundles, Vec::new());
    assert_eq!(heard, SpokenStamp::by_id(ANSWER, "bo-1", node.seed));

    let (_, speaks) = line(film, ana, LINE);
    let node = compiled(film, speaks);
    assert_eq!(node.endpoint.unwrap().id.0, SPEECH_ENDPOINT);
    let voice = node.voice.unwrap();
    assert_eq!((voice.voice, voice.name.as_str()), (ana_voice, "Ana"));
    assert_eq!(voice.sent()[0].asset, recording);
    let media = RunNeed::MediaConsent {
        endpoint: EndpointId(SPEECH_ENDPOINT.to_owned()),
        terms: None,
    };
    let to_the_voice = RunNeed::VoiceConsent {
        voice: ana_voice,
        name: "Ana".to_owned(),
        recordings: vec![VoiceRecording {
            recording: content,
            range: half_seconds([1, 3]),
        }],
    };
    let both = vec![media.clone(), to_the_voice.clone()];
    assert_eq!(needs(film), both);
    for one in [media, to_the_voice.clone()] {
        let refused = film.start(agreeing_to(vec![one]));
        assert!(
            matches!(&refused, Err(Error::AcceptanceRequired { needs, .. }) if *needs == both),
            "{refused:?}"
        );
    }
    let heard = speech(film, bundles, both);
    let half = RATE as usize / 2;
    let sent = in_16_bits(&recorded()[half..3 * half]);
    assert_eq!(heard, SpokenStamp::by_sounds(LINE, &[sent], node.seed));

    // Neither is asked for again, whatever Ana says, and whatever she is called.
    let (project, name) = (film.project, "Marina".to_owned());
    film.send(Command::RenameVoice {
        project,
        voice: ana_voice,
        name,
    });
    line(film, ana, "It wasn't me.");
    speech(film, bundles, Vec::new());

    // Somebody else is heard in another part of the same recording.
    let (cy, cy_voice) = cast(film, "Cy");
    refer(film, cy_voice, recording, Some([3, 4]));
    line(film, cy, "Nor me.");
    let asked = needs(film);
    assert!(
        matches!(&asked[..], [RunNeed::VoiceConsent { voice, .. }] if *voice == cy_voice),
        "{asked:?}"
    );

    // So may they be in another recording.
    line(film, ana, "Nor was it him.");
    let other = bundles.join("other.wav");
    write(&other, SoundLayout::Mono, &[0.5; 9600]);
    let other = film.import(&other);
    refer(film, ana_voice, other, None);
    let asked = needs(film);
    assert!(
        matches!(&asked[..], [RunNeed::VoiceConsent { name, .. }] if name == "Marina"),
        "{asked:?}"
    );
}

#[test]
fn two_characters_speak_in_process() {
    in_process(two_characters_speak);
}

#[test]
fn two_characters_speak_over_json_rpc() {
    over_json_rpc(two_characters_speak);
}

/// What is told of the Voice decides whether a line is made again.
fn a_line_is_made_again_only_when_its_voice_changed(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (640, 360));
    let project = film.project;
    let (bo, voice) = cast(film, "Bo");
    bind(film, voice, "bo-1");
    line(film, bo, LINE);
    speech(film, bundles, Vec::new());
    assert_eq!(film.jobs().len(), 1);

    film.send(Command::RenameVoice {
        project,
        voice,
        name: "Beau".to_owned(),
    });
    film.send(Command::SetVoiceDescription {
        project,
        voice,
        description: Some("Low and dry".to_owned()),
    });
    assert_eq!(film.run(), RunOutcome::Succeeded);
    assert_eq!(film.jobs().len(), 1, "it is in the cache");

    // Bo is given another Voice, which reaches the line.
    let other = create_voice(film, "Older Bo");
    bind(film, other, "bo-2");
    let VoiceChoice::Character(character) = bo else {
        unreachable!("Bo is a Character");
    };
    film.send(Command::SetCharacterVoice {
        project,
        character,
        voice: Some(other),
    });
    let heard = speech(film, bundles, Vec::new());
    assert_eq!(film.jobs().len(), 2);
    let expected = SpokenStamp::by_id(LINE, "bo-2", 0);
    assert_eq!((heard.text, heard.voice), (expected.text, expected.voice));
}

#[test]
fn a_line_is_made_again_only_when_its_voice_changed_in_process() {
    in_process(a_line_is_made_again_only_when_its_voice_changed);
}

#[test]
fn a_line_is_made_again_only_when_its_voice_changed_over_json_rpc() {
    over_json_rpc(a_line_is_made_again_only_when_its_voice_changed);
}

fn a_line_nobody_can_say_is_refused_with_the_reason(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (640, 360));
    let project = film.project;
    let (bo, voice) = cast(film, "Bo");
    let (prompt, node) = line(film, bo, LINE);
    let advice = &refusals(film)[0];
    assert_eq!(
        *advice,
        CompileError::VoiceWithoutSound {
            node,
            voice,
            name: "Bo".to_owned()
        }
    );

    // No Endpoint takes a longer text in his voice, and none gets a part of it.
    bind(film, voice, "bo-1");
    let long = "a".repeat(LONGEST_TEXT as usize + 1);
    film.set_param(prompt, "text", Some(ParamValue::Text(long)));
    let too_long = LimitUnmet::TextLength {
        given: LONGEST_TEXT + 1,
        most: LONGEST_TEXT,
    };
    let no_recording = LimitUnmet::Voice {
        voice,
        name: "Bo".to_owned(),
        why: VoiceGap::NoReferences,
    };
    let error = &refusals(film)[0];
    let reasons = error.rejected().iter().map(|r| (&*r.endpoint.0, &r.reason));
    let reasons = Vec::from_iter(reasons);
    for (endpoint, unmet) in [
        (VOICES_ENDPOINT, &too_long),
        (SPEECH_ENDPOINT, &no_recording),
    ] {
        let unmet = unmet.clone();
        let reason = RejectionReason::LimitUnmet { unmet };
        assert!(reasons.contains(&(endpoint, &reason)), "{reasons:?}");
    }
    film.pin(node, VOICES_ENDPOINT);
    assert!(
        matches!(&refusals(film)[0], CompileError::LimitUnmet { unmet, .. } if *unmet == too_long)
    );

    let short = ParamValue::Text(LINE.to_owned());
    film.set_param(prompt, "text", Some(short));
    film.send(Command::DeleteVoice { project, voice });
    let VoiceChoice::Character(character) = bo else {
        unreachable!("Bo is a Character");
    };
    let gone = CompileError::CharacterWithoutVoice {
        node,
        character,
        name: "Bo".to_owned(),
    };
    assert_eq!(refusals(film), [gone]);
    film.set_param(
        node,
        "voice",
        Some(ParamValue::Voice(Some(VoiceChoice::Voice(voice)))),
    );
    assert_eq!(refusals(film), [CompileError::UnknownVoice { node, voice }]);
}

#[test]
fn a_line_nobody_can_say_is_refused_with_the_reason_in_process() {
    in_process(a_line_nobody_can_say_is_refused_with_the_reason);
}

#[test]
fn a_line_nobody_can_say_is_refused_with_the_reason_over_json_rpc() {
    over_json_rpc(a_line_nobody_can_say_is_refused_with_the_reason);
}

/// The Endpoint chosen goes down. One that would speak in another way doesn't
/// take over, as it wouldn't be the same voice, and one with the same voices
/// does.
#[test]
fn a_fallback_keeps_the_voice() {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.sounds = true;
        config.providers.test_provider.other_model = true;
    });
    let mut studio = InProcess::new(&root.engine);
    let file = recording(root.bundles());
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (640, 360));
    let recording = film.import(&file);
    let (bo, voice) = cast(film, "Bo");
    bind(film, voice, "bo-1");
    refer(film, voice, recording, None);
    let down = |endpoint| {
        let marker = fail_marker(FailureKind::Unavailable);
        format!("{LINE} {}", only_on(endpoint, &marker))
    };
    let (prompt, node) = line(film, bo, &down(SPEECH_ENDPOINT));
    film.send(Command::SetNodeRouting {
        project: film.project,
        owner: film.owner,
        node,
        model: Some(ModelId(MODEL.to_owned())),
        allow_other_models: true,
    });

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
    let unmet = LimitUnmet::Voice {
        voice,
        name: "Bo".to_owned(),
        why: VoiceGap::OtherVoice,
    };
    let reason = RejectionReason::LimitUnmet { unmet };
    let why = WhyMissed::RuledOut { reason };
    let ruled_out = missed.iter().filter(|missed| missed.why == why);
    let ruled_out = Vec::from_iter(ruled_out.map(|missed| &*missed.endpoint.0));
    assert!(ruled_out.contains(&VOICES_ENDPOINT), "{missed:?}");
    assert!(
        ruled_out.contains(&OTHER_MODEL_VOICES_ENDPOINT),
        "{missed:?}"
    );

    film.send(Command::SetVoiceReferences {
        project: film.project,
        voice,
        references: Vec::new(),
    });
    let text = down(VOICES_ENDPOINT);
    film.set_param(prompt, "text", Some(ParamValue::Text(text.clone())));
    let heard = speech(film, root.bundles(), Vec::new());
    assert_eq!(heard.voice, SpokenStamp::by_id(&text, "bo-1", 0).voice);
    let last = film.jobs().pop().unwrap();
    assert_eq!(last.ran_on.0, OTHER_MODEL_VOICES_ENDPOINT);
}
