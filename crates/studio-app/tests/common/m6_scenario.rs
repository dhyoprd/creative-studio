//! The M6 acceptance scenario (ticket #347): two Shots share a Location, a Set is
//! rendered and steers what is made, and what is made in 3D gets into a Set. It comes
//! after M5's steps (`m5_scenario`), on the project that they leave behind, and like
//! them is written once for both transports. fal is a server on this machine, which the
//! real adapter talks to.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::json;
use studio_core::api::{Command, Reply};
use studio_core::{
    AssetId, Camera, CameraTimes, ClipSource, ColorMeta, ColorRange, CompileError, Error,
    FOCAL_LENGTH_PARAM, Frame, KIND_PARAM, LimitUnmet, Location, MediaSpec, MediaWriter,
    Millionths, NodeId, ParamValue, PixelFormat, Rational, Reach, RejectionReason, ResolvedSet,
    RoutingPolicy, RoutingPreset, RunAcceptance, RunNeed, SUBJECT_DISTANCE_PARAM, SceneId,
    SetHolder, SetItemId, SetPieceChange, ShotId, SideView, SimpleShape, ThreeDKind, TrackId,
    Transform, Usd, YuvMatrix,
};
use studio_media::Writer;
use studio_ml::loopback::{Body, Fault, Loopback, Recording, Reply as Answer};
use studio_ml::weights::fixtures;

use super::faces::still_of;
use super::fal::{
    BETTER_ANIMATION_ENDPOINT, CONTROLLED_ENDPOINT, LISTED_VIEWS_ENDPOINT, MESH_ENDPOINT,
    NAMED_VIEWS_ENDPOINT, RESTYLE_ENDPOINT, SIZED_MESH_ENDPOINT, SPLAT_ENDPOINT, copies,
    fetched_from, picture, recordings, upload_of_a_video, uploads,
};
use super::film::Film;
use super::harbour::{metres, move_to, placed, placing_at, resolved, scene, shape};
use super::jobs::decode;
use super::m3_scenario::{
    self, Heard, Setup, Stage, assert_reached, at_720p, compile, compiled, economy, endpoint_of,
    new_shot, on_fal, received, seconds, set_policy, text,
};
use super::m4_scenario::{
    agree_and_run, answer, asked_of, nothing_is_made_again, reopened, succeeded,
};
use super::m5_scenario::{a_clone_is_made, export, in_the_cloud, place, span};
use super::secrecy::with_account;
use super::shot::submitted;
use super::sounds::source;

const LIT: &str = "A lamp room at night";
const SEEN: &str = "The lamp room, where nobody is";

/// What Seed3D calls the three pictures that it gets here.
const VIEWS: [&str; 3] = ["image_url", "left_image_url", "back_image_url"];

/// Stands in for fal, and for ElevenLabs when it is asked whose key it has.
pub struct StandIn {
    pub server: Loopback,
    /// Where fal puts the images that are uploaded, one after another.
    images: Vec<String>,
    /// Where it puts the video.
    map: String,
    /// Where it has the still of [`LIT`].
    first: String,
    /// Where it has the mesh that Seed3D makes.
    mesh: String,
}

/// Each Endpoint answers the same whatever it is asked. What that was is looked at
/// afterwards.
pub fn stand_in() -> StandIn {
    let animated = "fal/picture_animated";
    let made = ["fal/seed3d_mesh_made", "fal/splat_made"];
    let mut jobs = recordings(["fal/still_made", animated, animated, made[0], made[1]]);
    let first = fetched_from(&jobs[0]);
    let mesh = fetched_from(&jobs[3]);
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
    StandIn {
        server: Loopback::replay(jobs),
        images: links,
        map,
        first,
        mesh,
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
pub fn run(stage: &mut dyn Stage, fal: &StandIn) -> String {
    let heard = Heard::default();
    let setup = Setup {
        vendor: fal.server.port(),
        z_image: true,
        faces: true,
    };
    stage.restart(setup);
    let bundle = m3_scenario::bundle(stage);
    let files = stage.bundles().join("m6");
    std::fs::create_dir_all(&files).unwrap();

    let mut studio = heard.by(stage.client());
    let mut film = reopened(&mut studio, &bundle);
    what_m5_left(&mut film, &fal.server);
    let room = a_location(&mut film);
    one_shot_differs(&mut film, &room);
    let steered = a_rendered_set_steers(&mut film, fal, &room, &files);
    a_piece_moves(&mut film, &room, &steered);
    another_pass(&mut film, fal, &room, &steered, &files);
    let workshop = made_in_3d(&mut film, fal, &files);
    kept_and_placed(&mut film, fal, &room, &workshop);
    let lifted = a_lifted_still(&mut film, &files);
    let asked = consent_to_a_guide(&mut film, fal);
    offline(&mut film, fal, &room, &workshop);
    let (before, jobs) = (film.snapshot().project, film.jobs().len());
    let sent = received(&fal.server, "POST", "").len();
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
    assert_eq!(received(&fal.server, "POST", "").len(), sent);

    let known = [
        "api.elevenlabs.io",
        "queue.fal.run",
        "rest.fal.ai",
        "v3b.fal.media",
    ];
    assert_reached(&fal.server, known);
    heard.take()
}

/// How far the encoder takes a guide from itself, of 255 on average, when an Export
/// codes it once more.
const GUIDE_CODED_TWICE: f64 = 4.0;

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

fn standing_at(position: [f64; 3]) -> Transform {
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
    let place = placing_at(film, holder, asset, name, transform);
    placed(film.in_one_step(place))
}

/// What there is to see in the Set of `shot`, by name.
fn pieces(film: &mut Film<'_>, shot: ShotId) -> Vec<String> {
    let pieces = resolved(film, shot).set_pieces.into_iter();
    pieces.map(|resolved| resolved.piece.name).collect()
}

/// Two Shots in one Scene, whose Location has one thing of each kind in it.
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
    put(film, location, floor, "Floor", standing_at([0.0, 0.0, 0.0]));
    let crate_ = put(
        film,
        location,
        crate_,
        "Crate",
        standing_at([0.0, 0.0, 0.0]),
    );
    let chair = put(film, location, chair, "Chair", standing_at([1.2, 0.0, 0.0]));
    let bush = put(film, location, bush, "Bush", standing_at([-1.2, 0.5, 0.0]));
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

/// `room.here` is without the chair then, and has the bush elsewhere.
fn one_shot_differs(film: &mut Film<'_>, room: &Room) {
    step("one Shot hides a Set Piece and has another elsewhere, and the other doesn't");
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

/// Adds the Nodes of `room.here` and runs them. All of them are cached from then on.
fn a_rendered_set_steers(film: &mut Film<'_>, fal: &StandIn, room: &Room, files: &Path) -> Steered {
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
    let asked = asked_of(&fal.server, CONTROLLED_ENDPOINT);
    assert_eq!(asked["image_url"], fal.images[0]);
    let drawn = film.keep(edges, "edges", "Edges").id;
    let drawn = std::fs::read(film.file_of(drawn)).unwrap();
    let uploaded = received(&fal.server, "PUT", "picture0");
    assert!(uploaded[0].body == drawn, "what fal has there is the edges");
    assert_eq!(asked["preprocess"], "none", "they are edges already");
    let asked = asked_of(&fal.server, RESTYLE_ENDPOINT);
    assert_eq!(asked["video_url"], fal.map);
    assert_eq!(asked["image_url"], fal.first);

    let [sent] = &copies(&fal.server)[..] else {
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
    let depth = &frames[0];
    for pixel in depth.data.chunks(3) {
        let [least, most] = [pixel.iter().min(), pixel.iter().max()].map(Option::unwrap);
        assert!(most - least < 12, "a depth map is grey: {pixel:?}");
    }
    let at = |x: u32, y: u32| {
        let pixel = (y * depth.height / 100 * depth.width + x * depth.width / 100) as usize;
        depth.data[pixel * 3]
    };
    // The floor before the crate, the crate, the floor beside it, and nothing.
    let nearer = [at(50, 97), at(50, 30), at(25, 30), at(5, 5)];
    assert!(nearer.is_sorted_by(|a, b| *a > b + 30), "{nearer:?}");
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

/// Everything is as it was afterwards.
fn a_piece_moves(film: &mut Film<'_>, room: &Room, steered: &Steered) {
    step("a Set Piece of the Location moves: what shows it misses, and a camera doesn't");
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

/// `room.here` has only its rendered Set for an output then.
fn another_pass(film: &mut Film<'_>, fal: &StandIn, room: &Room, steered: &Steered, files: &Path) {
    step("all passes of the same Node, as a Take: the paid video is still a hit");
    let (project, asked) = (film.project, received(&fal.server, "POST", "").len());
    film.set_output(steered.render);
    let (_, reuse) = compile(film).unwrap();
    assert!(reuse.cached.contains(&steered.video));
    let (needs, events, _) = agree_and_run(film);
    assert_eq!((needs, submitted(&events)), (vec![], vec![]));
    assert_eq!(received(&fal.server, "POST", "").len(), asked);

    step("the Set alone makes a Take, whose guide goes on the Timeline");
    film.set_only_output(steered.render);
    let (_, _, take) = agree_and_run(film);
    let nodes = take.outputs.iter().map(|output| output.node);
    assert_eq!(Vec::from_iter(nodes), [steered.render; 4], "every pass");
    let guide = film.keep(steered.render, "guide", "Guide");
    let shown = film.snapshot().project;
    assert_eq!(
        shown.asset(take.outputs[0].asset).unwrap().media(),
        guide.media()
    );
    let MediaSpec::Video(spec) = &guide.spec else {
        panic!("expected a video, got {:?}", guide.spec);
    };
    let format = shown.primary_format;
    assert_eq!((spec.width, spec.height), (format.width(), format.height()));

    let track = picture_track(film);
    let source = ClipSource::following(room.here);
    place(film, track, source, Rational::whole(20), span(0, 1));
    let timeline = film.snapshot().project.timeline;
    film.send(Command::Undo { project });
    film.send(Command::Redo { project });
    assert_eq!(film.snapshot().project.timeline, timeline);
    let file = files.join("guide.webm");
    export(film, &file, Some(span(20, 21)));
    let (_, filmed) = decode(&film.file_of(guide.id), PixelFormat::Rgb8);
    let (_, exported) = decode(&file, PixelFormat::Rgb8);
    assert_eq!(exported.len(), 24);
    for (exported, filmed) in exported.iter().zip(&filmed) {
        let off = apart(&exported.data, &filmed.data);
        assert!(off < GUIDE_CODED_TWICE, "{off} of 255 on average");
    }
}

/// How far the bytes of two pictures are apart, on average.
fn apart(some: &[u8], others: &[u8]) -> f64 {
    assert_eq!(some.len(), others.len());
    let pairs = some.iter().zip(others);
    let off: u64 = pairs.map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
    off as f64 / some.len() as f64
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

/// Makes both in a Shot of their own, for more than is spent unasked.
fn made_in_3d(film: &mut Film<'_>, fal: &StandIn, files: &Path) -> Workshop {
    step("a mesh from three views and a splat from one, once the cost is accepted");
    let policy = RoutingPolicy {
        // Less than both cost, and more than the mesh that is rolled again.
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

    // Rodin could make the mesh too. No other Endpoint is fit for either.
    let the_front_alone = LimitUnmet::Views {
        refused: vec![SideView::Left, SideView::Back],
        taken: Vec::new(),
    };
    let only = |asked, offered| LimitUnmet::ThreeDKind {
        asked,
        offered: vec![offered],
    };
    let only_splats = only(ThreeDKind::Mesh, ThreeDKind::Splat);
    let only_meshes = only(ThreeDKind::Splat, ThreeDKind::Mesh);
    let ruled_out_for_the_mesh = vec![
        (MESH_ENDPOINT, the_front_alone.clone()),
        (SIZED_MESH_ENDPOINT, the_front_alone),
        (SPLAT_ENDPOINT, only_splats),
    ];
    let makers_of_meshes = [
        NAMED_VIEWS_ENDPOINT,
        LISTED_VIEWS_ENDPOINT,
        MESH_ENDPOINT,
        SIZED_MESH_ENDPOINT,
    ];
    let ruled_out_for_the_splat = makers_of_meshes.map(|it| (it, only_meshes.clone()));
    for (node, chosen, ruled_out) in [
        (mesh, NAMED_VIEWS_ENDPOINT, ruled_out_for_the_mesh),
        (splat, SPLAT_ENDPOINT, ruled_out_for_the_splat.to_vec()),
    ] {
        let node = compiled(film, node);
        assert_eq!(endpoint_of(&node), chosen);
        let why = node.rejected.iter().map(|rejected| match &rejected.reason {
            RejectionReason::LimitUnmet { unmet } => (rejected.endpoint.0.as_str(), unmet.clone()),
            other => panic!("{}: {other}", rejected.endpoint),
        });
        assert_eq!(BTreeMap::from_iter(why), ruled_out.into_iter().collect());
    }

    let refused = film.start(None).expect_err("it costs more than that");
    let Error::AcceptanceRequired { new_cost, needs } = refused else {
        panic!("expected AcceptanceRequired, got {refused:?}");
    };
    // $0.504 for the mesh and $0.10 for the splat.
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
    let uploaded = received(&fal.server, "PUT", "picture");
    let link = |file: &PathBuf| {
        let bytes = std::fs::read(file).unwrap();
        let upload = uploaded.iter().find(|upload| upload.body == bytes);
        let url = upload.expect("it was uploaded").url.as_str();
        url.split('?').next().unwrap().to_owned()
    };
    let links = views.each_ref().map(link);
    let asked = asked_of(&fal.server, NAMED_VIEWS_ENDPOINT);
    for (field, link) in VIEWS.into_iter().zip(&links) {
        assert_eq!(asked[field], json!(link), "{field}");
    }
    assert_eq!(asked.get("right_image_url"), None);
    let asked = asked_of(&fal.server, SPLAT_ENDPOINT);
    assert_eq!(asked["image_url"], json!(links[0]));

    Workshop {
        shot: film.shot,
        mesh,
        splat,
    }
}

/// What was made stands in the Set of `room.directed` then, and nowhere else.
fn kept_and_placed(film: &mut Film<'_>, fal: &StandIn, room: &Room, workshop: &Workshop) {
    step("both are kept and placed, and another roll leaves the Set as it is");
    let &Workshop { mesh, splat, .. } = workshop;
    let directed = SetHolder::Shot(room.directed);
    for (node, name, x) in [(mesh, "Lamp", 2.0), (splat, "Fern", -2.0)] {
        let asset = film.keep(node, "media", name).id;
        put(film, directed, asset, name, standing_at([x, 0.0, -1.0]));
    }
    let set = resolved(film, room.directed);
    assert_eq!(set.set_pieces.len(), 6);
    let lamp = set.set_pieces[4].media.blob;

    // Another mesh comes this time.
    let other = Answer {
        status: 200,
        headers: Default::default(),
        body: Body::of(&std::fs::read(fixture("chair.glb")).unwrap()),
    };
    fal.server.script(&fal.mesh, [Fault::Answer(other)]);
    film.send(Command::Reroll {
        project: film.project,
        owner: film.owner,
        node: mesh,
    });
    film.start(None).expect("it was agreed to before");
    assert_eq!(submitted(&succeeded(film)), [mesh]);
    assert_ne!(film.keep(mesh, "media", "Another lamp").media().blob, lamp);
    assert_eq!(resolved(film, room.directed), set);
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
fn a_lifted_still(film: &mut Film<'_>, files: &Path) -> ShotId {
    step("a still is lifted into a mesh, and is there again where the camera is");
    set_policy(film, economy());
    new_shot(film, "Lifted");
    let picture = lopsided(files);
    let image = source(film, &picture);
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

    let asset = film.keep(mesh, "media", "Lifted").id;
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
    let file = film.file_of(take.outputs[0].asset);
    let off = how_far_off(&file, &picture, &camera);
    assert!(off < 3.0, "{off} of 255 on average");
    film.shot
}

/// A picture that is another one when it is mirrored or upside down: redder to the
/// right and greener to the bottom.
fn lopsided(files: &Path) -> PathBuf {
    let (width, height) = (320, 240);
    let shade = |at: u32, of: u32| (at * 255 / (of - 1)) as u8;
    let row = |y| (0..width).flat_map(move |x| [shade(x, width), shade(y, height), 90]);
    let picture = Frame {
        pts: Rational::ZERO,
        width,
        height,
        format: PixelFormat::Rgb8,
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        },
        data: (0..height).flat_map(row).collect(),
    };
    let file = files.join("lopsided.png");
    Writer::new().write_still(&file, &picture).unwrap();
    file
}

/// How far the guide in `file` is from the `picture` that it shows, on average. Each of
/// its pixels is held against all that it covers of the picture.
fn how_far_off(file: &Path, picture: &Path, camera: &Camera) -> f64 {
    let (_, guide) = decode(file, PixelFormat::Rgb8);
    let (_, whole) = decode(picture, PixelFormat::Rgb8);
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
    assert!(count > 90_000, "nearly all of it is to be seen: {count}");
    off / f64::from(count)
}

/// A video that starts from the guide of a Set. Returns its Shot.
fn consent_to_a_guide(film: &mut Film<'_>, fal: &StandIn) -> ShotId {
    step("what shows simple shapes goes to fal unasked, and an imported mesh doesn't");
    set_policy(film, on_fal());
    new_shot(film, "Guided");
    let here = SetHolder::Shot(film.shot);
    let ball = shape(film, SimpleShape::Ball);
    put(film, here, ball, "Ball", standing_at([0.0, 0.0, 0.0]));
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
    put(film, here, chair, "Chair", standing_at([1.0, 0.0, 0.0]));
    let (needs, ..) = agree_and_run(film);
    let [RunNeed::MediaConsent { endpoint, .. }] = &needs[..] else {
        panic!("expected to be asked about media, got {needs:?}");
    };
    assert_eq!(endpoint.0, BETTER_ANIMATION_ENDPOINT);
    let url = format!("queue.fal.run/{BETTER_ANIMATION_ENDPOINT}");
    assert_eq!(received(&fal.server, "POST", &url).len(), 2);

    film.send(Command::Reroll {
        project: film.project,
        owner: film.owner,
        node: video,
    });
    let (needs, ..) = agree_and_run(film);
    assert_eq!(needs, [], "it is asked once");
    film.shot
}

/// Leaves a Shot more in the Scene, and the policy offline.
fn offline(film: &mut Film<'_>, fal: &StandIn, room: &Room, workshop: &Workshop) {
    step("offline: nothing is made in 3D, which says why, and a Set is still rendered");
    let reach = Reach::Offline;
    set_policy(film, RoutingPolicy { reach, ..economy() });
    let asked = fal.server.requests().len();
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
    assert_eq!(fal.server.requests().len(), asked, "nobody was asked");
}
