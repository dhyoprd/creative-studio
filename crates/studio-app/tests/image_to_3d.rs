//! Ticket #344: pictures of a thing become a mesh or a splat, which is kept and
//! placed in a Set, through the Command/Event API against the test Provider. The
//! shape of what that makes says which pictures it was sent, as which views. The
//! main walk runs in process and over JSON-RPC.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::TestRoot;
use common::faces::still_of;
use common::film::Film;
use common::harbour::{placed, placing, resolved};
use common::headless::Headless;
use common::sounds::{compiled, refusals, source};
use common::spoken::{agreeing_to, needs};
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Reply, RunOutcome};
use studio_core::{
    Asset, AssetId, BlobHash, CompileError, Correction, EndpointId, Error, FailureKind, JobState,
    KIND_PARAM, LimitUnmet, MadeWith, MediaKind, NodeId, PBR_MATERIALS_PARAM, ParamValue, PortRef,
    Reach, Rejection, RejectionReason, RoutingPolicy, RunNeed, SetHolder, SideView, ThreeDKind,
    Usd,
};
use studio_ml::test_provider::{
    CUT_SHORT_MARKER, MESH_ENDPOINT, MESH_OF_VIEWS_ENDPOINT, SPLAT_ENDPOINT, ShapeStamp,
    WRONG_KIND_MARKER, charge_marker, fail_marker, marked, only_on,
};

fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.three_d = true;
        config.providers.test_provider.cloud = true;
    });
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let flags = ["--test-provider-3d", "--test-provider-cloud"];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles());
}

fn film<'a>(studio: &'a mut dyn Studio, bundles: &Path) -> Film<'a> {
    Film::new(studio, bundles, 24, (128, 96))
}

/// A picture of its own, `side` pixels a side.
fn picture(bundles: &Path, side: u32) -> PathBuf {
    still_of(bundles, &format!("seen-{side}"), (side, side), &[])
}

/// [`picture`] with `markers` for the test Provider.
fn scripted(bundles: &Path, side: u32, markers: &str) -> PathBuf {
    let file = picture(bundles, side);
    let bytes = marked(&std::fs::read(&file).unwrap(), markers);
    std::fs::write(&file, bytes).unwrap();
    file
}

fn hash(file: &Path) -> BlobHash {
    BlobHash::of(&std::fs::read(file).unwrap())
}

/// An Image to 3D Node fed the picture `front`, and those of `sides`.
fn made_of(film: &mut Film<'_>, front: &Path, sides: &[(SideView, &Path)]) -> NodeId {
    let node = film.add("image_to_3d", []);
    let front = source(film, front);
    film.connect((front, "media"), (node, "front"));
    for (view, side) in sides {
        let side = source(film, side);
        film.connect((side, "media"), (node, view.input()));
    }
    node
}

fn endpoint(id: &str) -> EndpointId {
    EndpointId(id.to_owned())
}

fn consent(to: &str) -> RunNeed {
    RunNeed::MediaConsent {
        endpoint: endpoint(to),
        terms: None,
    }
}

/// Runs what there is, agreeing to all it needs.
fn run(film: &mut Film<'_>) -> RunOutcome {
    if film.start(None).is_err() {
        let needs = needs(film);
        film.start(agreeing_to(needs)).unwrap();
    }
    film.finish().0
}

fn keep(film: &mut Film<'_>, node: NodeId, name: &str) -> Asset {
    let kept = film.send(Command::KeepAsAsset {
        project: film.project,
        owner: film.owner,
        output: PortRef::new(node, "media"),
        name: Some(name.to_owned()),
    });
    let Reply::AssetKept { asset, .. } = kept else {
        panic!("expected AssetKept, got {kept:?}");
    };
    film.snapshot().project.asset(asset).unwrap().clone()
}

fn made_by(asset: &Asset) -> Vec<&str> {
    let made_with = asset.made_with.iter().map(|made_with| match made_with {
        MadeWith::Endpoint { endpoint, .. } => endpoint.0.as_str(),
        MadeWith::Unrecorded => "unrecorded",
    });
    made_with.collect()
}

fn seed(film: &mut Film<'_>, node: NodeId) -> u64 {
    let project = film.snapshot().project;
    let shot = project.storyboard.shot(film.shot).unwrap();
    shot.graph.node(node).unwrap().seed
}

/// The reasons against each of the test Provider's Endpoints that is ruled out,
/// by its id. Those of others have no key here.
fn against(rejected: &[Rejection]) -> Vec<(&str, String)> {
    let ours = |r: &&Rejection| r.endpoint.0.starts_with("test/");
    let said = rejected.iter().filter(ours);
    said.map(|r| (r.endpoint.0.as_str(), r.reason.to_string()))
        .collect()
}

fn what_is_made_of_pictures_is_kept_and_placed(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut film(studio, bundles);
    let [front, left, back] = [64, 72, 80].map(|side| picture(bundles, side));
    let sides = [
        (SideView::Left, left.as_path()),
        (SideView::Back, back.as_path()),
    ];
    let mesh = made_of(film, &front, &sides);

    let routed = compiled(film, mesh);
    assert_eq!(routed.endpoint.unwrap().id.0, MESH_OF_VIEWS_ENDPOINT);
    assert_eq!(routed.cost.unwrap().to_string(), "$0.20");
    let ruled_out = [
        (
            MESH_ENDPOINT,
            "it takes the front alone, and no left or back view".to_owned(),
        ),
        (SPLAT_ENDPOINT, "it makes no mesh, only a splat".to_owned()),
    ];
    assert_eq!(against(&routed.rejected), ruled_out);

    let asked = vec![consent(MESH_OF_VIEWS_ENDPOINT)];
    assert_eq!(needs(film), asked);
    film.start(agreeing_to(asked)).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
    assert_eq!(film.takes(), 0, "it is no Take");
    let chair = keep(film, mesh, "Chair");
    assert_eq!(chair.kind(), MediaKind::Mesh);
    assert!(chair.user_media, "it was made from the user's pictures");
    assert_eq!(made_by(&chair), [MESH_OF_VIEWS_ENDPOINT]);
    let shown = sides.map(|(view, file)| (view, hash(file)));
    let of_all = |seed| ShapeStamp::of(&hash(&front), &shown, false, seed);
    let first = seed(film, mesh);
    assert_eq!(ShapeStamp::read(&chair.spec), Some(of_all(first)));

    let splat = made_of(film, &left, &[]);
    let kind = ParamValue::ThreeDKind(ThreeDKind::Splat);
    film.set_param(splat, KIND_PARAM, Some(kind));
    assert_eq!(compiled(film, splat).endpoint.unwrap().id.0, SPLAT_ENDPOINT);
    assert_eq!(run(film), RunOutcome::Succeeded);
    let bush = keep(film, splat, "Bush");
    assert_eq!(bush.kind(), MediaKind::Splat);
    assert_ne!(bush.correction, Correction::NONE, "a .ply is upside down");
    let of_one = ShapeStamp::of(&hash(&left), &[], false, seed(film, splat));
    assert_eq!(ShapeStamp::read(&bush.spec), Some(of_one));

    let shot = SetHolder::Shot(film.shot);
    for (asset, name, x) in [(chair.id, "Chair", 0.0), (bush.id, "Bush", 2.0)] {
        let place = placing(film, shot, asset, name, x);
        placed(film.send(place));
    }
    let turned_to = film.shot;
    let set = resolved(film, turned_to);
    let pieces = set.set_pieces.iter();
    let pieces = Vec::from_iter(pieces.map(|piece| (piece.media.blob, piece.correction)));
    assert_eq!(
        pieces,
        [(chair.blob, chair.correction), (bush.blob, bush.correction)]
    );

    // Another chair, and the one in the Set stays as it is.
    film.send(Command::Reroll {
        project: film.project,
        owner: film.owner,
        node: mesh,
    });
    assert_eq!(run(film), RunOutcome::Succeeded);
    let other = keep(film, mesh, "Another chair");
    assert_ne!(seed(film, mesh), first);
    let rerolled = of_all(seed(film, mesh));
    assert_eq!(ShapeStamp::read(&other.spec), Some(rerolled));
    assert_ne!(other.blob, chair.blob);
    assert_eq!(resolved(film, turned_to), set);
    let jobs = film.jobs();
    let states = Vec::from_iter(jobs.iter().map(|job| (job.node.unwrap(), job.state)));
    let made = JobState::Succeeded;
    assert_eq!(states, [(mesh, made), (splat, made), (mesh, made)]);
}

#[test]
fn what_is_made_of_pictures_is_kept_and_placed_in_process() {
    in_process(what_is_made_of_pictures_is_kept_and_placed);
}

#[test]
fn what_is_made_of_pictures_is_kept_and_placed_over_json_rpc() {
    over_json_rpc(what_is_made_of_pictures_is_kept_and_placed);
}

fn no_pin_gets_past_what_an_endpoint_makes_and_offline_there_is_none(
    studio: &mut dyn Studio,
    bundles: &Path,
) {
    let film = &mut film(studio, bundles);
    let [front, right] = [64, 72].map(|side| picture(bundles, side));
    let node = made_of(film, &front, &[(SideView::Right, &right)]);
    let refused = |to: &str, unmet| {
        vec![CompileError::LimitUnmet {
            node,
            endpoint: endpoint(to),
            unmet,
        }]
    };

    film.pin(node, SPLAT_ENDPOINT);
    let kind = LimitUnmet::ThreeDKind {
        asked: ThreeDKind::Mesh,
        offered: vec![ThreeDKind::Splat],
    };
    assert_eq!(refusals(film), refused(SPLAT_ENDPOINT, kind));
    film.pin(node, MESH_ENDPOINT);
    let views = LimitUnmet::Views {
        refused: vec![SideView::Right],
        taken: Vec::new(),
    };
    assert_eq!(refusals(film), refused(MESH_ENDPOINT, views));
    film.pin(node, MESH_OF_VIEWS_ENDPOINT);
    film.set_param(node, PBR_MATERIALS_PARAM, Some(ParamValue::Bool(true)));
    let materials = refused(MESH_OF_VIEWS_ENDPOINT, LimitUnmet::PbrMaterials);
    assert_eq!(refusals(film), materials);

    film.set_param(node, PBR_MATERIALS_PARAM, None);
    compiled(film, node);
    let project = film.project;
    let policy = |reach| Command::SetRoutingPolicy {
        project,
        policy: RoutingPolicy {
            reach,
            ..RoutingPolicy::default()
        },
    };
    film.send(policy(Reach::Offline));
    let offline = RejectionReason::OutOfReach {
        reach: Reach::Offline,
    };
    assert_eq!(
        refusals(film),
        [CompileError::PinRuledOut {
            node,
            endpoint: endpoint(MESH_OF_VIEWS_ENDPOINT),
            reason: offline.clone(),
        }]
    );
    film.unpin(node);
    let errors = refusals(film);
    let [CompileError::NoEligibleEndpoint { rejected, .. }] = &errors[..] else {
        panic!("expected NoEligibleEndpoint, got {errors:?}");
    };
    let of_ours = rejected
        .iter()
        .filter(|r| r.endpoint.0.starts_with("test/"));
    assert_eq!(of_ours.clone().count(), 3);
    assert!(of_ours.clone().all(|r| r.reason == offline));
    assert!(errors[0].to_string().contains("the project is offline"));
}

#[test]
fn no_pin_gets_past_what_an_endpoint_makes_and_offline_there_is_none_in_process() {
    in_process(no_pin_gets_past_what_an_endpoint_makes_and_offline_there_is_none);
}

/// What the reader refuses, and what is of another kind than asked for, fails
/// the Node. It was paid for all the same.
fn a_result_that_is_not_as_asked_fails_its_node(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut film(studio, bundles);
    let cases = [
        (CUT_SHORT_MARKER, 64, "cannot ingest the Job's output"),
        (
            WRONG_KIND_MARKER,
            72,
            "the Job made a splat, and the Node asked for a mesh",
        ),
    ];
    for (marker, side, why) in cases {
        let shot = film.create_shot(marker);
        film.turn_to(shot);
        let front = scripted(bundles, side, &format!("{marker}{}", charge_marker(0.25)));
        let node = made_of(film, &front, &[]);

        let RunOutcome::Failed { reason, .. } = run(film) else {
            panic!("{marker}: the Run succeeded");
        };

        assert!(reason.contains(why), "{reason}");
        let job = film.jobs().pop().unwrap();
        assert_eq!((job.node, job.state), (Some(node), JobState::Failed));
        assert_eq!(job.actual_cost_usd, Some(Usd::from_cents(25)));
        assert!(job.error.unwrap().reason.contains(why));
    }
}

#[test]
fn a_result_that_is_not_as_asked_fails_its_node_in_process() {
    in_process(a_result_that_is_not_as_asked_fails_its_node);
}

/// One whose Endpoint is down goes to another that makes the same of the same.
fn a_fallback_makes_the_same_kind_of_the_same_views(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut film(studio, bundles);
    let down = only_on(
        MESH_OF_VIEWS_ENDPOINT,
        &fail_marker(FailureKind::Unavailable),
    );
    let front = scripted(bundles, 64, &down);
    let left = picture(bundles, 72);
    let node = made_of(film, &front, &[]);
    assert_eq!(
        compiled(film, node).endpoint.unwrap().id.0,
        MESH_OF_VIEWS_ENDPOINT
    );
    let all = [MESH_ENDPOINT, MESH_OF_VIEWS_ENDPOINT].map(consent);
    film.start(agreeing_to(all.to_vec())).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
    let ran_on = Vec::from_iter(film.jobs().iter().map(|job| job.ran_on.0.clone()));
    assert_eq!(ran_on, [MESH_OF_VIEWS_ENDPOINT, MESH_ENDPOINT]);

    let shot = film.create_shot("From two sides");
    film.turn_to(shot);
    made_of(film, &front, &[(SideView::Left, &left)]);
    film.start(agreeing_to(all.to_vec())).unwrap();
    let RunOutcome::Failed { reason, .. } = film.finish().0 else {
        panic!("nobody else takes two views");
    };
    assert!(reason.contains("no left view"), "{reason}");
    assert_eq!(film.jobs().len(), 3, "nothing else was submitted");
}

#[test]
fn a_fallback_makes_the_same_kind_of_the_same_views_in_process() {
    in_process(a_fallback_makes_the_same_kind_of_the_same_views);
}

/// A Job outlives its engine, and so does what it was asked for.
#[test]
fn a_job_is_picked_up_again_and_still_held_to_its_kind() {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.three_d = true;
        config.providers.test_provider.progress_steps = 2;
        config.providers.test_provider.latency = Duration::from_secs(600);
    });
    let studio = &mut InProcess::new(&root.engine);
    let film = &mut film(studio, root.bundles());
    let front = picture(root.bundles(), 64);
    let good = made_of(film, &front, &[]);
    let wrong = scripted(root.bundles(), 72, WRONG_KIND_MARKER);
    let wrong = made_of(film, &wrong, &[]);
    film.start(None).unwrap();
    for node in [good, wrong] {
        film.job_once(|job| job.node == Some(node) && job.state == JobState::Submitted);
    }
    let shot = film.shot;
    let bundle = root.bundles().join("Lighthouse.studio");

    let root = root.restart_with(|config| {
        config.providers.test_provider.three_d = true;
    });
    let studio = &mut InProcess::new(&root.engine);
    let film = &mut Film::reopened(studio, &bundle, shot);

    film.job_once(|job| job.node == Some(good) && job.state == JobState::Succeeded);
    let failed = film.job_once(|job| job.node == Some(wrong) && job.state == JobState::Failed);
    let why = failed.error.unwrap().reason;
    assert!(why.contains("asked for a mesh"), "{why}");
    let kept: AssetId = keep(film, good, "Chair").id;
    assert_eq!(film.snapshot().project.assets.last().unwrap().id, kept);
    assert_eq!(film.jobs().len(), 2, "nothing was made again");
}

/// Nothing is made above the budget, and a Run that is cancelled leaves nothing.
#[test]
fn a_budget_and_a_cancelled_run_hold_for_what_is_made_in_3d() {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.three_d = true;
        config.providers.test_provider.progress_steps = 2;
        config.providers.test_provider.latency = Duration::from_secs(600);
    });
    let studio = &mut InProcess::new(&root.engine);
    let film = &mut film(studio, root.bundles());
    let front = picture(root.bundles(), 64);
    let node = made_of(film, &front, &[]);
    let project = film.project;
    let policy = |budget| Command::SetRoutingPolicy {
        project,
        policy: RoutingPolicy {
            budget,
            ..RoutingPolicy::default()
        },
    };

    film.send(policy(Some(Usd::from_cents(19))));
    let over = film.start(None).unwrap_err();
    assert!(matches!(over, Error::OverBudget { .. }), "{over:?}");
    assert_eq!(film.jobs(), []);

    film.send(policy(None));
    let run = film.start(None).unwrap();
    film.job_once(|job| job.state == JobState::Submitted);
    film.send(Command::CancelRun { project, run });
    assert_eq!(film.finish().0, RunOutcome::Cancelled);
    let job = film.job_once(|job| job.node == Some(node) && !job.state.is_going());
    assert_eq!(job.state, JobState::Cancelled);
}
