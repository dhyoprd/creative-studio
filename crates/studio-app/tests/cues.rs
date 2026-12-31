//! Ticket #261: Cues, audio of their own that belongs to no single Shot. A Cue
//! is made, ordered and anchored to Shots, and has a Node Graph, Runs and Takes
//! as a Shot does. The same checks run in process and over JSON-RPC against the
//! real `studio-app --headless`, with the test Provider making the sound.

mod common;

use std::path::Path;
use std::time::Duration;

use common::TestRoot;
use common::film::Film;
use common::headless::Headless;
use common::sounds::fixture;
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Reply, RunOutcome, Snapshot};
use studio_core::{
    CompileError, Cue, CueId, Error, ExecutionDag, JobState, MediaKind, NodeId, Owner, ParamValue,
    Rational, RoutingPolicy, ShotId, Take, TakeId, Usd,
};
use studio_ml::test_provider::{EST_COST_USD, SOUND_EFFECT_ENDPOINT};

/// Longer than any test waits.
const FOREVER: Duration = Duration::from_secs(600);
const PROMPT: &str = "Rain on a tin roof";

fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::with_config(|config| config.providers.test_provider.sounds = true);
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let dir = tempfile::tempdir().unwrap();
    let engine = Headless::start_with(dir, &["--test-provider-sounds"]);
    check(&mut engine.client(), &engine.bundles());
}

fn film<'a>(studio: &'a mut dyn Studio, bundles: &Path) -> Film<'a> {
    Film::new(studio, bundles, 24, (128, 96))
}

fn create_cue(film: &mut Film<'_>, name: &str, index: Option<u32>) -> CueId {
    let created = film.send(Command::CreateCue {
        project: film.project,
        name: name.to_owned(),
        index,
    });
    match created {
        Reply::CueCreated { cue, .. } => cue,
        other => panic!("expected CueCreated, got {other:?}"),
    }
}

/// The project's only Cue.
fn the_cue(film: &mut Film<'_>) -> Cue {
    let mut cues = film.snapshot().project.cues;
    assert_eq!(cues.len(), 1);
    cues.remove(0)
}

fn names(film: &mut Film<'_>) -> Vec<String> {
    let cues = film.snapshot().project.cues;
    cues.into_iter().map(|cue| cue.name).collect()
}

/// Applies `command`, and checks that undoing it once brings back all there
/// was, and that redoing it does it again.
fn in_one_step(film: &mut Film<'_>, command: Command) -> Snapshot {
    let project = film.project;
    let before = film.snapshot();
    film.send(command);
    let after = film.snapshot();
    assert_eq!(after.revision.0, before.revision.0 + 1);
    film.send(Command::Undo { project });
    assert_eq!(film.snapshot().project, before.project);
    film.send(Command::Redo { project });
    assert_eq!(film.snapshot().project, after.project);
    after
}

fn cues_are_kept_in_order(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = film(studio, bundles);
    let project = film.project;
    assert_eq!(names(&mut film), [""; 0], "a new project has none");

    let create = Command::CreateCue {
        project,
        name: "Music".to_owned(),
        index: None,
    };
    in_one_step(&mut film, create);
    let music = the_cue(&mut film).id;
    let narration = create_cue(&mut film, "Narration", Some(0));
    assert_eq!(names(&mut film), ["Narration", "Music"]);
    let name = "Opening narration".to_owned();
    let rename = Command::RenameCue {
        project,
        cue: narration,
        name,
    };
    in_one_step(&mut film, rename);
    let reorder = Command::ReorderCue {
        project,
        cue: music,
        index: 0,
    };
    in_one_step(&mut film, reorder);
    assert_eq!(names(&mut film), ["Music", "Opening narration"]);
    let delete = Command::DeleteCue {
        project,
        cue: music,
    };
    in_one_step(&mut film, delete.clone());
    assert_eq!(names(&mut film), ["Opening narration"]);

    assert_eq!(film.refusal(delete), Error::CueNotFound { cue: music });
    for refused in [
        Command::CreateCue {
            project,
            name: " ".to_owned(),
            index: None,
        },
        Command::CreateCue {
            project,
            name: "Ambience".to_owned(),
            index: Some(2),
        },
        Command::RenameCue {
            project,
            cue: narration,
            name: String::new(),
        },
        Command::ReorderCue {
            project,
            cue: narration,
            index: 1,
        },
    ] {
        let why = film.refusal(refused);
        assert!(matches!(why, Error::InvalidArgument { .. }), "{why:?}");
    }
    let ambience = create_cue(&mut film, "Ambience", None);
    assert!(ambience > narration.max(music), "no id is used twice");
}

fn a_cue_is_anchored_to_shots_until_they_go(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = film(studio, bundles);
    let project = film.project;
    let scene = film.send(Command::CreateScene {
        project,
        name: "Harbour".to_owned(),
        index: None,
    });
    let Reply::SceneCreated { scene, .. } = scene else {
        panic!("expected SceneCreated, got {scene:?}");
    };
    let (lighthouse, quay) = (film.shot, film.create_shot("Quay"));
    film.send(Command::MoveShot {
        project,
        shot: quay,
        scene: Some(scene),
        index: None,
    });
    let cue = create_cue(&mut film, "Narration", None);
    assert_eq!(the_cue(&mut film).anchored_shots, []);
    let anchor = |shots: &[ShotId]| Command::SetAnchoredShots {
        project,
        cue,
        shots: shots.to_vec(),
    };
    in_one_step(&mut film, anchor(&[quay, lighthouse]));
    assert_eq!(the_cue(&mut film).anchored_shots, [quay, lighthouse]);

    let missing = ShotId(99);
    let unknown = film.refusal(anchor(&[lighthouse, missing]));
    assert_eq!(unknown, Error::ShotNotFound { shot: missing });
    let twice = film.refusal(anchor(&[quay, lighthouse, quay]));
    assert!(matches!(twice, Error::InvalidArgument { .. }), "{twice:?}");
    assert_eq!(the_cue(&mut film).anchored_shots, [quay, lighthouse]);

    let delete = Command::DeleteShot {
        project,
        shot: lighthouse,
    };
    in_one_step(&mut film, delete);
    assert_eq!(the_cue(&mut film).anchored_shots, [quay]);
    // The Shots of a Scene go with it.
    in_one_step(&mut film, Command::DeleteScene { project, scene });
    assert_eq!(the_cue(&mut film).anchored_shots, []);
}

/// Half a second of [`PROMPT`], as the owner's only Output Node.
fn half_a_second(film: &mut Film<'_>) -> NodeId {
    let prompt = film.add("prompt", [("text", ParamValue::Text(PROMPT.to_owned()))]);
    let duration = ParamValue::Rational(Rational::new(1, 2).unwrap());
    let sound = film.add("sound_effect", [("duration", duration)]);
    film.connect((prompt, "text"), (sound, "prompt"));
    film.set_output(sound);
    sound
}

fn compile(film: &mut Film<'_>) -> ExecutionDag {
    let (project, owner) = (film.project, film.owner);
    match film.send(Command::Compile { project, owner }) {
        Reply::Compiled { dag, .. } => dag,
        other => panic!("expected Compiled, got {other:?}"),
    }
}

/// The owner's Takes, and the selected one.
fn takes(film: &mut Film<'_>) -> (Vec<Take>, Option<TakeId>) {
    let (project, owner) = (film.project, film.owner);
    match film.send(Command::ListTakes { project, owner }) {
        Reply::Takes { takes, selected } => (takes, selected),
        other => panic!("expected Takes, got {other:?}"),
    }
}

fn a_cue_is_compiled_and_run_as_a_shot_is(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = film(studio, bundles);
    let project = film.project;
    let cue = create_cue(&mut film, "Rain", None);
    film.owner = Owner::Cue(cue);
    let sound = half_a_second(&mut film);

    let dag = compile(&mut film);
    assert_eq!(dag.owner, Owner::Cue(cue));
    assert_eq!(dag.cost.usd, Usd::from_f32(EST_COST_USD));
    assert_eq!(film.run(), RunOutcome::Succeeded);

    let (made, selected) = takes(&mut film);
    assert_eq!((made.len(), selected), (1, Some(made[0].id)));
    assert_eq!(made[0].outputs[0].node, sound);
    assert_eq!(the_cue(&mut film).takes, made);
    let media = film.media();
    assert_eq!(media.len(), 1);
    assert_eq!(media[0].0, MediaKind::Audio);
    let jobs = film.jobs();
    assert_eq!(jobs.len(), 1);
    assert_eq!(
        (jobs[0].owner, jobs[0].node),
        (Some(Owner::Cue(cue)), Some(sound))
    );
    assert_eq!(jobs[0].ran_on.0, SOUND_EFFECT_ENDPOINT);

    // The same in a Shot is made already.
    film.owner = film.shot.into();
    half_a_second(&mut film);
    assert_eq!(film.run(), RunOutcome::Succeeded);
    assert_eq!(film.jobs().len(), 1, "nothing was submitted");
    assert_eq!(film.takes(), 1);
    assert_eq!(film.media(), [media[0], media[0]]);

    film.owner = Owner::Cue(cue);
    film.send(Command::Reroll {
        project,
        owner: film.owner,
        node: sound,
    });
    assert_eq!(film.run(), RunOutcome::Succeeded);
    let (made, selected) = takes(&mut film);
    assert_eq!((made.len(), selected), (2, Some(made[1].id)));
    let select = Command::SelectTake {
        project,
        owner: film.owner,
        take: made[0].id,
    };
    in_one_step(&mut film, select);
    assert_eq!(takes(&mut film).1, Some(made[0].id));

    // Two Jobs are paid for, and there is no money for a third.
    film.send(Command::SetRoutingPolicy {
        project,
        policy: RoutingPolicy {
            budget: Some(Usd::from_cents(2)),
            ..RoutingPolicy::default()
        },
    });
    film.send(Command::Reroll {
        project,
        owner: film.owner,
        node: sound,
    });
    let why = film.start(None).unwrap_err();
    assert!(matches!(why, Error::OverBudget { .. }), "{why:?}");

    // All of it goes with the Cue, and comes back with it.
    in_one_step(&mut film, Command::DeleteCue { project, cue });
    film.send(Command::Undo { project });
    let kept = film.snapshot().project;
    assert_eq!((kept.cues[0].id, kept.cues[0].takes.len()), (cue, 2));
    let shot = film.shot;
    film.send(Command::CloseProject { project });
    let bundle = bundles.join("Lighthouse.studio");
    let mut film = Film::reopened(film.studio, &bundle, shot);
    assert_eq!(film.snapshot().project, kept);
}

fn what_a_cue_cannot_have_is_named(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = film(studio, bundles);
    let project = film.project;
    let owner = Owner::Cue(create_cue(&mut film, "Rain", None));
    film.owner = owner;
    half_a_second(&mut film);
    let text = ParamValue::Text("A lighthouse".to_owned());
    let prompt = film.add("prompt", [("text", text)]);
    let still = film.add("text_to_image", []);
    film.connect((prompt, "text"), (still, "prompt"));
    compile(&mut film);

    // Only as what it delivers is a picture out of place.
    film.set_output(still);
    let set = film.add("set_source", []);

    let why = film.refusal(Command::Compile { project, owner });
    let errors = vec![
        CompileError::PictureInCue { node: still },
        CompileError::SetInCue { node: set },
    ];
    assert_eq!(why, Error::GraphInvalid { owner, errors });
}

/// An Output Node that gives back what it is fed is known by that.
fn a_cue_delivers_an_asset_only_if_it_is_audio(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = film(studio, bundles);
    let project = film.project;
    for (file, node_types, is_audio) in [
        ("tone.wav", &["asset_source"][..], true),
        ("quadrants.png", &["asset_source"], false),
        ("counter-sound.webm", &["asset_source"], false),
        ("quadrants.png", &["asset_source", "edges"], false),
    ] {
        let owner = Owner::Cue(create_cue(&mut film, file, None));
        film.owner = owner;
        let asset = film.import(&fixture(file));
        let mut output = film.add("asset_source", [("asset", ParamValue::Asset(asset))]);
        if node_types.len() > 1 {
            let edges = film.add("edges", []);
            film.connect((output, "media"), (edges, "media"));
            output = edges;
        }
        film.set_output(output);
        if is_audio {
            compile(&mut film);
            continue;
        }
        let errors = vec![CompileError::PictureInCue { node: output }];
        let why = film.refusal(Command::Compile { project, owner });
        assert_eq!(why, Error::GraphInvalid { owner, errors }, "{file}");
    }
}

#[test]
fn cues_are_kept_in_order_in_process() {
    in_process(cues_are_kept_in_order);
}

#[test]
fn cues_are_kept_in_order_over_json_rpc() {
    over_json_rpc(cues_are_kept_in_order);
}

#[test]
fn a_cue_is_anchored_to_shots_until_they_go_in_process() {
    in_process(a_cue_is_anchored_to_shots_until_they_go);
}

#[test]
fn a_cue_is_anchored_to_shots_until_they_go_over_json_rpc() {
    over_json_rpc(a_cue_is_anchored_to_shots_until_they_go);
}

#[test]
fn a_cue_is_compiled_and_run_as_a_shot_is_in_process() {
    in_process(a_cue_is_compiled_and_run_as_a_shot_is);
}

#[test]
fn a_cue_is_compiled_and_run_as_a_shot_is_over_json_rpc() {
    over_json_rpc(a_cue_is_compiled_and_run_as_a_shot_is);
}

#[test]
fn what_a_cue_cannot_have_is_named_in_process() {
    in_process(what_a_cue_cannot_have_is_named);
}

#[test]
fn what_a_cue_cannot_have_is_named_over_json_rpc() {
    over_json_rpc(what_a_cue_cannot_have_is_named);
}

#[test]
fn a_cue_delivers_an_asset_only_if_it_is_audio_in_process() {
    in_process(a_cue_delivers_an_asset_only_if_it_is_audio);
}

#[test]
fn a_cue_delivers_an_asset_only_if_it_is_audio_over_json_rpc() {
    over_json_rpc(a_cue_delivers_an_asset_only_if_it_is_audio);
}

/// Starts a Run of a Cue whose Job stays queued. The Cue is anchored to the
/// Shot.
fn queue_a_job(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = film(studio, bundles);
    let (project, shot) = (film.project, film.shot);
    let cue = create_cue(&mut film, "Rain", None);
    film.send(Command::SetAnchoredShots {
        project,
        cue,
        shots: vec![shot],
    });
    film.owner = Owner::Cue(cue);
    half_a_second(&mut film);
    film.start(None).unwrap();
    film.job_once(|job| job.state == JobState::Submitted);
}

fn the_job_is_picked_up_and_its_take_is_the_cues(studio: &mut dyn Studio, bundles: &Path) {
    let bundle = bundles.join("Lighthouse.studio");
    let mut film = Film::reopened(studio, &bundle, ShotId(1));
    let cue = the_cue(&mut film);
    assert_eq!(
        (&*cue.name, &cue.anchored_shots[..]),
        ("Rain", &[film.shot][..])
    );
    film.owner = Owner::Cue(cue.id);
    film.job_once(|job| job.state == JobState::Succeeded);

    assert_eq!(film.run(), RunOutcome::Succeeded);

    assert_eq!(film.jobs().len(), 1, "it was paid for once");
    let cue = the_cue(&mut film);
    assert_eq!(cue.takes.len(), 1);
    assert_eq!(cue.selected_take, Some(cue.takes[0].id));
    let (project, opened) = (film.project, film.snapshot().project);
    film.send(Command::CloseProject { project });
    let mut film = Film::reopened(film.studio, &bundle, ShotId(1));
    assert_eq!(film.snapshot().project, opened);
}

#[test]
fn a_cues_job_survives_a_restart_in_process() {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.sounds = true;
        config.providers.test_provider.latency = FOREVER;
    });
    queue_a_job(&mut InProcess::new(&root.engine), root.bundles());

    let root = root.restart_with(|config| config.providers.test_provider.sounds = true);

    let studio = &mut InProcess::new(&root.engine);
    the_job_is_picked_up_and_its_take_is_the_cues(studio, root.bundles());
}

#[test]
fn a_cues_job_survives_the_engine_being_killed() {
    let latency = FOREVER.as_millis().to_string();
    let flags = [
        "--test-provider-sounds",
        "--test-provider-latency-ms",
        &latency,
    ];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    queue_a_job(&mut engine.client(), &engine.bundles());

    let engine = Headless::start_with(engine.stop(), &["--test-provider-sounds"]);

    let studio = &mut engine.client();
    the_job_is_picked_up_and_its_take_is_the_cues(studio, &engine.bundles());
}
