//! The M5 acceptance scenario (ticket #283): a Character gets a Voice and says
//! two lines, a narration goes with two Shots, and all of it is heard on the
//! Timeline and in the Export. It comes after M4's steps (`m4_scenario`), on the
//! project that they leave behind, and like them is written once for both
//! transports. fal, ElevenLabs and the host of the weights are a server on this
//! machine, which the real adapters talk to.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use studio_core::api::{Command, Event, ExportOutcome, NodeOutcome, Reply};
use studio_core::{
    AssetId, CharacterId, Clip, ClipId, ClipSoundChange, ClipSource, CloneGap, CloningOutcome,
    CompileError, CompileWarning, CueFit, CueId, DagNode, Error, Estimate, ExportCodec, Gain,
    LANGUAGE_PARAM, NodeId, Owner, ParamValue, Place, Project, ProviderId, Rational, Reach,
    RejectionReason, RoutingPolicy, RoutingPreset, RunAcceptance, RunNeed, ShotId, SoundLayout,
    TakeId, TakeOutput, TimeRange, ToldVoice, TrackId, TrackKind, TrackSound, VideoSound,
    VoiceBinding, VoiceChoice, VoiceId, VoiceMade, WORDS_PARAM,
};
use studio_ml::loopback::{Body, Exchange, Fault, Loopback, Recording};
use studio_ml::weights::fixtures;
use studio_ml::{ELEVENLABS, FAL};

use super::blob;
use super::cloning::{bindings, clone_voice, cloned, clones, gaps, needs_to_clone};
use super::fal::{
    LIP_SYNC_ENDPOINT, SPEECH_ENDPOINT, TURBO_SPEECH_ENDPOINT, recordings, upload_of_a_sound,
    upload_of_a_video,
};
use super::film::Film;
use super::m3_scenario::{
    self, Heard, Setup, Stage, assert_reached, compile, download, economy, endpoint_of, finish, id,
    new_shot, on_fal, received, run_again_for_free, set_policy, takes, text,
};
use super::m4_scenario::{agree_and_run, answer, nothing_is_made_again, reopened};
use super::secrecy::{KEY, NEW_KEY, OTHER_ACCOUNT, of_account, set, with_account};
use super::shot::{outcomes, submitted, yielded};
use super::sounds::{RATE, assert_within, compiled, fixture, read, sound_of};
use super::spoken::{in_16_bits, refer};

const CLONES: &str = "elevenlabs/instant-voice-clone";
const SPEAKS: &str = "elevenlabs/eleven-v4";
/// What ElevenLabs calls the clone.
const VOICE: &str = "voice_clone_1";

/// What is said, and what it sounds like here.
#[derive(Clone, Copy)]
struct Line {
    text: &'static str,
    seconds: usize,
    pitch: f32,
}

const LINES: [Line; 2] = [
    Line {
        text: "Who lit the lamp?",
        seconds: 1,
        pitch: 220.0,
    },
    Line {
        text: "Nobody has for years.",
        seconds: 1,
        pitch: 330.0,
    },
];
/// The narration, as long as its Shots, and another that is longer.
const NARRATION: Line = Line {
    text: "The lamp had been dark since the war.",
    seconds: 5,
    pitch: 440.0,
};
const LONGER: Line = Line {
    text: "The lamp had been dark since the war, and nobody went up there.",
    seconds: 7,
    pitch: 550.0,
};

/// How long the recording is that the Voice is made from.
const RECORDED: usize = 12;

/// Stands in for fal, for ElevenLabs and for the host of the weights.
pub fn server() -> Loopback {
    let speech = Recording::load("elevenlabs/speech_made");
    let spoken = [LINES[0], LINES[1], NARRATION, LONGER].map(|line| said(&speech, line));
    let speech = Recording {
        exchanges: spoken.into(),
        ..speech
    };
    let (video, _) = upload_of_a_video();
    let (sound, _) = upload_of_a_sound();
    let [mut lips] = recordings(["fal/picture_animated"])
        .try_into()
        .expect("one of them");
    answer(&mut lips, LIP_SYNC_ENDPOINT, None);
    Loopback::replay([
        with_account(a_clone_is_made()),
        speech,
        video,
        sound,
        lips,
        fixtures::host(),
    ])
}

/// ElevenLabs as it clones a Voice called Mara, and has the clone from then on,
/// for an account on a plan with WAV.
pub fn a_clone_is_made() -> Recording {
    let recorded = Recording::load("elevenlabs/voice_cloned");
    let json = serde_json::to_string(&recorded).unwrap();
    let json = json.replace("Ada", "Mara").replace("starter", "pro");
    let mut cloning: Recording = serde_json::from_str(&json).unwrap();
    cloning
        .exchanges
        .retain(|exchange| exchange.response.status == 200 && exchange.request.method != "DELETE");
    cloning
}

/// The samples of a tone at `pitch`, none of them over a quarter of full scale.
fn tone(seconds: usize, pitch: f32) -> Vec<f32> {
    let turn = std::f32::consts::TAU * pitch / RATE as f32;
    let samples = 0..seconds * RATE as usize;
    Vec::from_iter(samples.map(|at| (at as f32 * turn).sin() * 0.25))
}

/// The recording that the Voice is made from, as a file.
fn recording_of_mara() -> Vec<u8> {
    in_16_bits(&tone(RECORDED, 150.0))
}

/// The answer in `speech` for `line`, spoken by the clone. Each of its letters
/// takes as long.
fn said(speech: &Recording, line: Line) -> Exchange {
    let Line {
        text,
        seconds,
        pitch,
    } = line;
    let is_spoken = |exchange: &&Exchange| exchange.request.method == "POST";
    let mut exchange = (speech.exchanges.iter().find(is_spoken).unwrap()).clone();
    exchange.request.url = exchange.request.url.replace("voice_ada", VOICE);
    exchange.request.body = Some(Body::Json(json!({
        "model_id": "eleven_v4",
        "seed": 0,
        "text": text,
        "language_code": "en",
    })));
    let Some(Body::Bytes(sound)) = Body::of(&in_16_bits(&tone(seconds, pitch))) else {
        panic!("a sound is no text");
    };
    let letters = Vec::from_iter(text.chars().map(String::from));
    let time = |at: usize| (at * seconds) as f64 / letters.len() as f64;
    let alignment = json!({
        "characters": letters,
        "character_start_times_seconds": Vec::from_iter((0..letters.len()).map(time)),
        "character_end_times_seconds": Vec::from_iter((1..=letters.len()).map(time)),
    });
    exchange.response.body = Some(Body::Json(json!({
        "audio_base64": sound,
        "alignment": alignment,
        "normalized_alignment": alignment,
    })));
    exchange
}

/// Runs the scenario on the engine of `stage`, which must have run M4's.
/// Returns every reply, error and event, for the search for keys and accounts.
/// Panics at the first expectation that fails.
pub fn run(stage: &mut dyn Stage, server: &Loopback) -> String {
    let heard = Heard::default();
    let setup = Setup {
        vendor: server.port(),
        z_image: true,
        faces: true,
    };
    stage.restart(setup);
    let bundle = m3_scenario::bundle(stage);
    let files = stage.bundles().join("m5");
    std::fs::create_dir_all(&files).unwrap();

    let mut studio = heard.by(stage.client());
    let mut film = reopened(&mut studio, &bundle);
    let picture = what_m4_left(&mut film, server, &files);
    let recording = a_sound_on_the_timeline(&mut film, &files);
    let (mara, voice) = a_voice_of_hers(&mut film, server, recording);
    let dialogue = two_lines(&mut film, server, mara, picture);
    another_account(&mut film, server, &dialogue, voice);
    let [quay, beacon] = the_scene_around(&mut film, dialogue.shot);
    let narration = a_narration(&mut film, server, [dialogue.shot, beacon]);
    seeded(&mut film, &narration, [quay, dialogue.shot, beacon]);
    exported(&mut film, &bundle, &files);
    offline(&mut film, server, &dialogue, &narration);
    let (before, jobs) = (film.snapshot().project, film.jobs().len());
    // It asks again whose key it is, and whether the clone is still there.
    let sent = received(server, "POST", "").len();
    drop(studio);
    stage.restart(setup);

    let mut studio = heard.by(stage.client());
    let mut film = reopened(&mut studio, &bundle);
    step("the next engine: all of it is there, and nothing runs again");
    assert_eq!(film.snapshot().project, before);
    assert_eq!(gaps(&mut film), [None]);
    for shot in [dialogue.shot, beacon] {
        film.turn_to(shot);
        nothing_is_made_again(&mut film);
    }
    film.owner = narration.cue.into();
    film.start(None).expect("there is nothing to agree to");
    assert_eq!(submitted(&finish(&mut film)), []);
    assert_eq!(film.jobs().len(), jobs);
    assert_eq!(received(server, "POST", "").len(), sent);

    let known = [
        "api.elevenlabs.io",
        "queue.fal.run",
        "rest.fal.ai",
        "v3b.fal.media",
        "weights.example",
    ];
    assert_reached(server, known);
    heard.take()
}

fn step(name: &str) {
    println!("m5 scenario: {name}");
}

/// The best of fal's and ElevenLabs' Endpoints. What this machine has would do
/// for less.
pub fn in_the_cloud() -> RoutingPolicy {
    let providers = [FAL, ELEVENLABS].map(|provider| ProviderId(provider.to_owned()));
    RoutingPolicy {
        preset: RoutingPreset::Quality,
        allowed_providers: Some(providers.into()),
        ..RoutingPolicy::default()
    }
}

/// Nobody has a Voice, there is no Cue, and what was made is still there.
/// Returns the video of the first Shot.
fn what_m4_left(film: &mut Film<'_>, server: &Loopback, files: &Path) -> AssetId {
    step("the project from before: no Cues, no Voices, and a re-run is all hits");
    let project = film.snapshot().project;
    assert_eq!((project.cues.len(), project.voices.len()), (0, 0));
    assert_eq!(project.clones, []);
    for (name, policy) in [
        ("Foghorn", economy()),
        ("Directed", on_fal()),
        ("Lighthouse", on_fal()),
    ] {
        let mut shots = project.storyboard.shots();
        film.turn_to(shots.find(|shot| shot.name == name).unwrap().id);
        set_policy(film, policy);
        nothing_is_made_again(film);
        run_again_for_free(film, server);
    }
    assert_eq!(server.requests().len(), 0);

    step("an Export of its pictures has no sound track");
    let (project, shot) = (film.project, film.shot);
    let [track] = &film.snapshot().project.timeline.tracks[..] else {
        panic!("M3 added one Track");
    };
    let track = track.id;
    let source = ClipSource::following(shot);
    place(film, track, source, Rational::ZERO, span(0, 1));
    let silent = files.join("silent.webm");
    export(film, &silent, None);
    assert_eq!(sound_of(&silent), Some(VideoSound::Silent { note: None }));
    film.send(Command::Undo { project });
    takes(film).last().unwrap().outputs[0].asset
}

pub fn span(start: i64, end: i64) -> TimeRange {
    let [start, end] = [start, end].map(Rational::whole);
    TimeRange { start, end }
}

/// Places a `stretch` of `source`, to be heard or seen from `start` on.
pub fn place(
    film: &mut Film<'_>,
    track: TrackId,
    source: ClipSource,
    start: Rational,
    stretch: TimeRange,
) -> ClipId {
    let placed = film.in_one_step(Command::PlaceClip {
        project: film.project,
        track,
        source,
        start,
        in_point: stretch.start,
        out_point: stretch.end,
        with_sound: false,
    });
    match placed {
        Reply::ClipPlaced { clip, .. } => clip,
        other => panic!("expected ClipPlaced, got {other:?}"),
    }
}

/// Exports the Timeline, or `range` of it.
pub fn export(film: &mut Film<'_>, file: &Path, range: Option<TimeRange>) {
    film.send(Command::Export {
        project: film.project,
        codec: ExportCodec::Vp9,
        path: file.to_owned(),
        range,
    });
    let outcome = loop {
        if let Event::ExportFinished { outcome, .. } = film.studio.next_event() {
            break outcome;
        }
    };
    let fine = ExportOutcome::Succeeded {
        over_full_scale: false,
    };
    assert_eq!(outcome, fine);
}

/// Imports somebody speaking, and has a part of it heard.
fn a_sound_on_the_timeline(film: &mut Film<'_>, files: &Path) -> AssetId {
    step("a sound: imported, placed, turned down and faded, undone and redone");
    let file = files.join("mara.wav");
    std::fs::write(&file, recording_of_mara()).unwrap();
    let recording = film.import(&file);
    let project = film.project;
    let kind = TrackKind::Audio(TrackSound::plain(SoundLayout::Stereo));
    let Reply::TrackAdded { track, .. } = film.in_one_step(Command::AddTrack { project, kind })
    else {
        panic!("expected TrackAdded");
    };
    let source = ClipSource::Asset { asset: recording };
    let clip = place(film, track, source, Rational::whole(1), span(2, 6));
    let change = ClipSoundChange {
        gain: Some(Gain::new(-600).unwrap()),
        fade_in: Some(Rational::new(1, 2).unwrap()),
        fade_out: Some(Rational::whole(1)),
        crossfade: None,
    };
    film.in_one_step(Command::SetClipSound {
        project,
        clip,
        change,
    });
    let placed = clip_of(film, clip).1;
    assert_eq!(placed.sound, change.of(Default::default()));
    recording
}

/// `clip` and the Track it is on.
fn clip_of(film: &mut Film<'_>, clip: ClipId) -> (TrackId, Clip) {
    let timeline = film.snapshot().project.timeline;
    let (track, clip) = timeline.clip(clip).expect("the Clip");
    (track, clip.clone())
}

fn a_voice_of_hers(
    film: &mut Film<'_>,
    server: &Loopback,
    recording: AssetId,
) -> (CharacterId, VoiceId) {
    step("a Voice: made from it, given to Mara, and cloned once that is agreed");
    set_policy(film, in_the_cloud());
    let characters = film.characters().into_iter();
    let mut named = characters.filter(|character| character.name == "Mara");
    let mara = named.next().expect("M4 made her").id;
    let voice = film.create_voice("Mara");
    refer(film, voice, recording, None);
    film.in_one_step(Command::SetCharacterVoice {
        project: film.project,
        character: mara,
        voice: Some(voice),
    });

    let refused = film.refusal(clone_voice(film, voice, None));
    let Error::AcceptanceRequired { new_cost, needs } = refused else {
        panic!("expected AcceptanceRequired, got {refused:?}");
    };
    // It takes a place in the plan, and no money.
    assert_eq!(new_cost, Estimate::default());
    let [media, to_the_voice] = &needs[..] else {
        panic!("expected two needs, got {needs:?}");
    };
    assert!(
        matches!(media, RunNeed::MediaConsent { endpoint, terms: Some(_) } if *endpoint == id(CLONES))
    );
    assert!(
        matches!(to_the_voice, RunNeed::VoiceConsent { name, .. } if name == "Mara"),
        "{to_the_voice:?}"
    );
    assert_eq!(needs_to_clone(film, voice), needs, "nothing came of it");
    assert_eq!(received(server, "POST", "voices/add").len(), 0);

    let agreed = RunAcceptance {
        max_cost_usd: Some(new_cost.usd),
        items: needs,
    };
    film.send(clone_voice(film, voice, Some(agreed)));
    assert_eq!(cloned(film), CloningOutcome::Succeeded);

    let [sent] = &received(server, "POST", "voices/add")[..] else {
        panic!("expected one form");
    };
    let sent = sent.form().expect("a form");
    assert_eq!((&*sent[0].name, &*sent[0].bytes), ("name", &b"Mara"[..]));
    assert!(
        sent[1].bytes == recording_of_mara(),
        "the recording as it is"
    );
    assert_eq!(gaps(film), [None]);
    let clone = clones(film).remove(0).clone;
    assert_eq!(clone.voice.voice_id, VOICE);
    let bound = VoiceBinding {
        voice: clone.voice,
        made: VoiceMade::Cloned {
            account: clone.account,
        },
    };
    assert_eq!(bindings(film, voice), [bound]);
    (mara, voice)
}

/// A Shot in which Mara says both lines, and a video has its lips moved to the
/// second.
struct Dialogue {
    shot: ShotId,
    lines: [NodeId; 2],
    lips: NodeId,
}

fn two_lines(
    film: &mut Film<'_>,
    server: &Loopback,
    mara: CharacterId,
    picture: AssetId,
) -> Dialogue {
    step("two lines: spoken by the clone, laid out, and the lips moved to one");
    new_shot(film, "Dialogue");
    let video = film.add("asset_source", [("asset", ParamValue::Asset(picture))]);
    let lines = LINES.map(|line| {
        let voice = VoiceChoice::Character(mara);
        speaks(film, voice, line).1
    });
    // Both are heard in the one, and only the second in the other.
    let places = [Place::START, Place::At(Rational::whole(2))];
    let [dialogue, alone] = [false, true].map(|alone| {
        let mix = film.add("mix", []);
        for (at, line) in lines.into_iter().enumerate() {
            let input = format!("audio_{}", at + 1);
            film.connect((line, "audio"), (mix, &input));
            let place = Some(ParamValue::Place(places[at]));
            film.set_param(mix, &format!("{input}_place"), place);
        }
        if alone {
            film.set_param(mix, "audio_1_silenced", Some(ParamValue::Bool(true)));
        }
        mix
    });
    let lips = film.add("lip_sync", []);
    film.connect((video, "media"), (lips, "video"));
    film.connect((alone, "audio"), (lips, "audio"));
    film.set_output(lips);
    film.set_output(dialogue);

    let (needs, events, take) = agree_and_run(film);

    // All that is sent was made from words, and none of it is the user's own.
    assert_eq!(needs, []);
    for node in [lines[0], lines[1], lips] {
        assert_eq!(outcomes(&events)[&node], NodeOutcome::Executed);
    }
    assert_eq!(take.outputs.len(), 2, "the video and the Dialogue");
    the_lines_were_asked_for(server);
    the_lips_got_the_second(server);
    run_again_for_free(film, server);
    Dialogue {
        shot: film.shot,
        lines,
        lips,
    }
}

fn the_lines_were_asked_for(server: &Loopback) {
    let asked = received(server, "POST", "text-to-speech");
    let texts = asked.iter().map(|request| {
        let voice = format!("/v1/text-to-speech/{VOICE}/with-timestamps");
        assert_eq!(request.url.path(), voice);
        let input: Value = serde_json::from_slice(&request.body).unwrap();
        input["text"].as_str().unwrap().to_owned()
    });
    let texts: BTreeSet<_> = texts.collect();
    assert_eq!(texts, LINES.map(|line| line.text.to_owned()).into());
}

/// The second line was sent where it is in the Dialogue, with silence around
/// it, as long as the video.
fn the_lips_got_the_second(server: &Loopback) {
    let uploads = received(server, "PUT", ".wav");
    let [sent] = &uploads[..] else {
        panic!("expected one sound");
    };
    let sent = received_sound(&sent.body);
    let silence = |seconds| vec![0.0; seconds * RATE as usize];
    let line = tone(LINES[1].seconds, LINES[1].pitch);
    // No further off than 16 bits make it.
    assert_within(&sent, &[silence(2), line, silence(1)].concat(), 1e-4);
    let [request] = &received(server, "POST", LIP_SYNC_ENDPOINT)[..] else {
        panic!("expected one submission");
    };
    let input: Value = serde_json::from_slice(&request.body).unwrap();
    let upload = uploads[0].url.as_str().split('?').next().unwrap();
    assert_eq!(input["audio_url"], upload);
}

/// Adds a Prompt of `line` and the Node that says it in `voice`.
fn speaks(film: &mut Film<'_>, voice: VoiceChoice, line: Line) -> (NodeId, NodeId) {
    let prompt = film.add("prompt", [text(line.text)]);
    let english = ParamValue::Text("en".to_owned());
    let speech = film.add(
        "text_to_speech",
        [
            ("voice", ParamValue::Voice(Some(voice))),
            (LANGUAGE_PARAM, english),
        ],
    );
    film.connect((prompt, "text"), (speech, "text"));
    film.pin(speech, SPEAKS);
    (prompt, speech)
}

/// The samples of the sound that `bytes` are.
fn received_sound(bytes: &[u8]) -> Vec<f32> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sent.wav");
    std::fs::write(&file, bytes).unwrap();
    read(&file, SoundLayout::Mono)
}

/// Mara's clone is in the account of the first key.
fn another_account(film: &mut Film<'_>, server: &Loopback, dialogue: &Dialogue, voice: VoiceId) {
    step("a key for another account: no clone, and the recording takes its place");
    let other = of_account(a_clone_is_made(), OTHER_ACCOUNT);
    let whose = |exchange: &Exchange| exchange.request.url.ends_with("/v1/user");
    let other = other.exchanges.into_iter().find(whose);
    let other = other.expect("it is asked whose key it is").response;
    server.script("/v1/user", [Fault::Answer(other)]);
    film.send(set(ELEVENLABS, KEY));
    assert_eq!(gaps(film), [Some(CloneGap::OtherAccount)]);

    let errors = compile(film).expect_err("both are pinned to ElevenLabs");
    let why = Vec::from_iter(errors.iter().map(CompileError::to_string));
    assert!(
        why.len() == 2 && why.iter().all(|why| why.contains("another account")),
        "{why:?}"
    );
    for line in dialogue.lines {
        film.unpin(line);
    }
    let (dag, _) = compile(film).expect("fal speaks as in a recording");
    for line in dialogue.lines {
        let node = dag.nodes.iter().find(|node| node.id == line).unwrap();
        let endpoint = endpoint_of(node);
        assert!(
            [SPEECH_ENDPOINT, TURBO_SPEECH_ENDPOINT].contains(&endpoint),
            "{endpoint}"
        );
        assert!(by_recording(node), "{:?}", node.voice);
        let says_so = |warning: &CompileWarning| matches!(warning, CompileWarning::CloneAbsent { voice: of, gap: CloneGap::OtherAccount, .. } if *of == voice);
        assert!(node.warnings.iter().any(says_so), "{:?}", node.warnings);
    }

    film.send(set(ELEVENLABS, NEW_KEY));
    assert_eq!(gaps(film), [None]);
    for line in dialogue.lines {
        film.pin(line, SPEAKS);
    }
    run_again_for_free(film, server);
}

/// Whether the Voice of `node` is told by sounds of it.
fn by_recording(node: &DagNode) -> bool {
    let voice = node.voice.as_ref().expect("somebody says it");
    matches!(voice.told, ToldVoice::References { .. })
}

/// A Scene with `dialogue` between two Shots of a video that has sound of its
/// own. Returns those.
fn the_scene_around(film: &mut Film<'_>, dialogue: ShotId) -> [ShotId; 2] {
    let [quay, beacon] = ["Quay", "Beacon"].map(|name| {
        new_shot(film, name);
        let video = film.import(&fixture("counter-sound.webm"));
        let source = film.add("asset_source", [("asset", ParamValue::Asset(video))]);
        film.set_output(source);
        film.start(None).expect("there is nothing to agree to");
        finish(film);
        film.shot
    });
    let project = film.project;
    let Reply::SceneCreated { scene, .. } = film.send(Command::CreateScene {
        project,
        name: "Harbour".to_owned(),
        index: None,
    }) else {
        panic!("expected SceneCreated");
    };
    for shot in [quay, dialogue, beacon] {
        film.send(Command::MoveShot {
            project,
            shot,
            scene: Some(scene),
            index: None,
        });
    }
    [quay, beacon]
}

/// A Cue with a Take that fits its Shots, which is selected, and one that is
/// longer.
struct Narration {
    cue: CueId,
    speech: NodeId,
    longer: TakeId,
}

fn a_narration(film: &mut Film<'_>, server: &Loopback, shots: [ShotId; 2]) -> Narration {
    step("a narration: a Cue that belongs to two Shots, and its word timings");
    let project = film.project;
    let cue = film.create_cue("Narration", None);
    film.in_one_step(Command::SetAnchoredShots {
        project,
        cue,
        shots: shots.to_vec(),
    });
    film.owner = cue.into();
    let voices = film.snapshot().project.voices;
    let (prompt, speech) = speaks(film, VoiceChoice::Voice(voices[0].id), NARRATION);
    film.set_param(speech, WORDS_PARAM, Some(ParamValue::Bool(true)));
    film.set_output(speech);

    let [fitting, longer] = [NARRATION, LONGER].map(|line| {
        let (name, words) = text(line.text);
        film.set_param(prompt, name, Some(words));
        film.start(None).expect("the clone needs no consent");
        let events = finish(film);
        assert_eq!(submitted(&events), [speech]);
        let [TakeOutput { words, .. }] = &film.newest_take()[..] else {
            panic!("expected one sound");
        };
        let words = words.as_ref().expect("its word timings").words();
        let said = Vec::from_iter(words.iter().map(|word| word.text.as_str()));
        assert_eq!(said, Vec::from_iter(line.text.split(' ')));
        let end = Rational::whole(line.seconds as i64);
        assert_eq!(words.last().unwrap().end, end);
        yielded(&events)
    });
    select(film, cue.into(), fitting);
    assert_eq!(received(server, "POST", "text-to-speech").len(), 4);
    Narration {
        cue,
        speech,
        longer,
    }
}

fn select(film: &mut Film<'_>, owner: Owner, take: TakeId) {
    film.in_one_step(Command::SelectTake {
        project: film.project,
        owner,
        take,
    });
}

fn seeded(film: &mut Film<'_>, narration: &Narration, shots: [ShotId; 3]) {
    step("seeding: pictures with their sound, and the Cue at its first Shot");
    let (project, cue) = (film.project, narration.cue);
    let seed = Command::SeedTimeline {
        project,
        track: None,
    };
    let Reply::TimelineSeeded {
        placed,
        sounds,
        cues,
        unplaced_cues,
        ..
    } = film.in_one_step(seed)
    else {
        panic!("expected TimelineSeeded");
    };
    assert_eq!(unplaced_cues, []);
    let whole = Rational::whole;
    let stretch = |clip: &Clip| [clip.start, clip.in_point, clip.out_point];
    let pictures = [[0, 0, 1], [1, 0, 4], [5, 0, 1]].map(|times| times.map(whole));
    for (at, shot) in shots.into_iter().enumerate() {
        let (_, picture) = clip_of(film, placed[at]);
        let (_, sound) = clip_of(film, sounds[at]);
        for clip in [&picture, &sound] {
            assert_eq!(clip.source, ClipSource::following(shot));
            assert_eq!(stretch(clip), pictures[at]);
        }
        assert_eq!(picture.linked, Some(sound.id));
        assert_eq!(sound.linked, Some(picture.id));
    }
    let [narrated] = cues[..] else {
        panic!("expected one Clip of a Cue, got {cues:?}");
    };
    let (_, clip) = clip_of(film, narrated);
    assert_eq!(clip.source, ClipSource::following(cue));
    // The first Shot of the Scene isn't one of its own.
    assert_eq!(stretch(&clip), [1, 0, 5].map(whole));

    let fit = |film: &mut Film<'_>| match film.send(Command::CueFit { project, cue }) {
        Reply::CueFit { fit } => fit,
        other => panic!("expected CueFit, got {other:?}"),
    };
    let known = |late_by, unheard| CueFit::Known {
        clip: narrated,
        shot_clip: placed[2],
        late_by: whole(late_by),
        unheard: whole(unheard),
    };
    assert_eq!(fit(film), known(0, 0));

    step("a picture moves with its sound, and the narration doesn't");
    film.in_one_step(Command::MoveClip {
        project,
        clip: placed[2],
        track: None,
        start: whole(6),
    });
    for clip in [placed[2], sounds[2]] {
        assert_eq!(clip_of(film, clip).1.start, whole(6));
    }
    assert_eq!(fit(film), known(-1, 0));

    step("a longer Take is selected: another fit, and nothing else moved");
    let timeline = film.snapshot().project.timeline;
    select(film, cue.into(), narration.longer);
    assert_eq!(fit(film), known(-1, 2));
    assert_eq!(film.snapshot().project.timeline, timeline);
}

fn exported(film: &mut Film<'_>, bundle: &Path, files: &Path) {
    step("an Export: its sound is what the mixer should give");
    let file = files.join("out.webm");
    export(film, &file, None);
    let Some(VideoSound::Heard(spec)) = sound_of(&file) else {
        panic!("it has sound");
    };
    assert_eq!((spec.codec.as_str(), spec.channels), ("opus", 2));
    assert_eq!(spec.duration, Rational::whole(7));

    let written = read(&file, SoundLayout::Stereo);
    let expected = mixed(&film.snapshot().project, bundle, 7);
    assert_eq!(written.len(), expected.len());
    let power = |samples: &mut dyn Iterator<Item = f32>| samples.map(|s| s * s).sum::<f32>();
    let noise = power(&mut written.iter().zip(&expected).map(|(a, b)| a - b));
    let signal = power(&mut expected.iter().copied());
    assert!(noise < signal / 1000.0, "{noise} of {signal}");
}

/// The first `seconds` of what the Timeline of `project` sounds like, on both
/// sides. Its Tracks are all as they were made.
fn mixed(project: &Project, bundle: &Path, seconds: usize) -> Vec<f32> {
    let mut master = vec![0.0; seconds * RATE as usize * 2];
    let index = |time: Rational| {
        let samples = time.num() * i64::from(RATE) / i64::from(time.den());
        usize::try_from(samples).unwrap()
    };
    let tracks = project.timeline.tracks.iter();
    let heard = tracks.filter(|track| track.kind.is_audio());
    for clip in heard.flat_map(|track| &track.clips) {
        let samples = read(&blob_of(project, bundle, &clip.source), SoundLayout::Stereo);
        let (from, start) = (index(clip.in_point), index(clip.start));
        let length = (index(clip.out_point) - from).min(samples.len() / 2 - from);
        let fades = [clip.sound.fade_in, clip.sound.fade_out].map(index);
        for at in 0..length {
            let risen = |past: usize, fade: usize| match fade {
                0 => 1.0,
                _ => (past as f32 / fade as f32).min(1.0),
            };
            let level =
                clip.sound.gain.factor() * risen(at, fades[0]) * risen(length - at, fades[1]);
            for side in 0..2 {
                master[2 * (start + at) + side] += level * samples[2 * (from + at) + side];
            }
        }
    }
    master
}

/// The file with what is heard of `source`: of a Take its first audio, or else
/// its video.
fn blob_of(project: &Project, bundle: &Path, source: &ClipSource) -> PathBuf {
    let asset = |id: AssetId| project.assets.iter().find(|asset| asset.id == id).unwrap();
    let of_take = |owner: Owner| {
        let owned = project.owned(owner).unwrap();
        let mut takes = owned.takes.iter();
        let take = takes.find(|take| Some(take.id) == owned.selected_take);
        let made = Vec::from_iter(
            take.unwrap()
                .outputs
                .iter()
                .map(|output| asset(output.asset)),
        );
        let audio = made.iter().find(|asset| asset.spec.size().is_none());
        *audio.unwrap_or(&made[0])
    };
    let asset = match source {
        ClipSource::Asset { asset: id } => asset(*id),
        ClipSource::Shot { shot, .. } => of_take((*shot).into()),
        ClipSource::Cue { cue, .. } => of_take((*cue).into()),
    };
    blob(bundle, &asset.blob.to_hex())
}

/// The Model on this machine speaks by the recording. Nothing here moves lips.
fn offline(film: &mut Film<'_>, server: &Loopback, dialogue: &Dialogue, narration: &Narration) {
    step("offline: speech compiles with the Model here, and the lips don't");
    film.turn_to(dialogue.shot);
    film.studio.watch_engine();
    download(film, &id(fixtures::SPEECH));
    let asked = server.requests().len();
    let reach = Reach::Offline;
    set_policy(film, RoutingPolicy { reach, ..economy() });
    for line in dialogue.lines {
        film.unpin(line);
    }

    let errors = compile(film).expect_err("no lips are moved here");

    let [CompileError::NoEligibleEndpoint { node, rejected, .. }] = &errors[..] else {
        panic!("expected one error, got {errors:?}");
    };
    assert_eq!(*node, dialogue.lips);
    let away = RejectionReason::OutOfReach { reach };
    assert!(
        !rejected.is_empty() && rejected.iter().all(|rejected| rejected.reason == away),
        "{rejected:?}"
    );
    film.owner = narration.cue.into();
    film.unpin(narration.speech);
    // No Model here tells them.
    film.set_param(narration.speech, WORDS_PARAM, None);
    let node = compiled(film, narration.speech);
    assert_eq!(endpoint_of(&node), fixtures::SPEECH);
    assert!(by_recording(&node), "{:?}", node.voice);
    assert_eq!(server.requests().len(), asked, "nobody was asked");

    // As it was.
    film.pin(narration.speech, SPEAKS);
    film.set_param(narration.speech, WORDS_PARAM, Some(ParamValue::Bool(true)));
    film.owner = dialogue.shot.into();
    for line in dialogue.lines {
        film.pin(line, SPEAKS);
    }
    set_policy(film, in_the_cloud());
}
