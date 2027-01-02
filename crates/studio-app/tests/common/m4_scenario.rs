//! The M4 acceptance scenario (ticket #212): a directed camera, a Character who
//! stays herself, and pictures that follow a map. It comes after M3's steps
//! (`m3_scenario`), on the project that they leave behind, and like them is
//! written once for both transports. fal is a server on this machine, which the
//! real adapter talks to; the faces are made up, and the test Provider finds
//! them.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use studio_core::api::{Command, Event, NodeOutcome, Reply, Request, RunOutcome};
use studio_core::{
    CAMERA_FIT_PARAM, CHARACTERS_PARAM, CameraFit, CameraForm, CameraLoss, CameraMove, CameraPath,
    CameraTimes, CharacterId, CharacterReference, CompileError, CompileWarning, ControlKind,
    DagNode, Drift, DriftSource, DriftVerdict, Error, LimitUnmet, Millionths, MoveDirection,
    NodeId, ParamValue, Rational, Reach, RejectionReason, RoutingPolicy, RunAcceptance, RunNeed,
    Share, ShotId, Strength, Take,
};
use studio_ml::loopback::{Body, Loopback, Recording};
use studio_ml::test_provider::MadeUpFace;
use studio_ml::weights::fixtures;

use super::faces::{clip, portrait, still_of};
use super::fal::{
    CAMERA_ENDPOINT, CHARACTERS_ENDPOINT, CHEAPER_ELEMENTS_ENDPOINT, CONTROLLED_ENDPOINT,
    ENDPOINT as FAL_STILLS, RESTYLE_ENDPOINT, fetched_from, footage, picture, recordings,
    submit_to, upload_of_a_video, uploads,
};
use super::film::Film;
use super::jobs::cut;
use super::m3_scenario::{
    self, Heard, Setup, Stage, assert_reached, at_720p, compile, compiled, economy, endpoint_of,
    finish, id, new_shot, on_fal, received, run_again_for_free, seconds, set_policy, takes, text,
};
use super::secrecy::{KEY, NEW_KEY, set};
use super::shot::{outcomes, submitted, yielded};
use super::studio::Studio;

/// Mara's face, somebody's who is a little like her, and Leo's, who is nothing
/// like her. None of the numbers of their embeddings is round.
const MARA: u8 = 41;
const OTHER: u8 = 97;
const LEO: u8 = 229;
/// Everybody whose face is looked at here.
pub const PEOPLE: [u8; 3] = [MARA, OTHER, LEO];

/// How large Mara's photos are, and her face in them. Kling takes nothing
/// smaller than 300 pixels.
const PHOTO: (u32, u32) = (640, 480);
const FACE: u32 = 200;

const DIRECTED: &str = "A lighthouse, seen from the sea";
const WITH_MARA: &str = "Mara walks up to the lighthouse";
const RESTYLED: &str = "A lighthouse made of paper";

/// Where fal has each file, and in the URL of a submission of each.
const UPLOAD: &str = "storage/upload/initiate";

/// Stands in for fal.
pub struct Vendor {
    pub server: Loopback,
    /// Where it puts the images that are uploaded, one after another.
    images: Vec<String>,
    /// Where it puts the video.
    map: String,
    /// Where it has the still of [`DIRECTED`], of [`WITH_MARA`] and of
    /// [`RESTYLED`].
    stills: [String; 3],
}

/// Each Endpoint is asked for one thing. What it is asked is looked at when it
/// has been, so any request will do here.
pub fn vendor() -> Vendor {
    let still = "fal/still_made";
    let animated = "fal/picture_animated";
    let mut jobs = recordings([still, animated, still, animated, still, animated]);
    let stills = [0, 2, 4].map(|at| fetched_from(&jobs[at]));
    let dir = tempfile::tempdir().unwrap();
    // Mara, then somebody else, then Mara again.
    let scenes = [MARA, OTHER, MARA].map(|person| vec![portrait(person)]);
    let of_mara = clip(dir.path(), "mara", &scenes);
    let asked = [
        (FAL_STILLS, Some(picture())),
        (CAMERA_ENDPOINT, None),
        (CHARACTERS_ENDPOINT, Some(picture())),
        (CHEAPER_ELEMENTS_ENDPOINT, Some(of_mara)),
        (CONTROLLED_ENDPOINT, Some(picture())),
        (RESTYLE_ENDPOINT, None),
    ];
    for (job, (endpoint, made)) in jobs.iter_mut().zip(asked) {
        answer(job, endpoint, made.as_deref());
    }
    // Two photos of Mara, and a depth map.
    let (mut images, links) = uploads(&[vec![1], vec![2], vec![3]]);
    for exchange in &mut images.exchanges {
        if exchange.request.method == "PUT" {
            exchange.request.body = Some(Body::Encoded("an image".to_owned()));
        }
    }
    let (video, map) = upload_of_a_video();
    jobs.extend([images, video]);
    Vendor {
        server: Loopback::replay(jobs),
        images: links,
        map,
        stills,
    }
}

/// Has `job` be one of `endpoint` that makes what is in the file `made`, if it
/// is to make something else than was recorded.
pub fn answer(job: &mut Recording, endpoint: &str, made: Option<&Path>) {
    if job.exchanges[0].request.url.contains(UPLOAD) {
        // What it works from is on fal already.
        job.exchanges.drain(..2);
    }
    let file = fetched_from(job);
    submit_to(std::slice::from_mut(job), endpoint, |_, _| Value::Null);
    for exchange in &mut job.exchanges {
        if exchange.request.body.is_some() {
            exchange.request.body = Some(Body::Encoded("whatever it asks for".to_owned()));
        }
        if exchange.request.url == file
            && let Some(made) = made
        {
            exchange.response.body = Body::of(&std::fs::read(made).unwrap());
        }
    }
}

/// Runs the scenario on the engine of `stage`, which must have run M3's.
/// Returns every reply, error and event, for the search for Face Embeddings.
/// Panics at the first expectation that fails.
pub fn run(stage: &mut dyn Stage, vendor: &Vendor) -> String {
    let heard = Heard::default();
    let setup = Setup {
        vendor: vendor.server.port(),
        z_image: true,
        faces: true,
    };
    stage.restart(setup);
    let bundle = m3_scenario::bundle(stage);
    let files = stage.bundles().join("m4");
    std::fs::create_dir_all(&files).unwrap();

    let mut studio = heard.by(stage.client());
    let mut film = reopened(&mut studio, &bundle);
    what_m3_left(&mut film, vendor);
    let graph = a_directed_camera(&mut film, vendor);
    let photos = photos(&files);
    let mara = a_character(&mut film, &photos);
    both_nodes_show_her(&mut film, &graph, mara);
    let take = a_take_of_her(&mut film, vendor, &graph, mara, &photos);
    let scored = drift(&mut film, vendor, &files, take, mara);
    let controlled = maps(&mut film, vendor);
    offline(&mut film, &graph, controlled);
    let (camera, characters) = (camera_of(&mut film, graph.shot), film.characters());
    drop(studio);
    stage.restart(setup);

    let mut studio = heard.by(stage.client());
    let mut film = reopened(&mut studio, &bundle);
    step("the next engine: cameras, Characters and scores are there");
    assert_eq!(camera_of(&mut film, graph.shot), camera);
    assert_eq!(film.characters(), characters);
    let (jobs, asked) = (film.jobs().len(), vendor.server.requests().len());
    let (source, cast, drift) = scored;
    assert_eq!(film.drift(source, &cast), drift);
    assert_eq!(film.jobs().len(), jobs, "nothing was looked at again");
    assert_eq!(vendor.server.requests().len(), asked);

    let known = ["queue.fal.run", "rest.fal.ai", "v3b.fal.media"];
    assert_reached(&vendor.server, known);
    heard.take()
}

fn step(name: &str) {
    println!("m4 scenario: {name}");
}

/// The project of `bundle`, on an engine that has just started.
pub fn reopened<'a>(studio: &'a mut dyn Studio, bundle: &Path) -> Film<'a> {
    // An engine in this process keeps keys in its memory only.
    for (provider, key) in [(studio_ml::FAL, KEY), (studio_ml::ELEVENLABS, NEW_KEY)] {
        studio.request(Request::new(set(provider, key))).unwrap();
    }
    Film::reopened(studio, bundle, ShotId(0))
}

fn camera_of(film: &mut Film<'_>, shot: ShotId) -> CameraPath {
    let project = film.snapshot().project;
    project.storyboard.shot(shot).unwrap().set.camera.clone()
}

/// What `node` would lose of its camera.
fn lost(node: &DagNode) -> Vec<CameraLoss> {
    let lost = node.warnings.iter().filter_map(|warning| match warning {
        CompileWarning::CameraLoss { loss } => Some(*loss),
        _ => None,
    });
    lost.collect()
}

/// Why `node` doesn't run on `endpoint`.
fn why_not(node: &DagNode, endpoint: &str) -> RejectionReason {
    let mut rejected = node.rejected.iter();
    let found = rejected.find(|rejected| rejected.endpoint == id(endpoint));
    found.expect("it is ruled out").reason.clone()
}

/// What the only submission to `endpoint` asked for.
pub fn asked_of(server: &Loopback, endpoint: &str) -> Value {
    let url = format!("queue.fal.run/{endpoint}");
    let submissions = received(server, "POST", &url);
    let to_it = submissions
        .iter()
        .filter(|r| r.url.as_str().ends_with(&url));
    let [submission] = &to_it.collect::<Vec<_>>()[..] else {
        panic!("expected one submission to {endpoint}");
    };
    serde_json::from_slice(&submission.body).unwrap()
}

/// Runs the Shot. If it asks for something first, it gets all of that. Returns
/// what that was, what happened and the Take.
pub fn agree_and_run(film: &mut Film<'_>) -> (Vec<RunNeed>, Vec<Event>, Take) {
    let needs = match film.start(None) {
        Ok(_) => Vec::new(),
        Err(Error::AcceptanceRequired { new_cost, needs }) => {
            let agreed = RunAcceptance {
                max_cost_usd: Some(new_cost.usd),
                items: needs.clone(),
            };
            film.start(Some(agreed)).expect("all of it was agreed");
            needs
        }
        Err(other) => panic!("{other:?}"),
    };
    let events = succeeded(film);
    let take = yielded(&events);
    let kept = takes(film).into_iter().find(|kept| kept.id == take);
    (needs, events, kept.unwrap())
}

/// Every event until the Run is over, which has to succeed.
pub fn succeeded(film: &mut Film<'_>) -> Vec<Event> {
    let events = finish(film);
    let ended = events.last();
    assert!(
        matches!(
            ended,
            Some(Event::RunFinished {
                outcome: RunOutcome::Succeeded,
                ..
            })
        ),
        "{ended:?}"
    );
    events
}

/// Every Shot has a camera that stands still and nobody is in the cast, and
/// what was made is still there.
fn what_m3_left(film: &mut Film<'_>, vendor: &Vendor) {
    step("the project from before: default cameras, and a re-run is all hits");
    let project = film.snapshot().project;
    assert_eq!(project.characters, []);
    let shots: Vec<_> = project.storyboard.shots().cloned().collect();
    assert!(shots.len() >= 6, "{}", shots.len());
    for shot in &shots {
        assert_eq!(shot.set.camera, CameraPath::default(), "{}", shot.name);
    }
    let offline = RoutingPolicy {
        reach: Reach::Offline,
        ..economy()
    };
    let policies = [
        ("Lighthouse", on_fal()),
        ("Foghorn", economy()),
        ("Depth", offline),
    ];
    for (name, policy) in policies {
        film.turn_to(shots.iter().find(|shot| shot.name == name).unwrap().id);
        set_policy(film, policy);
        nothing_is_made_again(film);
        run_again_for_free(film, &vendor.server);
    }
    assert_eq!(vendor.server.requests().len(), 0);
}

/// Runs the Shot on an engine that has just started, which has only what a Job
/// made. A prompt or an Asset is as quickly read again, sounds mixed, and a Set
/// rendered.
pub fn nothing_is_made_again(film: &mut Film<'_>) {
    let before = takes(film);
    film.start(None).expect("there is nothing to agree to");
    let events = finish(film);
    assert_eq!(submitted(&events), []);
    assert_eq!(takes(film), before);
    let project = film.snapshot().project;
    let graph = &project.storyboard.shot(film.shot).unwrap().graph;
    let quick = [
        "prompt",
        "asset_source",
        "mix",
        "set_source",
        "render_set",
        "render_set_still",
        "edges",
    ];
    for (node, outcome) in outcomes(&events) {
        let node_type = &graph.node(node).unwrap().node_type.0;
        if !quick.contains(&node_type.as_str()) {
            assert_eq!(outcome, NodeOutcome::DiskHit, "{node_type}");
        }
    }
}

/// A Shot whose camera directs the video of a still.
struct Graph {
    shot: ShotId,
    still: NodeId,
    video: NodeId,
}

fn go(direction: MoveDirection, amount: f64, from: i64, to: i64) -> CameraMove {
    CameraMove {
        direction,
        amount: Millionths::new(amount).unwrap(),
        start: Rational::whole(from),
        end: Rational::whole(to),
    }
}

/// Where the camera is and how it is turned at these seconds.
fn sampled(film: &mut Film<'_>, times: &[i64]) -> Vec<([f64; 3], [f64; 4])> {
    let times = times.iter().map(|&time| Rational::whole(time)).collect();
    let sampled = film.send(Command::SampleCamera {
        project: film.project,
        shot: film.shot,
        times: CameraTimes::At(times),
    });
    let Reply::CameraSamples { samples } = sampled else {
        panic!("expected CameraSamples, got {sampled:?}");
    };
    let cameras = samples.iter().map(|sample| &sample.camera);
    cameras
        .map(|camera| {
            let place = camera.position.map(Millionths::value);
            (place, camera.rotation.map(Millionths::value))
        })
        .collect()
}

fn apart(one: [f64; 3], other: [f64; 3]) -> f64 {
    let squares = one.iter().zip(other).map(|(a, b)| (a - b).powi(2));
    squares.sum::<f64>().sqrt()
}

/// How far apart two rotations are, in degrees.
fn turned(one: [f64; 4], other: [f64; 4]) -> f64 {
    let squares = one.iter().zip(other).map(|(a, b)| (a - b).powi(2));
    // Half the angle is that of the chord between them.
    4.0 * (squares.sum::<f64>().sqrt() / 2.0).asin().to_degrees()
}

fn a_directed_camera(film: &mut Film<'_>, vendor: &Vendor) -> Graph {
    step("a Dolly and a Pan that overlap: sampled, undone and redone");
    set_policy(film, on_fal());
    new_shot(film, "Directed");
    let (project, shot) = (film.project, film.shot);
    let moves = vec![
        go(MoveDirection::DollyIn, 1.0, 0, 2),
        go(MoveDirection::PanRight, 20.0, 1, 3),
    ];
    film.send(Command::ApplyCameraMoves {
        project,
        shot,
        moves: moves.clone(),
    });
    let path = camera_of(film, shot);
    let at = sampled(film, &[0, 1, 2, 3, 4]);
    assert!((apart(at[0].0, at[2].0) - 1.0).abs() < 1e-3, "{at:?}");
    assert!(apart(at[2].0, at[4].0) < 1e-3, "the Dolly is over: {at:?}");
    assert!(turned(at[0].1, at[1].1) < 0.1, "it doesn't pan yet: {at:?}");
    assert!(turned(at[1].1, at[2].1) > 1.0, "both at once: {at:?}");
    // It pans about the vertical, and looks down a little.
    assert!(turned(at[0].1, at[3].1) > 15.0, "{at:?}");
    film.send(Command::Undo { project });
    assert_eq!(camera_of(film, shot), CameraPath::default());
    film.send(Command::Redo { project });
    assert_eq!(camera_of(film, shot), path);

    step("the camera goes to the Endpoint that follows a path");
    let zoom = go(MoveDirection::ZoomIn, 1.2, 0, 2);
    film.send(Command::ApplyCameraMoves {
        project,
        shot,
        moves: moves.iter().copied().chain([zoom]).collect(),
    });
    let at = sampled(film, &[0, 1, 2, 3]);
    let prompt = film.add("prompt", [text(DIRECTED)]);
    let still = film.add("text_to_image", []);
    let video = film.add("image_to_video", [seconds(5)]);
    let set = film.add("set_source", []);
    film.connect((prompt, "text"), (still, "prompt"));
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((still, "image"), (video, "first_image"));
    film.connect((set, "camera"), (video, "camera"));
    film.set_output(video);
    let node = compiled(film, video);
    assert_eq!(endpoint_of(&node), CAMERA_ENDPOINT);
    assert_eq!(node.camera, Some(CameraForm::Path { lens: false }));
    assert_eq!(lost(&node), [CameraLoss::LensChange]);

    let (_, events, take) = agree_and_run(film);

    assert_eq!(outcomes(&events)[&video], NodeOutcome::Executed);
    assert_eq!(take.characters, []);
    let asked = asked_of(&vendor.server, CAMERA_ENDPOINT);
    assert_eq!(asked["image_url"], vendor.stills[0]);
    let poses: Vec<[[f64; 4]; 4]> =
        serde_json::from_value(asked["camera_poses"]["c2w"].clone()).unwrap();
    assert!(poses.len() >= 120, "one for each Frame: {}", poses.len());
    // Each is where the camera is as seen from where it starts.
    let place = |pose: [[f64; 4]; 4]| [pose[0][3], pose[1][3], pose[2][3]];
    for (second, (sample, _)) in at.iter().enumerate() {
        let moved = apart(place(poses[24 * second]), place(poses[0]));
        let expected = apart(*sample, at[0].0);
        assert!((moved - expected).abs() < 1e-3, "at {second} s: {moved}");
    }

    step("after a change to the camera only what it feeds is made again");
    let (_, reuse) = compile(film).unwrap();
    assert!(reuse.cached.contains(&video) && reuse.cached.contains(&still));
    film.send(Command::ApplyCameraMoves {
        project,
        shot,
        moves,
    });
    let (dag, reuse) = compile(film).unwrap();
    let mut missed: Vec<_> = dag.nodes.iter().map(|node| node.id).collect();
    missed.retain(|node| !reuse.cached.contains(node));
    assert_eq!(missed, [set, video], "the still is a hit");
    Graph { shot, still, video }
}

/// Two photos of Mara. She is to the left in the first, and small in it.
fn photos(dir: &Path) -> [PathBuf; 2] {
    let small = MadeUpFace::new(MARA, (60, 180), FACE / 2);
    let large = MadeUpFace::new(MARA, (220, 140), FACE);
    [
        still_of(dir, "far", PHOTO, &[small]),
        still_of(dir, "near", PHOTO, &[large]),
    ]
}

/// Mara, in the order and with the crops that the engine suggests.
fn a_character(film: &mut Film<'_>, photos: &[PathBuf; 2]) -> CharacterId {
    step("a Character from photos: a suggestion, applied and undone");
    let mara = film.cast("Mara", photos);
    let before = film.characters();
    let (found, suggested) = film.suggestion_for(mara);
    assert_eq!(found.len(), 2);
    assert_eq!(film.characters(), before, "it changes nothing by itself");
    let order: Vec<_> = suggested.iter().map(|reference| reference.asset).collect();
    let given: Vec<_> = before[0].references.iter().map(|r| r.asset).collect();
    assert_eq!(order, [given[1], given[0]], "the larger face goes first");
    assert!(suggested.iter().any(|reference| reference.crop.is_some()));

    film.set_references(mara, &suggested);

    assert_eq!(film.characters()[0].references, suggested);
    let project = film.project;
    film.send(Command::Undo { project });
    assert_eq!(film.characters(), before);
    film.send(Command::Redo { project });
    assert_eq!(film.characters()[0].references, suggested);
    mara
}

fn both_nodes_show_her(film: &mut Film<'_>, graph: &Graph, mara: CharacterId) {
    step("with her on both Nodes: other Endpoints, and the camera in words");
    film.turn_to(graph.shot);
    let cast = ParamValue::Characters(vec![mara]);
    set_param(film, graph.still, CHARACTERS_PARAM, Some(cast.clone()));
    set_param(film, graph.video, CHARACTERS_PARAM, Some(cast));
    let nobody = RejectionReason::LimitUnmet {
        unmet: LimitUnmet::Characters { asked: 1, most: 0 },
    };

    let still = compiled(film, graph.still);
    assert_eq!(endpoint_of(&still), CHARACTERS_ENDPOINT);
    assert_eq!(why_not(&still, FAL_STILLS), nobody);
    let video = compiled(film, graph.video);
    assert_eq!(endpoint_of(&video), CHEAPER_ELEMENTS_ENDPOINT);
    assert_eq!(why_not(&video, CAMERA_ENDPOINT), nobody);
    assert_eq!(video.camera, Some(CameraForm::Words));
    assert_eq!(lost(&video), [CameraLoss::AmountsAndTiming]);

    let exact = ParamValue::CameraFit(CameraFit::Exact);
    set_param(film, graph.video, CAMERA_FIT_PARAM, Some(exact));
    let errors = compile(film).expect_err("words are not exact");
    let [CompileError::NoEligibleEndpoint { node, rejected, .. }] = &errors[..] else {
        panic!("expected one error, got {errors:?}");
    };
    assert_eq!(*node, graph.video);
    let reason = |endpoint: &str| {
        let mut rejected = rejected.iter();
        let found = rejected.find(|r| r.endpoint == id(endpoint));
        found.unwrap().reason.clone()
    };
    assert_eq!(reason(CAMERA_ENDPOINT), nobody);
    let losses = vec![CameraLoss::AmountsAndTiming];
    let inexact = RejectionReason::LimitUnmet {
        unmet: LimitUnmet::Camera { losses },
    };
    assert_eq!(reason(CHEAPER_ELEMENTS_ENDPOINT), inexact);
    set_param(film, graph.video, CAMERA_FIT_PARAM, None);
}

fn set_param(film: &mut Film<'_>, node: NodeId, name: &str, value: Option<ParamValue>) {
    film.send(Command::SetParam {
        project: film.project,
        owner: film.shot.into(),
        node,
        name: name.to_owned(),
        value,
    });
}

fn a_take_of_her(
    film: &mut Film<'_>,
    vendor: &Vendor,
    graph: &Graph,
    mara: CharacterId,
    photos: &[PathBuf; 2],
) -> Take {
    step("a Run: one question, her photos in order and cropped, and a Take");
    let prompt = film.snapshot().project;
    let prompt = prompt.storyboard.shot(graph.shot).unwrap().graph.nodes[0].id;
    let (name, words) = text(WITH_MARA);
    set_param(film, prompt, name, Some(words));
    let references = film.characters()[0].references.clone();

    let (needs, _, take) = agree_and_run(film);

    let consents = needs.iter().map(|need| match need {
        RunNeed::MediaConsent { endpoint, .. } => endpoint.0.as_str(),
        other => panic!("expected to be asked about media only, got {other:?}"),
    });
    let consents: BTreeSet<_> = consents.collect();
    let both = [CHARACTERS_ENDPOINT, CHEAPER_ELEMENTS_ENDPOINT];
    assert_eq!(consents, both.into());
    let sent: Vec<_> = received(&vendor.server, "PUT", "")
        .into_iter()
        .map(|request| request.body)
        .collect();
    let cropped = |(photo, reference): (&PathBuf, &CharacterReference)| match reference.crop {
        Some(crop) => cut(photo, crop),
        None => std::fs::read(photo).unwrap(),
    };
    let expected: Vec<_> = photos.iter().rev().zip(&references).map(cropped).collect();
    assert!(sent == expected, "once each, in order and cropped");
    let links = &vendor.images[..2];
    assert_eq!(
        asked_of(&vendor.server, CHARACTERS_ENDPOINT)["image_urls"],
        json!(links)
    );
    let asked = asked_of(&vendor.server, CHEAPER_ELEMENTS_ENDPOINT);
    assert_eq!(asked["start_image_url"], vendor.stills[1]);
    let element = json!([{
        "frontal_image_url": links[0],
        "reference_image_urls": [links[1]],
    }]);
    assert_eq!(asked["elements"], element);
    let words = asked["prompt"].as_str().unwrap();
    assert!(
        words.contains(WITH_MARA) && words.contains("camera"),
        "{words}"
    );

    let made_with = |node| {
        let mut all = take.characters.iter();
        all.find(|made| made.node == node)
            .expect("the Take says so")
    };
    for node in [graph.still, graph.video] {
        let made = made_with(node);
        assert_eq!((made.character, made.name.as_str()), (mara, "Mara"));
        assert_eq!(made.sent, references);
    }
    run_again_for_free(film, &vendor.server);
    take
}

/// What was scored, against whom, and how that came out.
type Scored = (DriftSource, [CharacterId; 2], Vec<Drift>);

fn drift(
    film: &mut Film<'_>,
    vendor: &Vendor,
    files: &Path,
    take: Take,
    mara: CharacterId,
) -> Scored {
    step("drift: a verdict, the lowest time and who isn't seen, all in here");
    let scored = |film: &mut Film<'_>| {
        let jobs = film.jobs();
        jobs.iter().filter(|job| job.analysis.is_some()).count()
    };
    let leo = still_of(
        files,
        "leo",
        PHOTO,
        &[MadeUpFace::new(LEO, (220, 140), FACE)],
    );
    let leo = film.cast("Leo", &[leo]);
    let (before, asked) = (scored(film), vendor.server.requests().len());
    let shot = film.shot;
    let source = DriftSource::Take {
        shot,
        take: take.id,
    };

    let drift = film.drift(source, &[mara, leo]);

    let Drift::Scored {
        verdict: DriftVerdict::Holds,
        likeness: Some(likeness),
        frames,
        seen_in,
    } = &drift[0]
    else {
        panic!("expected her to hold, got {:?}", drift[0]);
    };
    assert_eq!(frames, seen_in);
    assert_eq!(likeness.lowest_at, Rational::new(1, 2).unwrap());
    assert!(
        matches!(
            drift[1],
            Drift::Scored {
                verdict: DriftVerdict::NotSeen,
                likeness: None,
                ..
            }
        ),
        "{:?}",
        drift[1]
    );
    assert!(scored(film) > before, "it has Jobs of its own");
    assert_eq!(vendor.server.requests().len(), asked, "fal heard nothing");
    assert_eq!(takes(film).last().map(|kept| kept.id), Some(take.id));
    (source, [mara, leo], drift)
}

/// A still by the depth of a picture, and a video that starts from it by the
/// depth of another. The depths are worked out on this machine.
fn maps(film: &mut Film<'_>, vendor: &Vendor) -> [NodeId; 2] {
    step("depth maps steer a still and a video");
    set_policy(film, economy());
    new_shot(film, "Paper");
    let mut depth_of = |file: &Path| {
        let asset = film.import(file);
        let source = film.add("asset_source", [("asset", ParamValue::Asset(asset))]);
        let depth = film.add("depth_map", []);
        film.connect((source, "media"), (depth, "media"));
        film.pin(depth, fixtures::DEPTH);
        depth
    };
    let (of_a_picture, of_a_video) = (depth_of(&picture()), depth_of(&footage()));
    let prompt = film.add("prompt", [text(RESTYLED)]);
    let strength =
        |strength: f64| ParamValue::Strength(Strength::Share(Share::new(strength).unwrap()));
    let param = ControlKind::Depth.strength_param();
    let still = film.add("text_to_image", [(param, strength(0.6))]);
    let video = film.add(
        "image_to_video",
        [seconds(1), at_720p(), (param, strength(0.8))],
    );
    film.connect((prompt, "text"), (still, "prompt"));
    film.connect((of_a_picture, "depth"), (still, "depth"));
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((still, "image"), (video, "first_image"));
    film.connect((of_a_video, "depth"), (video, "depth"));
    film.set_output(video);
    film.pin(still, CONTROLLED_ENDPOINT);
    film.pin(video, RESTYLE_ENDPOINT);

    let (_, events, _) = agree_and_run(film);

    let outcomes = outcomes(&events);
    for node in [of_a_picture, of_a_video, still, video] {
        assert_eq!(outcomes[&node], NodeOutcome::Executed);
    }
    let asked = asked_of(&vendor.server, CONTROLLED_ENDPOINT);
    assert_eq!(asked["image_url"], vendor.images[2]);
    assert_eq!(asked["control_scale"], 0.6);
    assert_eq!(asked["preprocess"], "none", "it is a map already");
    let asked = asked_of(&vendor.server, RESTYLE_ENDPOINT);
    assert_eq!(asked["video_url"], vendor.map);
    assert_eq!(asked["image_url"], vendor.stills[2]);
    assert_eq!(asked["video_strength"], 0.8);
    assert_eq!(asked["ic_lora_type"], "union");
    assert_eq!(asked["preprocessor"], "none");
    [still, video]
}

/// Nothing on this machine takes a Character or a Control Map, and a Node says
/// that rather than do without.
fn offline(film: &mut Film<'_>, graph: &Graph, controlled: [NodeId; 2]) {
    step("offline: no Endpoint takes a Character or a map, and each says why");
    let reach = Reach::Offline;
    let paper = film.shot;
    set_policy(film, RoutingPolicy { reach, ..economy() });
    for node in controlled {
        film.send(Command::PinEndpoint {
            project: film.project,
            owner: film.shot.into(),
            node,
            endpoint: None,
        });
    }
    let nodes = [graph.still, graph.video];
    for (shot, nodes) in [(graph.shot, nodes), (paper, controlled)] {
        film.turn_to(shot);
        let errors = compile(film).expect_err("nothing here can make it");
        let reasons = errors.iter().filter_map(|error| match error {
            CompileError::NoEligibleEndpoint { node, rejected, .. } => Some((*node, rejected)),
            _ => None,
        });
        let reasons: Vec<_> = reasons.collect();
        let named: Vec<_> = reasons.iter().map(|(node, _)| *node).collect();
        assert_eq!(named, nodes, "{errors:?}");
        for (_, rejected) in reasons {
            let away = RejectionReason::OutOfReach { reach };
            let mut local = 0;
            for rejected in rejected {
                let is_theirs = matches!(
                    rejected.reason,
                    RejectionReason::LimitUnmet {
                        unmet: LimitUnmet::Characters { .. }
                            | LimitUnmet::Control { .. }
                            | LimitUnmet::Controls { .. }
                    }
                );
                assert!(is_theirs || rejected.reason == away, "{rejected:?}");
                local += usize::from(is_theirs);
            }
            assert!(local > 0, "something here makes pictures without them");
        }
    }
}
