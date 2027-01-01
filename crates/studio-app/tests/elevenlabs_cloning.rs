//! Ticket #270: Voices cloned on ElevenLabs, and words found in a sound there,
//! in process and over JSON-RPC against `studio-app --headless`. The answers are
//! written from ElevenLabs' documentation.

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use common::cloning::{
    Overhearing, bindings, cannot_clone, cloned, clones, gaps, gaps_but, needs_to_clone, remove,
    removing, start_cloning,
};
use common::film::Film;
use common::headless::Headless;
use common::secrecy::{KEY, assert_no_file_leaks, leaks, set, with_account};
use common::sounds::{RATE, compiled, fed, refusals, write};
use common::spoken::{line, needs, take};
use common::studio::{InProcess, Studio};
use common::{TestRoot, files_under};
use serde_json::json;
use studio_core::api::{Command, Mutation, Reply, Request};
use studio_core::{
    AssetId, CloneGap, CloneRefusal, CloningOutcome, CompileError, FailureKind, JobState, NodeId,
    ParamValue, Rational, RunNeed, SoundLayout, TimeRange, ToldVoice, VoiceChoice, VoiceId,
    VoiceReference, Word,
};
use studio_ml::ELEVENLABS;
use studio_ml::loopback::{Body, Fault, Loopback, Recording, Reply as Answer, Sent};

const CLONES: &str = "elevenlabs/instant-voice-clone";
const ALIGNS: &str = "elevenlabs/forced-alignment";
const LINE: &str = "Nobody has lit the lamp for years.";

/// Stands in for ElevenLabs by these recordings of it, where the key is for an
/// account whose id nobody may hear.
fn server<const N: usize>(names: [&str; N]) -> Loopback {
    let load = |name| with_account(Recording::load(&format!("elevenlabs/{name}")));
    Loopback::replay(names.map(load))
}

fn root(server: &Loopback) -> TestRoot {
    TestRoot::with_config(|config| config.providers.loopback_port = Some(server.port()))
}

/// Checks a film, for which ElevenLabs' key is set, against `server`.
fn film(server: &Loopback, check: impl FnOnce(&mut Film<'_>, &Path)) {
    let root = root(server);
    let mut studio = InProcess::new(&root.engine);
    check(&mut with_a_key(&mut studio, root.bundles()), root.bundles());
}

fn with_a_key<'a>(studio: &'a mut dyn Studio, bundles: &Path) -> Film<'a> {
    studio.request(Request::new(set(ELEVENLABS, KEY))).unwrap();
    Film::new(studio, bundles, 24, (640, 360))
}

/// A recording of as many `seconds`, all of them alike.
fn recorded(film: &mut Film<'_>, bundles: &Path, seconds: usize) -> AssetId {
    let file = bundles.join(format!("{seconds}.wav"));
    write(
        &file,
        SoundLayout::Mono,
        &vec![0.25; RATE as usize * seconds],
    );
    film.import(&file)
}

/// Has a new Voice called Ada go by recordings that are as long as said.
fn ada(film: &mut Film<'_>, bundles: &Path, seconds: &[usize]) -> VoiceId {
    let voice = film.create_voice("Ada");
    let recordings = seconds.iter().map(|&seconds| VoiceReference {
        asset: recorded(film, bundles, seconds),
        range: None,
    });
    let references = recordings.collect();
    film.send(Command::SetVoiceReferences {
        project: film.project,
        voice,
        references,
    });
    voice
}

/// Waits until what goes on by itself has come so far that it `is_done`.
fn until(mut is_done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !is_done() {
        assert!(Instant::now() < deadline, "it never came so far");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The fields of each form that `server` was sent at `path`.
fn forms(server: &Loopback, path: &str) -> Vec<Vec<Sent>> {
    let requests = server.requests().into_iter();
    let there = requests.filter(|request| request.url.path() == path);
    there
        .map(|request| request.form().expect("a form"))
        .collect()
}

/// Ada is cloned, speaks by her clone, and is taken out of the account again.
fn ada_comes_and_goes(studio: &mut dyn Studio, bundles: &Path, server: &Loopback) {
    let film = &mut with_a_key(studio, bundles);
    let voice = film.create_voice("Ada");
    let asset = recorded(film, bundles, 20);
    let range = TimeRange {
        start: Rational::whole(4),
        end: Rational::whole(16),
    };
    film.send(Command::SetVoiceReferences {
        project: film.project,
        voice,
        references: vec![VoiceReference {
            asset,
            range: Some(range),
        }],
    });

    assert_eq!(start_cloning(film, voice).0, CLONES);
    assert_eq!(cloned(film), CloningOutcome::Succeeded);

    let [form] = &forms(server, "/v1/voices/add")[..] else {
        panic!("one form was sent");
    };
    let [name, file] = &form[..] else {
        panic!("a name and a file, not {} fields", form.len());
    };
    assert_eq!((&*name.name, &*name.bytes), ("name", &b"Ada"[..]));
    assert_eq!(file.file_name.as_deref(), Some("recording-1.wav"));
    // Twelve seconds of 16-bit samples, and what goes before them.
    let samples = 12 * RATE as usize * 2;
    assert!((samples..samples + 200).contains(&file.bytes.len()));

    assert_eq!(gaps(film), [None]);
    let clone = clones(film).pop().unwrap().clone;
    assert_eq!(clone.voice.voice_id, "voice_clone_1");
    let (_, speech) = line(film, VoiceChoice::Voice(voice), LINE);
    let told = compiled(film, speech).voice.expect("a Voice").told;
    let bound_to = clone.voice.clone();
    assert_eq!(told, ToldVoice::Bound { bound_to });

    film.send(remove(film, &clone, true));
    assert_eq!(clones(film), []);
    let requests = server.requests();
    let last = requests.last().unwrap();
    assert_eq!(
        (&*last.method, last.url.path()),
        ("DELETE", "/v1/voices/voice_clone_1")
    );
}

/// [`ada_comes_and_goes`], with neither the key nor the account's own id in
/// what a client is told.
fn overheard(studio: &mut dyn Studio, bundles: &Path, server: &Loopback) {
    let mut studio = Overhearing {
        client: studio,
        heard: String::new(),
    };
    ada_comes_and_goes(&mut studio, bundles, server);
    assert!(studio.heard.contains("account"));
    assert_eq!(leaks(studio.heard.as_bytes()), None);
}

#[test]
fn a_voice_is_cloned_and_its_clone_removed_in_process() {
    let server = server(["voice_cloned"]);
    let root = root(&server);
    overheard(&mut InProcess::new(&root.engine), root.bundles(), &server);
    assert_no_file_leaks(root.bundles(), None);
}

#[test]
fn a_voice_is_cloned_and_its_clone_removed_over_json_rpc() {
    let server = server(["voice_cloned"]);
    let port = server.port().to_string();
    let flags = ["--test-loopback-port", &port];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    overheard(&mut engine.client(), &engine.bundles(), &server);
    let mut files = files_under(engine.dir()).into_iter();
    let keys = files.find(|file| file.ends_with("provider-keys.json"));
    assert_no_file_leaks(engine.dir(), keys.as_deref());
}

#[test]
fn recordings_that_are_too_short_are_refused_before_anything_is_sent() {
    let server = server([]);
    film(&server, |film, bundles| {
        for (seconds, why) in [
            (
                &[20, 4][..],
                "one of the Voice's recordings lasts 4 s, and each has to last at least 5 s",
            ),
            (
                &[6],
                "the Voice's recordings last 6 s together, and it needs at least 10 s",
            ),
        ] {
            let voice = ada(film, bundles, seconds);
            let refused = cannot_clone(film, voice);
            assert!(
                matches!(&refused, CloneRefusal::NoEndpoint { rejected }
                    if rejected.iter().any(|one| one.endpoint.0 == CLONES)),
                "{refused:?}"
            );
            assert!(refused.to_string().contains(why), "{refused}");
            film.send(Command::DeleteVoice {
                project: film.project,
                voice,
            });
        }
    });
    assert!(server.requests().is_empty());
}

#[test]
fn a_key_that_may_not_read_its_account_is_told_which_permission_it_needs() {
    let server = server(["key_restricted"]);
    film(&server, |film, bundles| {
        let voice = ada(film, bundles, &[12]);
        let refused = cannot_clone(film, voice);
        let CloneRefusal::AccountNotAllowed {
            provider,
            permission,
        } = refused
        else {
            panic!("expected AccountNotAllowed, got {refused:?}");
        };
        assert_eq!(provider.0, ELEVENLABS);
        assert_eq!(permission, "user_read");
    });
    let asked = |request: &studio_ml::loopback::Received| request.url.path() == "/v1/user";
    assert!(server.requests().iter().all(asked), "nothing was sent");
}

#[test]
fn a_clone_that_has_to_be_verified_speaks_once_it_is() {
    let server = server(["voice_unverified"]);
    film(&server, |film, bundles| {
        let voice = ada(film, bundles, &[12]);
        start_cloning(film, voice);
        assert_eq!(cloned(film), CloningOutcome::Succeeded);
        assert_eq!(gaps(film), [Some(CloneGap::Unverified)]);
        film.await_change(Mutation::VerifyClone);
        assert_eq!(gaps_but(film, &CloneGap::Unverified), [None]);
    });
}

/// The answer to who may not read voices.
fn without_permission(name: &str) -> Fault {
    let message =
        format!("The API key you used is missing the permission {name} to execute this operation.");
    let detail = json!({
        "type": "authentication_error",
        "code": "unauthorized",
        "message": message,
        "status": "missing_permissions",
    });
    Fault::Answer(Answer {
        status: 401,
        headers: BTreeMap::new(),
        body: Some(Body::Json(json!({ "detail": detail }))),
    })
}

#[test]
fn a_key_that_may_not_read_voices_is_told_so_while_a_clone_has_to_be_verified() {
    let server = server(["voice_unverified"]);
    server.script(
        "/v1/voices/voice_clone_1",
        [without_permission("voices_read")],
    );
    film(&server, |film, bundles| {
        let voice = ada(film, bundles, &[12]);
        start_cloning(film, voice);
        assert_eq!(cloned(film), CloningOutcome::Succeeded);
        let not_allowed = CloneGap::VerificationNotAllowed {
            permission: "voices_read".to_owned(),
        };
        until(|| gaps(film) == [Some(not_allowed.clone())]);
        // The user allowed it at ElevenLabs.
        until(|| gaps(film) == [Some(CloneGap::Unverified)]);
        until(|| gaps(film) == [None]);
    });
}

/// It was there when the studio was closed.
#[test]
fn a_clone_that_was_deleted_at_elevenlabs_has_to_be_made_again() {
    let server = server(["voice_cloned"]);
    let root = root(&server);
    let mut studio = InProcess::new(&root.engine);
    let film = &mut with_a_key(&mut studio, root.bundles());
    let voice = ada(film, root.bundles(), &[12]);
    start_cloning(film, voice);
    assert_eq!(cloned(film), CloningOutcome::Succeeded);
    assert_eq!(gaps(film), [None]);
    // Until ElevenLabs has said so.
    let asks = |server: &Loopback| {
        let requests = server.requests().into_iter();
        let about = requests.filter(|request| request.url.path().ends_with("/voice_clone_1"));
        about.count()
    };
    until(|| asks(&server) > 0);
    let shot = film.shot;

    let port = server.port();
    let root = root.restart_with(|config| {
        config.providers.loopback_port = Some(port);
        // The Model on this machine would do without the clone.
        config.models.jobs_download = false;
    });
    let mut studio = InProcess::new(&root.engine);
    studio.request(Request::new(set(ELEVENLABS, KEY))).unwrap();
    let path = root.bundles().join("Lighthouse.studio");
    let film = &mut Film::reopened(&mut studio, &path, shot);
    let clone = clones(film).pop().unwrap().clone;
    until(|| clones(film).is_empty());
    let (_, speech) = line(film, VoiceChoice::Voice(voice), LINE);

    let refused = refusals(film);
    let why = refused.iter().map(CompileError::to_string).next().unwrap();
    assert!(
        why.contains("it was removed from the account. Clone the Voice again"),
        "{why}"
    );
    // Whoever had it on their screen still can have it removed.
    let removed = film.send(remove(film, &clone, false));
    assert!(matches!(removed, Reply::CloneRemoved { .. }), "{removed:?}");
    assert_eq!(bindings(film, voice), []);
    // There is a recording, so it can be.
    start_cloning(film, voice);
    assert_eq!(cloned(film), CloningOutcome::Succeeded);
    let told = compiled(film, speech).voice.expect("a Voice").told;
    assert!(
        matches!(&told, ToldVoice::Bound { bound_to } if bound_to.voice_id == "voice_clone_2"),
        "{told:?}"
    );
}

#[test]
fn a_cloning_that_was_cut_off_asks_before_it_is_sent_again() {
    let server = server(["voice_cloned"]);
    server.script("/v1/voices/add", [Fault::Drop]);
    film(&server, |film, bundles| {
        let voice = ada(film, bundles, &[12]);
        start_cloning(film, voice);
        let outcome = cloned(film);
        assert!(
            matches!(outcome, CloningOutcome::Failed { .. }),
            "{outcome:?}"
        );
        let job = film.jobs().pop().unwrap();
        assert_eq!(job.state, JobState::Unknown);
        let needs = needs_to_clone(film, voice);
        let repeat = RunNeed::RepeatUnknownJob {
            node: NodeId::NONE,
            job: job.id,
        };
        assert!(needs.contains(&repeat), "{needs:?}");
    });
    assert_eq!(forms(&server, "/v1/voices/add").len(), 1);
}

#[test]
fn a_clone_that_elevenlabs_no_longer_has_counts_as_removed() {
    let server = server(["voice_cloned"]);
    film(&server, |film, bundles| {
        let voice = ada(film, bundles, &[12]);
        start_cloning(film, voice);
        assert_eq!(cloned(film), CloningOutcome::Succeeded);
        let clone = clones(film).pop().unwrap().clone;
        let command = remove(film, &clone, false);
        assert!(matches!(
            film.refusal(command),
            studio_core::Error::AcceptanceRequired { needs, .. } if needs == [removing(&clone)]
        ));
        // Somebody else was quicker.
        let recording = Recording::load("elevenlabs/voice_cloned");
        let last = recording.exchanges.last().unwrap();
        assert_eq!(last.request.method, "DELETE");
        server.script(
            "/v1/voices/voice_clone_1",
            [Fault::Answer(last.response.clone())],
        );
        let removed = film.send(remove(film, &clone, true));
        assert!(matches!(removed, Reply::CloneRemoved { .. }), "{removed:?}");
    });
}

#[test]
fn a_plan_without_cloning_says_so() {
    let server = server(["voice_cloned", "voices_cloned_more"]);
    film(&server, |film, bundles| {
        let voice = ada(film, bundles, &[12]);
        film.send(Command::RenameVoice {
            project: film.project,
            voice,
            name: "Ada without a plan".to_owned(),
        });
        start_cloning(film, voice);
        let CloningOutcome::Failed { reason, failure } = cloned(film) else {
            panic!("there is no plan for it");
        };
        assert_eq!(failure, Some(FailureKind::NoCredit));
        assert!(reason.contains("plan doesn't include this"), "{reason}");
    });
}

#[test]
fn words_are_found_in_a_sound_that_has_none() {
    let server = server(["sound_aligned"]);
    film(&server, |film, bundles| {
        let asset = recorded(film, bundles, 2);
        film.owner = film.create_cue("Line", None).into();
        let sound = film.add("asset_source", [("asset", ParamValue::Asset(asset))]);
        let text = ParamValue::Text("[whispers] A lighthouse at dusk".to_owned());
        let text = film.add("prompt", [("text", text)]);
        let aligned = fed(film, "alignment", (sound, "media"), []);
        film.connect((text, "text"), (aligned, "text"));
        film.set_output(aligned);

        let node = compiled(film, aligned);
        assert_eq!(node.endpoint.unwrap().id.0, ALIGNS);
        // Two seconds at $0.066 a minute.
        let cost = f64::from(node.cost.unwrap().usd.as_f32());
        assert!((cost - 0.0022).abs() < 1e-6, "{cost}");
        let needs = needs(film);
        let sent = |need: &RunNeed| matches!(need, RunNeed::MediaConsent { endpoint, .. } if endpoint.0 == ALIGNS);
        assert!(needs.iter().any(sent), "{needs:?}");

        let [output] = &take(film, needs)[..] else {
            panic!("expected one output");
        };
        let word = |text: &str, start, end| Word {
            text: text.to_owned(),
            start: Rational::new(start, 200).unwrap(),
            end: Rational::new(end, 200).unwrap(),
        };
        let found = output.words.as_ref().unwrap().words();
        let expected = [
            word("A", 0, 1),
            word("lighthouse", 2, 12),
            word("at", 13, 15),
            word("dusk", 16, 20),
        ];
        assert_eq!(found, expected);
    });
}
