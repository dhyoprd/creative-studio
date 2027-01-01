//! Tickets #275 and #276: lines spoken on this machine, by Chatterbox Turbo and
//! Chatterbox Multilingual. The Models run on fixture weights: what one says is
//! a tone for each token, so it tells nothing but which text, recording and
//! chance it was made from.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::TestRoot;
use common::cloning::set_policy;
use common::edited::edited;
use common::film::Film;
use common::headless::Headless;
use common::jobs::{Workspace, failure, media, outputs, run};
use common::local::{Local, endpoint};
use common::sounds::{RATE as PROJECT_RATE, compiled, refusals, why_not, write};
use common::spoken::{cast, line, made, needs, refer, take};
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Event, NodeOutcome};
use studio_core::{
    CancelOutcome, CancelSignal, ComputeDevice, DeviceTier, FailureKind, JobRequest, JobState,
    JobStatus, LimitUnmet, MediaReader, MediaSpec, ModelId, NodeId, ParamValue, Provider,
    ProviderRegistry, Rational, Reach, RejectionReason, RoutingPreset, RunNeed, SoundFormat,
    SoundLayout, Usd, VoiceChoice, VoiceGap, VoiceId, VoiceSource, WeightManifest, WeightStore,
    WhyMissed,
};
use studio_media::{Decoding, Reader};
use studio_ml::TestProviderConfig;
use studio_ml::local::{CHATTERBOX_TURBO_FP16, CHATTERBOX_TURBO_Q4, Devices};
use studio_ml::loopback::Loopback;
use studio_ml::test_provider::{self, TestProvider, fail_marker, only_on};
use studio_ml::weights::catalog;
use studio_ml::weights::fixtures::{
    self, MULTILINGUAL, SPEECH, SPEECH_TOKENS, multilingual_manifest, speech_manifest,
};

/// The samples of a second of what it says, and those of a token.
const RATE: u32 = 24_000;
const TOKEN: usize = 960;
/// The tokens of silence that a piece ends with.
const SILENCES: usize = 3;

/// The fixture Model reads each of its letters as a token.
const LINE: &str = "Nobody went to the top of it.";
const ANSWER: &str = "Then did someone else go there?";

/// Somebody speaking for so long: a tone of this pitch.
fn recording(file: &Path, seconds: f64, pitch: f32) {
    let samples = (seconds * f64::from(PROJECT_RATE)) as usize;
    let turn = std::f32::consts::TAU * pitch / PROJECT_RATE as f32;
    let tone: Vec<f32> = (0..samples)
        .map(|at| (at as f32 * turn).sin() * 0.5)
        .collect();
    write(file, SoundLayout::Mono, &tone);
}

/// What a Job on this machine is asked to say, in the voice in `file`.
fn saying(text: &str, file: &Path, seed: u64) -> JobRequest {
    saying_in(Some("en"), text, file, seed)
}

fn saying_in(language: Option<&str>, text: &str, file: &Path, seed: u64) -> JobRequest {
    JobRequest::TextToSpeech {
        text: text.to_owned(),
        voice: VoiceSource::References(vec![media(file)]),
        language: language.map(str::to_owned),
        seed,
    }
}

/// The samples of `file`, which has to be a sound of one channel.
fn samples(file: &Path) -> Vec<f32> {
    let reader = Reader::new(Decoding::Software);
    let MediaSpec::Audio(spec) = reader.probe(file).unwrap() else {
        panic!("it is a sound");
    };
    assert_eq!((spec.sample_rate, spec.channels), (RATE, 1));
    let format = SoundFormat {
        sample_rate: RATE,
        layout: SoundLayout::Mono,
    };
    let mut stream = reader.open_sound(file, format).unwrap();
    let (mut all, mut block) = (Vec::new(), vec![0.0; 4096]);
    loop {
        match stream.read(&mut block).unwrap() {
            0 => return all,
            count => all.extend_from_slice(&block[..count]),
        }
    }
}

/// How long the fixture Model speaks for `text`, a single piece.
fn length(text: &str) -> usize {
    (text.len() * SPEECH_TOKENS + SILENCES) * TOKEN
}

/// A fixture Model with two recordings of somebody.
struct Booth {
    local: Local,
    build: &'static str,
    low: PathBuf,
    high: PathBuf,
}

impl Booth {
    fn new() -> Booth {
        Booth::with(SPEECH, &speech_manifest())
    }

    fn with(build: &'static str, manifest: &WeightManifest) -> Booth {
        let local = Local::with(manifest);
        let [low, high] = ["low.wav", "high.wav"].map(|name| local.dir.path().join(name));
        recording(&low, 6.0, 110.0);
        recording(&high, 6.0, 190.0);
        Booth {
            local,
            build,
            low,
            high,
        }
    }

    /// The sound of `text` in the voice in `file`.
    async fn hear(&self, text: &str, file: &Path, seed: u64) -> Vec<f32> {
        self.hear_in("en", text, file, seed).await
    }

    async fn hear_in(&self, language: &str, text: &str, file: &Path, seed: u64) -> Vec<f32> {
        let provider = self.local.provider();
        let workspace = Workspace::with_inputs(&[file]);
        let request = saying_in(Some(language), text, file, seed);
        let endpoint = endpoint(&*provider, self.build);
        let statuses = run(&*provider, &endpoint, &request, &workspace).await;
        let files = outputs(&statuses);
        assert_eq!(files.len(), 1);
        samples(&files[0])
    }

    /// Why it won't say `text` in the voice in `file`.
    async fn refuses(&self, text: &str, file: &Path) -> String {
        self.refuses_to(&saying(text, file, 7), file).await
    }

    async fn refuses_to(&self, request: &JobRequest, file: &Path) -> String {
        let provider = self.local.provider();
        let workspace = Workspace::with_inputs(&[file]);
        let endpoint = endpoint(&*provider, self.build);
        let failed = failure(&*provider, &endpoint, request, &workspace).await;
        assert_eq!(failed.kind, Some(FailureKind::InvalidRequest), "{failed}");
        assert!(workspace.is_empty());
        failed.reason
    }
}

#[tokio::test]
async fn a_text_is_said_by_the_recording_and_the_seed() {
    let booth = Booth::new();

    let said = booth.hear(LINE, &booth.low, 7).await;

    assert_eq!(said.len(), length(LINE));
    assert!(said.iter().any(|sample| sample.abs() > 0.1), "it is silent");
    assert_eq!(booth.hear(LINE, &booth.low, 7).await, said);
    assert_ne!(booth.hear(LINE, &booth.low, 8).await, said);
    assert_ne!(booth.hear(LINE, &booth.high, 7).await, said);
    assert_ne!(booth.hear(ANSWER, &booth.low, 7).await, said);
}

#[tokio::test]
async fn a_longer_text_is_said_sentence_by_sentence_and_joined_in_silence() {
    let booth = Booth::new();

    let both = booth
        .hear(&format!("{LINE}\n\n {ANSWER}"), &booth.low, 7)
        .await;

    let first = booth.hear(LINE, &booth.low, 7).await;
    assert_eq!(both.len(), length(LINE) + length(ANSWER));
    assert_eq!(both[..first.len()], first);
    assert_eq!(both[first.len() - 1], 0.0);
    // No sample is further from the next than within a tone.
    let jump = |samples: &[f32]| (samples[1] - samples[0]).abs();
    let within = first.windows(2).map(jump).fold(0.0, f32::max);
    assert!(jump(&both[first.len() - 1..]) <= within);
}

fn multilingual() -> Booth {
    Booth::with(MULTILINGUAL, &multilingual_manifest())
}

#[tokio::test]
async fn a_text_in_another_language_is_said_by_the_same_things() {
    let booth = multilingual();
    let (line, answer) = ("Personne n’y est monté.", "Quelqu’un est-il allé là-bas ?");

    let said = booth.hear_in("fr", line, &booth.low, 7).await;

    assert!(said.len() > line.len() * SPEECH_TOKENS * TOKEN);
    assert!(said.iter().any(|sample| sample.abs() > 0.1), "it is silent");
    assert_eq!(booth.hear_in("fr-CA", line, &booth.low, 7).await, said);
    assert_ne!(booth.hear_in("fr", line, &booth.low, 8).await, said);
    assert_ne!(booth.hear_in("fr", line, &booth.high, 7).await, said);
    assert_ne!(booth.hear_in("en", line, &booth.low, 7).await, said);

    // Sentence by sentence, as Turbo does.
    let both = booth
        .hear_in("fr", &format!("{line} {answer}"), &booth.low, 7)
        .await;
    let second = booth.hear_in("fr", answer, &booth.low, 7).await;
    assert_eq!(both.len(), said.len() + second.len());
    assert_eq!(both[..said.len()], said);
}

#[tokio::test]
async fn it_has_to_be_told_a_language_that_it_speaks() {
    let booth = multilingual();
    for (language, why) in [
        (None, "told the language"),
        (Some("tlh"), "doesn't speak tlh"),
    ] {
        let request = saying_in(language, LINE, &booth.low, 7);
        let reason = booth.refuses_to(&request, &booth.low).await;
        assert!(reason.contains(why), "{reason}");
    }
}

/// It hears no more of a voice than the publisher's code.
#[tokio::test]
async fn it_goes_by_the_first_ten_seconds_of_a_recording() {
    let booth = Booth::new();
    let [long, longer] = ["long.wav", "longer.wav"].map(|name| booth.local.dir.path().join(name));
    recording(&long, 10.0, 110.0);
    recording(&longer, 14.0, 110.0);

    let heard = booth.hear(LINE, &long, 7).await;
    let more = booth.hear(LINE, &longer, 7).await;

    // All of it counts for how loud it is, which is nearly the same here.
    let apart = |(a, b): (&f32, &f32)| (a - b).abs();
    let most = heard.iter().zip(&more).map(apart).fold(0.0, f32::max);
    assert!(most < 0.01, "{most}");
}

/// The Model stops after forty seconds, whether it has said everything or not.
#[tokio::test]
async fn what_takes_too_long_to_say_in_one_go_is_said_in_two() {
    let booth = Booth::new();
    // The fixture Model says each of these letters with six tokens.
    let sentence = format!("{}.", ["één"; 62].join(" "));
    assert!(sentence.len() * SPEECH_TOKENS > 1000);

    let said = booth.hear(&sentence, &booth.low, 7).await;

    // There is a full stop more, and a space less.
    let tokens = sentence.len() * SPEECH_TOKENS + 2 * SILENCES;
    assert_eq!(said.len(), tokens * TOKEN);
}

#[tokio::test]
async fn what_it_cannot_say_is_refused() {
    let booth = Booth::new();
    let short = booth.local.dir.path().join("short.wav");
    recording(&short, 4.9, 110.0);

    let reason = booth.refuses(LINE, &short).await;
    assert!(reason.contains("longer than 5 s"), "{reason}");
    for nothing in [" \n ", "…"] {
        let reason = booth.refuses(nothing, &booth.low).await;
        assert!(reason.contains("nothing to say"), "{reason}");
    }
}

#[tokio::test]
async fn it_says_how_far_it_is_and_stops_within_a_sentence() {
    let booth = Booth::new();
    let provider = booth.local.provider();
    let workspace = Workspace::with_inputs(&[&booth.low]);
    let sentence = format!("Nobody went to the top{} of it.", " and back".repeat(28));
    let text = [&*sentence; 12].join(" ");
    let endpoint = endpoint(&*provider, SPEECH);
    let request = saying(&text, &booth.low, 7);
    let submitted = provider.submit(&endpoint, &request, &workspace.workspace);
    let job = submitted.await.unwrap();

    let began = Instant::now();
    let mut before = 0.0;
    // Each sentence is a twelfth of it, so it is in the midst of the first.
    while before <= 0.06 {
        match provider.poll(&job, &workspace.workspace).await.unwrap() {
            JobStatus::Running { progress } => {
                assert!(progress >= before, "{before}, then {progress}");
                before = progress;
            }
            other => panic!("expected progress, got {other:?}"),
        }
        assert!(began.elapsed() < Duration::from_secs(60), "never so far");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert!(before < 0.13, "too late to tell: {before}");
    let cancelled = provider.cancel(&job).await;

    assert_eq!(cancelled, Ok(CancelOutcome::Honoured));
}

/// The bytes of the networks that speak, which are loaded at once.
fn speaking() -> u64 {
    let parts = ["embed_tokens", "language_model", "conditional_decoder"];
    let files = speech_manifest().files.into_iter();
    let files = files.filter(|file| parts.iter().any(|part| file.name.starts_with(part)));
    files.map(|file| file.size).sum()
}

#[tokio::test]
async fn it_speaks_within_the_memory_that_a_device_has() {
    let booth = Booth::new();
    for (room, fits) in [(speaking(), true), (speaking() - 1, false)] {
        let provider = booth.local.provider_on(Devices::cpu_with_room(room));
        let workspace = Workspace::with_inputs(&[&booth.low]);
        let endpoint = endpoint(&*provider, SPEECH);
        let request = saying(LINE, &booth.low, 7);
        let mut statuses = run(&*provider, &endpoint, &request, &workspace).await;
        match statuses.pop() {
            Some(JobStatus::Succeeded { .. }) if fits => {}
            Some(JobStatus::Failed(failed)) if !fits => {
                assert_eq!(failed.kind, Some(FailureKind::OutOfMemory), "{failed}");
                assert!(workspace.is_empty());
            }
            other => panic!("with {room} bytes: {other:?}"),
        }
    }
}

/// An engine with the Model's fixture weights and the same Model in the cloud.
/// The CPU has `room` bytes for the Model.
fn engine(local: &Local, room: u64) -> TestRoot {
    let devices = Devices::cpu_with_room(room);
    TestRoot::with_services(|services| {
        services.machine = devices.machine();
        services.weights = local.weights.clone();
        let providers: Vec<Arc<dyn Provider>> = vec![local.provider_on(devices), in_the_cloud()];
        services.providers = Arc::new(ProviderRegistry::new(providers));
    })
}

const CLOUD: &str = test_provider::SPEECH_ENDPOINT;

/// An Endpoint of the same Model that isn't on this machine, and is better.
fn in_the_cloud() -> Arc<dyn Provider> {
    let provider = TestProvider::new(TestProviderConfig {
        cloud: true,
        sounds: true,
        ..TestProviderConfig::default()
    });
    edited(Arc::new(provider), |endpoints| {
        endpoints.retain(|endpoint| endpoint.id.0 == CLOUD);
        endpoints[0].model = speech_manifest().model;
        endpoints[0].quality = 0.9;
    })
}

/// A Character whose Voice goes by a recording of six seconds.
fn somebody(film: &mut Film<'_>, bundles: &Path) -> (VoiceChoice, VoiceId) {
    let file = bundles.join("mara.wav");
    recording(&file, 6.0, 110.0);
    let asset = film.import(&file);
    let (choice, voice) = cast(film, "Mara");
    refer(film, voice, asset, None);
    (choice, voice)
}

fn stays_here(film: &mut Film<'_>, reach: Reach) {
    set_policy(film, |policy| policy.reach = reach);
}

#[test]
fn a_project_that_stays_on_this_machine_speaks_for_free() {
    let local = Local::with(&speech_manifest());
    let root = engine(&local, u64::MAX);
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (128, 96));
    let (mara, _) = somebody(film, root.bundles());
    for (reach, text) in [(Reach::LocalOnly, LINE), (Reach::Offline, ANSWER)] {
        stays_here(film, reach);
        let (_, speech) = line(film, mara, text);
        keep_to_the_model(film, speech);

        let node = compiled(film, speech);
        assert_eq!(node.endpoint.unwrap().id.0, SPEECH);
        assert_eq!(node.cost.unwrap().usd, Usd::ZERO);

        // Nobody is asked for anything: neither the recording nor a cent
        // leaves.
        let outputs = take(film, Vec::new());
        let (spec, _) = made(film, &outputs, speech);
        let MediaSpec::Audio(spec) = spec else {
            panic!("expected a sound, got {spec:?}");
        };
        let tokens = (length(text) / TOKEN) as i64;
        let duration = spec.duration;
        assert_eq!(duration, Rational::new(tokens, 25).unwrap(), "{text}");
    }
    let jobs = film.jobs();
    assert!(jobs.iter().all(|job| job.ran_on.0 == SPEECH));
}

#[test]
fn a_line_it_cannot_say_says_why() {
    let local = Local::with(&speech_manifest());
    let root = engine(&local, u64::MAX);
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (128, 96));
    let (mara, _) = somebody(film, root.bundles());
    let (bo, voice) = cast(film, "Bo");
    film.bind(voice, "bo-1");
    stays_here(film, Reach::Offline);

    line(film, bo, LINE);
    let only_bound = LimitUnmet::Voice {
        voice,
        name: "Bo".to_owned(),
        why: VoiceGap::NoReferences,
    };
    let unmet = |unmet| RejectionReason::LimitUnmet { unmet };
    assert_eq!(why_not(film, SPEECH), unmet(only_bound));

    let (_, speech) = line(film, mara, LINE);
    let french = ParamValue::Text("fr".to_owned());
    film.set_param(speech, "language", Some(french));
    let language = LimitUnmet::Language {
        asked: "fr".to_owned(),
        offered: vec!["en".to_owned()],
    };
    assert_eq!(why_not(film, SPEECH), unmet(language));
    film.set_param(speech, "language", None);
    assert_eq!(compiled(film, speech).endpoint.unwrap().id.0, SPEECH);
}

#[test]
fn the_language_of_a_line_says_which_model_speaks_it() {
    let host = Loopback::replay([fixtures::host()]);
    let both = [speech_manifest(), multilingual_manifest()];
    let local = Local::served(&host, &both);
    let root = engine(&local, u64::MAX);
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (128, 96));
    let (mara, _) = somebody(film, root.bundles());
    stays_here(film, Reach::Offline);
    let (_, speech) = line(film, mara, LINE);
    let speaks = |film: &mut Film<'_>, language: &str| {
        let language = ParamValue::Text(language.to_owned());
        film.set_param(speech, "language", Some(language));
        compiled(film, speech)
            .endpoint
            .map(|endpoint| endpoint.id.0)
    };

    for preset in [
        RoutingPreset::Balanced,
        RoutingPreset::Quality,
        RoutingPreset::Economy,
        RoutingPreset::Local,
    ] {
        set_policy(film, |policy| policy.preset = preset);
        assert_eq!(speaks(film, "fr").unwrap(), MULTILINGUAL, "{preset:?}");
        for english in ["en", "en-GB"] {
            assert_eq!(speaks(film, english).unwrap(), SPEECH, "{preset:?}");
        }
    }
    take(film, Vec::new());

    // Turbo reads whatever it is given as English. The other has to be told.
    assert_eq!(speaks(film, "").unwrap(), SPEECH);
    let unmet = |unmet| RejectionReason::LimitUnmet { unmet };
    let rejected = compiled(film, speech).rejected;
    let other = rejected.iter().find(|why| why.endpoint.0 == MULTILINGUAL);
    assert_eq!(other.unwrap().reason, unmet(LimitUnmet::LanguageNeeded));

    let klingon = ParamValue::Text("tlh".to_owned());
    film.set_param(speech, "language", Some(klingon));
    for build in [SPEECH, MULTILINGUAL] {
        let why = why_not(film, build).to_string();
        assert!(why.contains("doesn't speak tlh"), "{why}");
    }
}

fn download(manifest: WeightManifest) -> RunNeed {
    let size = manifest.size();
    RunNeed::Download { manifest, size }
}

#[test]
fn the_model_is_downloaded_once_somebody_agrees() {
    let host = Loopback::replay([fixtures::host()]);
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(host.port()));
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (128, 96));
    let (mara, _) = somebody(film, root.bundles());
    let (_, speech) = line(film, mara, LINE);
    film.pin(speech, SPEECH);

    let asked = needs(film);
    assert_eq!(asked, [download(speech_manifest())]);
    take(film, asked);

    // The Run above got it, so an offline project can have the next one.
    stays_here(film, Reach::Offline);
    let (_, speech) = line(film, mara, ANSWER);
    film.pin(speech, SPEECH);
    take(film, Vec::new());
}

#[test]
fn a_headless_engine_downloads_it_only_if_it_may() {
    let host = Loopback::replay([fixtures::host()]);
    let port = host.port().to_string();
    for may in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut args = vec!["--test-loopback-port", &port];
        args.extend(may.then_some("--allow-model-downloads"));
        let engine = Headless::start_with(dir, &args);
        let mut client = engine.client();
        let studio: &mut dyn Studio = &mut client;
        let film = &mut Film::new(studio, &engine.bundles(), 24, (128, 96));
        let (mara, _) = somebody(film, &engine.bundles());
        let (_, speech) = line(film, mara, LINE);
        film.pin(speech, SPEECH);
        if may {
            take(film, vec![download(speech_manifest())]);
            continue;
        }
        let refused = refusals(film).remove(0).to_string();
        assert!(refused.contains("--allow-model-downloads"), "{refused}");
        assert!(host.requests().is_empty());
    }
}

/// Starts the owner's Run without agreeing to more than `items`, and returns
/// what became of the line.
fn spoken(film: &mut Film<'_>, items: Vec<RunNeed>) -> NodeOutcome {
    film.start(common::spoken::agreeing_to(items)).unwrap();
    let mut spoken = None;
    loop {
        match film.studio.next_event() {
            Event::NodeFinished { outcome, .. } => spoken = Some(outcome),
            Event::RunFinished { .. } => return spoken.expect("the Node finished"),
            _ => {}
        }
    }
}

/// Keeps to the Model, which the two Endpoints share.
fn keep_to_the_model(film: &mut Film<'_>, node: NodeId) {
    film.send(Command::SetNodeRouting {
        project: film.project,
        owner: film.owner,
        node,
        model: Some(speech_manifest().model),
        allow_other_models: false,
    });
}

/// Where each Job went, and how it ended.
fn went(film: &mut Film<'_>) -> Vec<(String, JobState)> {
    let jobs = film.jobs().into_iter();
    jobs.map(|job| (job.ran_on.0, job.state)).collect()
}

#[test]
fn either_speaks_for_the_other_as_the_policy_lets_it() {
    let local = Local::with(&speech_manifest());
    for (room, first, then) in [(u64::MAX, CLOUD, SPEECH), (1, SPEECH, CLOUD)] {
        let root = engine(&local, room);
        let mut studio = InProcess::new(&root.engine);
        let film = &mut Film::new(&mut studio, root.bundles(), 24, (128, 96));
        let (mara, _) = somebody(film, root.bundles());
        let here_first = first == SPEECH;
        set_policy(film, |policy| {
            policy.preset = match here_first {
                true => RoutingPreset::Local,
                false => RoutingPreset::Quality,
            }
        });
        let down = only_on(CLOUD, &fail_marker(FailureKind::Unavailable));
        let text = match here_first {
            true => LINE.to_owned(),
            false => format!("{LINE} {down}"),
        };
        let (_, speech) = line(film, mara, &text);
        keep_to_the_model(film, speech);
        assert_eq!(compiled(film, speech).endpoint.unwrap().id.0, first);

        let mut agreed = match here_first {
            true => Vec::new(),
            false => needs(film),
        };
        if here_first {
            // The recording isn't sent to the cloud before somebody agrees.
            let NodeOutcome::Failed { missed, .. } = spoken(film, Vec::new()) else {
                panic!("it has nowhere to go");
            };
            let cloud = missed.iter().find(|missed| missed.endpoint.0 == CLOUD);
            let Some(WhyMissed::NeedsAcceptance { needs, .. }) = cloud.map(|cloud| &cloud.why)
            else {
                panic!("expected an agreement to be missing, got {missed:?}");
            };
            agreed = needs.clone();
        }
        assert!(
            agreed
                .iter()
                .any(|need| matches!(need, RunNeed::VoiceConsent { .. })),
            "{agreed:?}"
        );
        let before = film.jobs().len();

        assert_eq!(spoken(film, agreed), NodeOutcome::Executed);

        let ended = [(first, JobState::Failed), (then, JobState::Succeeded)];
        let ended = ended.map(|(endpoint, state)| (endpoint.to_owned(), state));
        assert_eq!(went(film)[before..], ended);
    }
}

/// The real builds, in an engine that downloads nothing by itself.
#[test]
fn an_nvidia_gpu_with_enough_memory_gets_the_larger_build() {
    for (memory, build) in [
        (None, CHATTERBOX_TURBO_Q4),
        (Some(8 << 30), CHATTERBOX_TURBO_FP16),
        (Some(4 << 30), CHATTERBOX_TURBO_Q4),
    ] {
        let root = TestRoot::with_services(|services| {
            services.machine.devices = vec![ComputeDevice {
                tier: DeviceTier::Cpu,
                vram_bytes: None,
            }];
            let gpu = memory.map(|memory| ComputeDevice {
                tier: DeviceTier::Cuda,
                vram_bytes: Some(memory),
            });
            services.machine.devices.extend(gpu);
        });
        let mut studio = InProcess::new(&root.engine);
        let film = &mut Film::new(&mut studio, root.bundles(), 24, (128, 96));
        let (mara, _) = somebody(film, root.bundles());
        stays_here(film, Reach::LocalOnly);
        let (_, speech) = line(film, mara, LINE);
        film.send(Command::SetNodeRouting {
            project: film.project,
            owner: film.owner,
            node: speech,
            model: Some(ModelId("chatterbox-turbo".to_owned())),
            allow_other_models: false,
        });
        for preset in [
            RoutingPreset::Balanced,
            RoutingPreset::Quality,
            RoutingPreset::Economy,
            RoutingPreset::Local,
        ] {
            set_policy(film, |policy| policy.preset = preset);
            let chosen = compiled(film, speech).endpoint.unwrap().id.0;
            assert_eq!(chosen, build, "{preset:?} with {memory:?} bytes");
        }
    }
}

/// `studio-ml/reference/README.md` says how to run it.
#[tokio::test]
#[ignore = "needs the real weights of a Chatterbox Model, which are too large for CI"]
async fn with_its_real_weights_it_speaks() {
    let path = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
    let text = |name: &str| std::env::var(name).expect(name);
    let (folder, voice) = (path("CHATTERBOX_WEIGHTS"), path("CHATTERBOX_VOICE"));
    let build = text("CHATTERBOX_BUILD");
    let mut manifests = catalog().into_iter();
    let manifest = manifests.find(|manifest| manifest.endpoint.0 == build);
    let manifest = manifest.expect("a build users get");
    let files = manifest.files.iter();
    let files = Vec::from_iter(files.map(|file| folder.join(&file.name)));
    let files = Vec::from_iter(files.iter().map(PathBuf::as_path));
    let local = Local::with_files(&build, &files);
    let provider = local.provider_on(Devices::detect());
    let mut workspace = Workspace::with_inputs(&[&voice]);
    let (language, text) = (text("CHATTERBOX_LANGUAGE"), text("CHATTERBOX_TEXT"));

    let endpoint = endpoint(&*provider, &build);
    let request = saying_in(Some(&language), &text, &voice, 7);
    let (mut made, mut took) = (Vec::new(), Duration::ZERO);
    for go in ["first", "second"] {
        let began = Instant::now();
        let statuses = run(&*provider, &endpoint, &request, &workspace).await;
        let file = outputs(&statuses).remove(0);
        let sound = samples(&file);
        let seconds = sound.len() as f32 / RATE as f32;
        took = began.elapsed();
        println!("{seconds:.1} s in {took:?} the {go} time");
        std::fs::copy(&file, path("CHATTERBOX_MADE")).unwrap();
        made.push(sound);
    }

    // People say some fifteen characters a second, or five in Korean.
    let each = text.chars().count() as f32 / (made[0].len() as f32 / RATE as f32);
    assert!((3.0..25.0).contains(&each), "{each} characters a second");
    assert!(made[0].iter().any(|sample| sample.abs() > 0.1));
    assert!(made[0].iter().all(|sample| sample.abs() <= 1.0));
    assert!(
        made[0] == made[1],
        "the same seed says it the same way again"
    );

    // While it hears, while it speaks, and while it makes sound of that.
    for share in [0.3, 0.5, 0.7, 0.9] {
        let submitted = provider.submit(&endpoint, &request, &workspace.workspace);
        let job = submitted.await.unwrap();
        tokio::time::sleep(took.mul_f32(share)).await;
        let began = Instant::now();
        assert_eq!(provider.cancel(&job).await, Ok(CancelOutcome::Honoured));
        println!("stopped in {:?}", began.elapsed());
        workspace.workspace.cancel = CancelSignal::default();
    }

    // What is still loaded doesn't keep the files.
    let weights = local.weights.clone();
    let deleted = std::thread::spawn(move || weights.delete(&manifest).map_err(|e| e.to_string()));
    assert_eq!(deleted.join().unwrap(), Ok(()));
}
