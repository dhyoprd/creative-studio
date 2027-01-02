//! The M6 acceptance scenario (ticket #347): two Shots share a Location, a Set is
//! rendered and steers what is made, and what is made in 3D gets into a Set. It comes
//! after M5's steps (`m5_scenario`), on the project that they leave behind, and like
//! them is written once for both transports. fal is a server on this machine, which the
//! real adapter talks to.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::json;
use studio_core::api::{Command, Event, Reply, RunOutcome};
use studio_core::{
    AssetId, Camera, CameraTimes, ClipSource, CompileError, Error, FOCAL_LENGTH_PARAM, KIND_PARAM,
    LimitUnmet, Location, MediaSpec, Millionths, NodeId, ParamValue, PixelFormat, PortRef,
    Rational, Reach, RejectionReason, ResolvedSet, RoutingPolicy, RoutingPreset, RunAcceptance,
    RunNeed, SUBJECT_DISTANCE_PARAM, SceneId, SetHolder, SetItemId, SetPieceChange, ShotId,
    SideView, SimpleShape, ThreeDKind, TrackId, Transform, Usd,
};
use studio_ml::loopback::{Body, Loopback, Recording};
use studio_ml::weights::fixtures;

use super::faces::still_of;
use super::fal::{
    BETTER_ANIMATION_ENDPOINT, CONTROLLED_ENDPOINT, NAMED_VIEWS_ENDPOINT, RESTYLE_ENDPOINT,
    SPLAT_ENDPOINT, copies, fetched_from, picture, recordings, upload_of_a_video, uploads,
};
use super::film::Film;
use super::harbour::{metres, move_to, placed, resolved, scene, shape};
use super::jobs::decode;
use super::m3_scenario::{
    self, Heard, Setup, Stage, assert_reached, at_720p, compile, compiled, economy, endpoint_of,
    finish, new_shot, on_fal, received, seconds, set_policy, text,
};
use super::m4_scenario::{
    agree_and_run, answer, asked_of, nothing_is_made_again, reopened, why_not,
};
use super::m5_scenario::{a_clone_is_made, in_the_cloud, place, span};
use super::secrecy::with_account;
use super::shot::submitted;
use super::sounds::source;

const LIT: &str = "A lamp room at night";
const SEEN: &str = "The lamp room, where nobody is";

/// What Seed3D calls the three pictures that it gets here.
const VIEWS: [&str; 3] = ["image_url", "left_image_url", "back_image_url"];

/// Stands in for fal, and for ElevenLabs when it is asked whose key it has.
pub struct Vendor {
    pub server: Loopback,
    /// Where fal puts the images that are uploaded, one after another.
    images: Vec<String>,
    /// Where it puts the video.
    map: String,
    /// Where it has the still of [`LIT`].
    first: String,
}

/// Each Endpoint answers the same whatever it is asked. What that was is looked at
/// afterwards.
pub fn vendor() -> Vendor {
    let animated = "fal/picture_animated";
    let made = ["fal/seed3d_mesh_made", "fal/splat_made"];
    let mut jobs = recordings(["fal/still_made", animated, animated, made[0], made[1]]);
    let first = fetched_from(&jobs[0]);
    answer(&mut jobs[0], CONTROLLED_ENDPOINT, Some(&picture()));
    answer(&mut jobs[1], RESTYLE_ENDPOINT, None);
    answer(&mut jobs[2], BETTER_ANIMATION_ENDPOINT, None);
    for job in &mut jobs[3..] {
        whatever_it_is_sent(job, "POST");
    }
    // Edges, three views, and the guide of two Sets.
    let (mut images, links) = uploads(&[1, 2, 3, 4, 5, 6].map(|own| vec![own]));
    whatever_it_is_sent(&mut images, "PUT");
    let (video, map) = upload_of_a_video();
    jobs.extend([images, video, with_account(a_clone_is_made())]);
    Vendor {
        server: Loopback::replay(jobs),
        images: links,
        map,
        first,
    }
}

fn whatever_it_is_sent(recording: &mut Recording, method: &str) {
    for exchange in &mut recording.exchanges {
        if exchange.request.method == method {
            exchange.request.body = Some(Body::Encoded("whatever it is sent".to_owned()));
        }
    }
}

/// Runs the scenario on the engine of `stage`, which must have run M5's.
/// Returns every reply, error and event, for the search for keys.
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
    let files = stage.bundles().join("m6");
    std::fs::create_dir_all(&files).unwrap();

    let mut studio = heard.by(stage.client());
    let mut film = reopened(&mut studio, &bundle);
    what_m5_left(&mut film, &vendor.server);
    let room = a_location(&mut film);
    one_shot_differs(&mut film, &room);
    let steered = a_rendered_set_steers(&mut film, vendor, &room, &files);
    a_piece_moves(&mut film, &room, &steered);
    another_pass(&mut film, vendor, &room, &steered);
    let workshop = made_in_3d(&mut film, vendor, &room, &files);
    let lifted = a_lifted_still(&mut film);
    let asked = consent_to_a_guide(&mut film, vendor);
    offline(&mut film, vendor, &room, &workshop);
    let (before, jobs) = (film.snapshot().project, film.jobs().len());
    let sent = received(&vendor.server, "POST", "").len();
    drop(studio);
    stage.restart(setup);

    let mut studio = heard.by(stage.client());
    let mut film = reopened(&mut studio, &bundle);
    step("the next engine: all of it is there, and nothing paid runs again");
    assert_eq!(film.snapshot().project, before);
    set_policy(&mut film, on_fal());
    for shot in [room.here, room.directed, asked] {
        film.turn_to(shot);
        nothing_is_made_again(&mut film);
    }
    for (shot, policy) in [(workshop.shot, balanced()), (lifted, economy())] {
        film.turn_to(shot);
        set_policy(&mut film, policy);
        film.start(None).expect("there is nothing to agree to");
        assert_eq!(submitted(&succeeded(&mut film)), []);
    }
    assert_eq!(film.jobs().len(), jobs);
    assert_eq!(received(&vendor.server, "POST", "").len(), sent);

    let known = [
        "api.elevenlabs.io",
        "queue.fal.run",
        "rest.fal.ai",
        "v3b.fal.media",
    ];
    assert_reached(&vendor.server, known);
    heard.take()
}

fn step(name: &str) {
    println!("m6 scenario: {name}");
}

/// fal's Endpoints, by what they cost and how good they are.
fn balanced() -> RoutingPolicy {
    RoutingPolicy {
        preset: RoutingPreset::Balanced,
        ..on_fal()
    }
}

/// Every event until the Run is over, which has to succeed.
fn succeeded(film: &mut Film<'_>) -> Vec<Event> {
    let events = finish(film);
    let outcome = match events.last() {
        Some(Event::RunFinished { outcome, .. }) => outcome,
        other => panic!("expected RunFinished, got {other:?}"),
    };
    assert_eq!(*outcome, RunOutcome::Succeeded);
    events
}

/// No Scene has anything in its Location, and what was made is still there.
fn what_m5_left(film: &mut Film<'_>, server: &Loopback) {
    step("the project from before: empty Locations, and a re-run is all hits");
    let storyboard = film.snapshot().project.storyboard;
    assert!(!storyboard.scenes.is_empty());
    for scene in &storyboard.scenes {
        assert_eq!(scene.location, Location::default(), "{}", scene.name);
    }
    for (name, policy) in [
        ("Foghorn", economy()),
        ("Dialogue", in_the_cloud()),
        ("Lighthouse", on_fal()),
        ("Directed", on_fal()),
    ] {
        let mut shots = storyboard.shots();
        film.turn_to(shots.find(|shot| shot.name == name).unwrap().id);
        set_policy(film, policy);
        nothing_is_made_again(film);
    }
    assert_eq!(received(server, "POST", "").len(), 0);
}

/// A Scene with two Shots, and what is in its Location.
struct Room {
    scene: SceneId,
    /// The Shot that is made here, and that of M4, whose video takes its camera and
    /// nothing else of its Set.
    here: ShotId,
    directed: ShotId,
    crate_: SetItemId,
    /// A mesh and a splat that were imported.
    chair: SetItemId,
    bush: SetItemId,
}

fn fixture(name: &str) -> PathBuf {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-3d/tests/fixtures");
    fixtures.join(name)
}

fn at(position: [f64; 3]) -> Transform {
    Transform {
        position: metres(position),
        ..Transform::default()
    }
}

/// Places `asset` in one step.
fn put(
    film: &mut Film<'_>,
    holder: SetHolder,
    asset: AssetId,
    name: &str,
    transform: Transform,
) -> SetItemId {
    placed(film.in_one_step(Command::PlaceSetPiece {
        project: film.project,
        holder,
        asset,
        name: Some(name.to_owned()),
        transform,
    }))
}

/// What there is to see in the Set of `shot`, by name.
fn pieces(film: &mut Film<'_>, shot: ShotId) -> Vec<String> {
    let pieces = resolved(film, shot).set_pieces.into_iter();
    pieces.map(|resolved| resolved.piece.name).collect()
}

fn a_location(film: &mut Film<'_>) -> Room {
    step("a Location: a floor, a crate, a mesh and a splat, for both of its Shots");
    let directed = film.shot;
    new_shot(film, "Lamp room");
    let here = film.shot;
    let scene = scene(film, "Lamp room");
    for shot in [here, directed] {
        move_to(film, shot, Some(scene));
    }
    let floor = shape(film, SimpleShape::Floor);
    let crate_ = shape(film, SimpleShape::Box);
    let chair = film.import(&fixture("chair.glb"));
    let bush = film.import(&fixture("splat.ply"));
    let location = SetHolder::Scene(scene);
    put(film, location, floor, "Floor", at([0.0, 0.0, 0.0]));
    let crate_ = put(film, location, crate_, "Crate", at([0.0, 0.0, 0.0]));
    let chair = put(film, location, chair, "Chair", at([1.2, 0.0, 0.0]));
    let bush = put(film, location, bush, "Bush", at([-1.2, 0.5, 0.0]));
    for shot in [here, directed] {
        assert_eq!(pieces(film, shot), ["Floor", "Crate", "Chair", "Bush"]);
    }
    Room {
        scene,
        here,
        directed,
        crate_,
        chair,
        bush,
    }
}

fn one_shot_differs(film: &mut Film<'_>, room: &Room) {
    step("one Shot hides a piece and has another elsewhere, and the other doesn't");
    let project = film.project;
    let both = |film: &mut Film<'_>| [room.here, room.directed].map(|shot| resolved(film, shot));
    let before = both(film);
    film.in_one_step(Command::HideSetItem {
        project,
        shot: room.here,
        item: room.chair,
    });
    film.in_one_step(Command::UpdateSetPieceInShot {
        project,
        shot: room.here,
        item: room.bush,
        change: SetPieceChange {
            position: Some(metres([-1.5, 0.5, -0.5])),
            ..SetPieceChange::default()
        },
    });
    let after = both(film);
    assert_eq!(after[1], before[1], "the other Shot doesn't notice");
    assert_eq!(pieces(film, room.here), ["Floor", "Crate", "Bush"]);
    let bush = |set: &ResolvedSet| {
        let mut pieces = set.set_pieces.iter();
        let bush = pieces.find(|resolved| resolved.piece.name == "Bush");
        bush.unwrap().piece.transform.position
    };
    assert_eq!(bush(&after[0]), metres([-1.5, 0.5, -0.5]));

    for _ in 0..2 {
        film.send(Command::Undo { project });
    }
    assert_eq!(both(film), before);
    for _ in 0..2 {
        film.send(Command::Redo { project });
    }
    assert_eq!(both(film), after);
}

/// The Nodes of a Shot whose Set is rendered.
struct Steered {
    render: NodeId,
    still: NodeId,
    edges: NodeId,
    first: NodeId,
    video: NodeId,
}

fn a_rendered_set_steers(
    film: &mut Film<'_>,
    vendor: &Vendor,
    room: &Room,
    files: &Path,
) -> Steered {
    step("the Set is rendered: its edges make a first image, and its depth a video");
    film.turn_to(room.here);
    let set = film.add("set_source", []);
    let render = film.add("render_set", [seconds(1)]);
    let still = film.add("render_set_still", []);
    let edges = film.add("edges", []);
    let prompt = film.add("prompt", [text(LIT)]);
    let first = film.add("text_to_image", []);
    let video = film.add("image_to_video", [seconds(1), at_720p()]);
    for (from, to) in [
        ((set, "set"), (render, "set")),
        ((set, "set"), (still, "set")),
        ((still, "guide"), (edges, "media")),
        ((prompt, "text"), (first, "prompt")),
        ((edges, "edges"), (first, "edges")),
        ((prompt, "text"), (video, "prompt")),
        ((first, "image"), (video, "first_image")),
        ((render, "depth"), (video, "depth")),
    ] {
        film.connect(from, to);
    }
    film.set_output(video);
    assert_eq!(endpoint_of(&compiled(film, first)), CONTROLLED_ENDPOINT);
    assert_eq!(endpoint_of(&compiled(film, video)), RESTYLE_ENDPOINT);

    let (needs, events, _) = agree_and_run(film);

    assert_eq!(needs, [], "both Endpoints had leave to get media before");
    assert_eq!(submitted(&events), [first, video]);
    let asked = asked_of(&vendor.server, CONTROLLED_ENDPOINT);
    assert_eq!(asked["image_url"], vendor.images[0]);
    assert_eq!(asked["preprocess"], "none", "they are edges already");
    let asked = asked_of(&vendor.server, RESTYLE_ENDPOINT);
    assert_eq!(asked["video_url"], vendor.map);
    assert_eq!(asked["image_url"], vendor.first);

    let [sent] = &copies(&vendor.server)[..] else {
        panic!("expected one video");
    };
    let file = files.join("depth.webm");
    std::fs::write(&file, sent).unwrap();
    let (spec, frames) = decode(&file, PixelFormat::Rgb8);
    let MediaSpec::Video(spec) = spec else {
        panic!("expected a video, got {spec:?}");
    };
    // The primary Format's shape at 720p, for a second.
    assert_eq!((spec.width, spec.height), (1280, 720));
    assert_eq!(spec.frame_rate, Rational::whole(24));
    assert!((24..=25).contains(&frames.len()), "{}", frames.len());
    let [darkest, lightest] = [Iterator::min, Iterator::max].map(|end| {
        let greys: Box<dyn Iterator<Item = u8>> = Box::new(frames[0].data.iter().copied());
        end(greys).unwrap()
    });
    assert!(darkest < 10 && lightest > 200, "{darkest} to {lightest}");
    Steered {
        render,
        still,
        edges,
        first,
        video,
    }
}

/// The Nodes of the Shot that aren't cached.
fn missed(film: &mut Film<'_>) -> BTreeSet<NodeId> {
    let (dag, reuse) = compile(film).unwrap();
    let nodes = dag.nodes.iter().map(|node| node.id);
    nodes.filter(|node| !reuse.cached.contains(node)).collect()
}

fn a_piece_moves(film: &mut Film<'_>, room: &Room, steered: &Steered) {
    step("a piece of the Location moves: what shows it misses, and a camera doesn't");
    let project = film.project;
    film.in_one_step(Command::UpdateSetPiece {
        project,
        item: room.crate_,
        change: SetPieceChange {
            position: Some(metres([0.3, 0.0, 0.0])),
            ..SetPieceChange::default()
        },
    });
    film.turn_to(room.here);
    let all = [
        steered.render,
        steered.still,
        steered.edges,
        steered.first,
        steered.video,
    ];
    assert!(missed(film).is_superset(&all.into()));
    film.turn_to(room.directed);
    let (dag, reuse) = compile(film).unwrap();
    let paid = dag.nodes.iter().filter(|node| node.endpoint.is_some());
    let paid = Vec::from_iter(paid.map(|node| node.id));
    assert_eq!(paid.len(), 2, "a still and a video");
    assert!(paid.iter().all(|node| reuse.cached.contains(node)));
    film.send(Command::Undo { project });
    film.turn_to(room.here);
    assert!(missed(film).is_disjoint(&all.into()));
}

fn another_pass(film: &mut Film<'_>, vendor: &Vendor, room: &Room, steered: &Steered) {
    step("all passes of the same Node, as a Take: the paid video is still a hit");
    let (project, asked) = (film.project, received(&vendor.server, "POST", "").len());
    film.set_output(steered.render);
    let (_, reuse) = compile(film).unwrap();
    assert!(reuse.cached.contains(&steered.video));
    let (needs, events, _) = agree_and_run(film);
    assert_eq!((needs, submitted(&events)), (vec![], vec![]));
    assert_eq!(received(&vendor.server, "POST", "").len(), asked);

    step("its guide alone is a Take, and goes on the Timeline");
    film.set_only_output(steered.render);
    let (_, _, take) = agree_and_run(film);
    let ports = take.outputs.iter().map(|output| output.node);
    assert_eq!(Vec::from_iter(ports), [steered.render; 4]);
    let snapshot = film.snapshot().project;
    let guide = snapshot.asset(take.outputs[0].asset).unwrap();
    let MediaSpec::Video(spec) = &guide.spec else {
        panic!("expected a video, got {:?}", guide.spec);
    };
    let format = snapshot.primary_format;
    assert_eq!((spec.width, spec.height), (format.width(), format.height()));
    let track = picture_track(film);
    let source = ClipSource::following(room.here);
    let clip = place(film, track, source.clone(), Rational::whole(20), span(0, 1));
    let timeline = film.snapshot().project.timeline;
    assert_eq!(timeline.clip(clip).unwrap().1.source, source);
    film.send(Command::Undo { project });
    film.send(Command::Redo { project });
    assert_eq!(film.snapshot().project.timeline, timeline);
}

fn picture_track(film: &mut Film<'_>) -> TrackId {
    let tracks = film.snapshot().project.timeline.tracks;
    let mut pictures = tracks.iter().filter(|track| !track.kind.is_audio());
    pictures.next().expect("M3 added one").id
}

/// The Shot in which a mesh and a splat are made.
struct Workshop {
    shot: ShotId,
    mesh: NodeId,
    splat: NodeId,
}

fn keep(film: &mut Film<'_>, node: NodeId, port: &str, name: &str) -> AssetId {
    let kept = film.in_one_step(Command::KeepAsAsset {
        project: film.project,
        owner: film.owner,
        output: PortRef::new(node, port),
        name: Some(name.to_owned()),
    });
    match kept {
        Reply::AssetKept { asset, .. } => asset,
        other => panic!("expected AssetKept, got {other:?}"),
    }
}

fn made_in_3d(film: &mut Film<'_>, vendor: &Vendor, room: &Room, files: &Path) -> Workshop {
    step("a mesh from three views and a splat from one, once the cost is accepted");
    let policy = RoutingPolicy {
        confirm_threshold: Usd::from_cents(55),
        ..balanced()
    };
    set_policy(film, policy);
    new_shot(film, "Workshop");
    let views =
        [300, 310, 320].map(|side| still_of(files, &format!("seen-{side}"), (side, side), &[]));
    let seen = views.each_ref().map(|file| source(film, file));
    let mesh = film.add("image_to_3d", []);
    let sides = [SideView::Left.input(), SideView::Back.input()];
    for (from, port) in seen.into_iter().zip(["front"].into_iter().chain(sides)) {
        film.connect((from, "media"), (mesh, port));
    }
    let kind = ParamValue::ThreeDKind(ThreeDKind::Splat);
    let splat = film.add("image_to_3d", [(KIND_PARAM, kind)]);
    film.connect((seen[0], "media"), (splat, "front"));

    for (node, chosen, other) in [
        (mesh, NAMED_VIEWS_ENDPOINT, SPLAT_ENDPOINT),
        (splat, SPLAT_ENDPOINT, NAMED_VIEWS_ENDPOINT),
    ] {
        let node = compiled(film, node);
        assert_eq!(endpoint_of(&node), chosen);
        let why = why_not(&node, other);
        assert!(
            matches!(
                why,
                RejectionReason::LimitUnmet {
                    unmet: LimitUnmet::ThreeDKind { .. }
                }
            ),
            "{why}"
        );
        assert!(node.rejected.len() >= 3, "{:?}", node.rejected);
    }

    let refused = film.start(None).expect_err("it costs more than that");
    let Error::AcceptanceRequired { new_cost, needs } = refused else {
        panic!("expected AcceptanceRequired, got {refused:?}");
    };
    assert_eq!(new_cost.usd, Usd::from_nanos(604_000_000));
    let consents = needs
        .iter()
        .filter(|need| matches!(need, RunNeed::MediaConsent { .. }));
    assert_eq!(consents.count(), 2, "{needs:?}");
    assert!(
        needs
            .iter()
            .any(|need| matches!(need, RunNeed::Cost { .. }))
    );
    let agreed = RunAcceptance {
        max_cost_usd: Some(new_cost.usd),
        items: needs,
    };
    film.start(Some(agreed)).expect("all of it was agreed");
    let made = BTreeSet::from_iter(submitted(&succeeded(film)));
    assert_eq!(made, [mesh, splat].into());

    // Each picture is where the view that it shows belongs.
    let uploaded = received(&vendor.server, "PUT", "picture");
    let link = |file: &PathBuf| {
        let bytes = std::fs::read(file).unwrap();
        let upload = uploaded.iter().find(|upload| upload.body == bytes);
        let url = upload.expect("it was uploaded").url.as_str();
        url.split('?').next().unwrap().to_owned()
    };
    let links = views.each_ref().map(link);
    let asked = asked_of(&vendor.server, NAMED_VIEWS_ENDPOINT);
    for (field, link) in VIEWS.into_iter().zip(&links) {
        assert_eq!(asked[field], json!(link), "{field}");
    }
    assert_eq!(asked.get("right_image_url"), None);
    let asked = asked_of(&vendor.server, SPLAT_ENDPOINT);
    assert_eq!(asked["image_url"], json!(links[0]));

    step("both are kept and placed, and another roll leaves the Set as it is");
    let directed = SetHolder::Shot(room.directed);
    for (node, name, x) in [(mesh, "Lamp", 2.0), (splat, "Fern", -2.0)] {
        let asset = keep(film, node, "media", name);
        put(film, directed, asset, name, at([x, 0.0, -1.0]));
    }
    let set = resolved(film, room.directed);
    assert_eq!(set.set_pieces.len(), 6);
    film.send(Command::Reroll {
        project: film.project,
        owner: film.owner,
        node: mesh,
    });
    film.start(None).expect("it was agreed to before");
    assert_eq!(submitted(&succeeded(film)), [mesh]);
    assert_eq!(resolved(film, room.directed), set);
    let workshop = film.shot;
    Workshop {
        shot: workshop,
        mesh,
        splat,
    }
}

/// Where the camera of the Shot is when it starts.
fn camera(film: &mut Film<'_>) -> Camera {
    let sampled = film.send(Command::SampleCamera {
        project: film.project,
        shot: film.shot,
        times: CameraTimes::At(vec![Rational::ZERO]),
    });
    match sampled {
        Reply::CameraSamples { samples } => samples[0].camera,
        other => panic!("expected CameraSamples, got {other:?}"),
    }
}

/// A Shot whose Set has only a still in it, lifted by the depth that this machine
/// finds.
fn a_lifted_still(film: &mut Film<'_>) -> ShotId {
    step("a still is lifted into a mesh, and is there again where the camera is");
    set_policy(film, economy());
    new_shot(film, "Lifted");
    let image = source(film, &picture());
    let depth = film.add("depth_map", []);
    let mesh = film.add("depth_to_mesh", []);
    film.connect((image, "media"), (depth, "media"));
    film.connect((image, "media"), (mesh, "image"));
    film.connect((depth, "depth"), (mesh, "depth"));
    film.pin(depth, fixtures::DEPTH);
    let params = compiled(film, mesh).params;
    for (name, number) in [(FOCAL_LENGTH_PARAM, 35), (SUBJECT_DISTANCE_PARAM, 4)] {
        let number = ParamValue::Number(Millionths::whole(number));
        assert_eq!(params[name], number, "{name}");
    }
    film.start(None).expect("there is nothing to agree to");
    succeeded(film);

    let asset = keep(film, mesh, "media", "Lifted");
    let camera = camera(film);
    let transform = Transform {
        position: camera.position,
        rotation: camera.rotation,
        ..Transform::default()
    };
    put(film, SetHolder::Shot(film.shot), asset, "Lifted", transform);
    let set = film.add("set_source", []);
    let still = film.add("render_set_still", []);
    film.connect((set, "set"), (still, "set"));
    film.set_output(still);
    let (_, _, take) = agree_and_run(film);
    let located = film.send(Command::LocateAsset {
        project: film.project,
        asset: take.outputs[0].asset,
    });
    let Reply::AssetLocated { file, .. } = located else {
        panic!("expected AssetLocated, got {located:?}");
    };
    let off = how_far_off(&file, &camera);
    assert!(off < 8.0, "{off} of 255 on average");
    film.shot
}

/// How far the guide in `file` is from the picture that it shows, on average. Each of
/// its pixels is held against all that it covers of the picture.
fn how_far_off(file: &Path, camera: &Camera) -> f64 {
    let (_, guide) = decode(file, PixelFormat::Rgb8);
    let (_, whole) = decode(&picture(), PixelFormat::Rgb8);
    let (guide, whole) = (&guide[0], &whole[0]);
    let format = |width, height| studio_core::Format::new(width, height).unwrap();
    // How much of the sensor each of them takes up, in millimetres.
    let seen = camera.framed(format(guide.width, guide.height));
    let filled = camera.framed(format(whole.width, whole.height));
    let sides = [(guide.width, whole.width), (guide.height, whole.height)];
    // Which pixels of the picture are behind pixel `at` of the guide along `axis`.
    let behind = |axis: usize, at: u32| {
        let (size, of) = sides[axis];
        let edge = |at: u32| {
            let on_sensor = (f64::from(at) / f64::from(size) - 0.5) * seen[axis];
            (on_sensor / filled[axis] + 0.5) * f64::from(of)
        };
        let (from, to) = (edge(at).round(), edge(at + 1).round());
        (from >= 0.0 && to <= f64::from(of)).then_some(from as usize..to as usize)
    };
    let (mut off, mut count) = (0.0, 0);
    for y in 0..guide.height {
        for x in 0..guide.width {
            let (Some(columns), Some(rows)) = (behind(0, x), behind(1, y)) else {
                continue;
            };
            for channel in 0..3 {
                let pixels = rows.clone().flat_map(|row| {
                    let row = row * whole.width as usize;
                    columns
                        .clone()
                        .map(move |column| (row + column) * 3 + channel)
                });
                let pixels = Vec::from_iter(pixels.map(|at| f64::from(whole.data[at])));
                let average = pixels.iter().sum::<f64>() / pixels.len() as f64;
                let at = (y * guide.width + x) as usize * 3 + channel;
                off += (f64::from(guide.data[at]) - average).abs();
                count += 1;
            }
        }
    }
    assert!(count > 20_000, "most of it is to be seen: {count}");
    off / f64::from(count)
}

/// A video that starts from the guide of a Set. Returns its Shot.
fn consent_to_a_guide(film: &mut Film<'_>, vendor: &Vendor) -> ShotId {
    step("what shows simple shapes goes to fal unasked, and an imported mesh doesn't");
    set_policy(film, on_fal());
    new_shot(film, "Guided");
    let here = SetHolder::Shot(film.shot);
    let ball = shape(film, SimpleShape::Ball);
    put(film, here, ball, "Ball", at([0.0, 0.0, 0.0]));
    let set = film.add("set_source", []);
    let still = film.add("render_set_still", []);
    let prompt = film.add("prompt", [text(SEEN)]);
    let video = film.add("image_to_video", [seconds(4)]);
    film.connect((set, "set"), (still, "set"));
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((still, "guide"), (video, "first_image"));
    film.pin(video, BETTER_ANIMATION_ENDPOINT);
    film.set_output(video);
    let (needs, ..) = agree_and_run(film);
    assert_eq!(needs, []);

    let chair = film.import(&fixture("chair.glb"));
    put(film, here, chair, "Chair", at([1.0, 0.0, 0.0]));
    let (needs, ..) = agree_and_run(film);
    let [RunNeed::MediaConsent { endpoint, .. }] = &needs[..] else {
        panic!("expected to be asked about media, got {needs:?}");
    };
    assert_eq!(endpoint.0, BETTER_ANIMATION_ENDPOINT);
    let url = format!("queue.fal.run/{BETTER_ANIMATION_ENDPOINT}");
    assert_eq!(received(&vendor.server, "POST", &url).len(), 2);

    film.send(Command::Reroll {
        project: film.project,
        owner: film.owner,
        node: video,
    });
    let (needs, ..) = agree_and_run(film);
    assert_eq!(needs, [], "it is asked once");
    film.shot
}

fn offline(film: &mut Film<'_>, vendor: &Vendor, room: &Room, workshop: &Workshop) {
    step("offline: nothing is made in 3D, which says why, and a Set is still rendered");
    let reach = Reach::Offline;
    set_policy(film, RoutingPolicy { reach, ..economy() });
    let asked = vendor.server.requests().len();
    film.turn_to(workshop.shot);
    let errors = compile(film).expect_err("nothing here makes it");
    let nodes = Vec::from_iter(errors.iter().map(|error| {
        let CompileError::NoEligibleEndpoint { node, rejected, .. } = error else {
            panic!("expected no Endpoint, got {error:?}");
        };
        let away = RejectionReason::OutOfReach { reach };
        assert!(rejected.iter().any(|rejected| rejected.reason == away));
        *node
    }));
    assert_eq!(nodes, [workshop.mesh, workshop.splat]);

    // Another Shot of the same Scene.
    new_shot(film, "Blocked out");
    let shot = film.shot;
    move_to(film, shot, Some(room.scene));
    assert_eq!(pieces(film, shot), ["Floor", "Crate", "Chair", "Bush"]);
    let set = film.add("set_source", []);
    let render = film.add("render_set", [seconds(1)]);
    film.connect((set, "set"), (render, "set"));
    film.set_output(render);
    let (needs, events, take) = agree_and_run(film);
    assert_eq!((needs, submitted(&events)), (vec![], vec![]));
    assert_eq!(take.outputs.len(), 4, "every pass");
    assert_eq!(vendor.server.requests().len(), asked, "nobody was asked");
}
