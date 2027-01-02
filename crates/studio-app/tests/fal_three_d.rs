//! Ticket #345: pictures of a thing become a mesh or a splat on fal. A user with a
//! fal key and nothing else makes both, in process and over JSON-RPC against
//! `studio-app --headless`. The answers are written from fal's documentation.
//! `provider_contract.rs` has what every Endpoint must do.

mod common;

use std::path::{Path, PathBuf};

use common::faces::still_of;
use common::fal::{
    LISTED_VIEWS_ENDPOINT, MESH_ENDPOINT, NAMED_VIEWS_ENDPOINT, SIZED_MESH_ENDPOINT,
    SPLAT_ENDPOINT, read_all, uploads,
};
use common::film::Film;
use common::harbour::{placed, placing, resolved};
use common::loopback::{in_process, over_json_rpc, sent};
use common::secrecy::{KEY, set};
use common::sounds::{compiled, source};
use common::spoken::{agreeing_to, needs};
use common::studio::Studio;
use serde_json::{Value, json};
use studio_core::api::{Command, Reply, Request, RunOutcome};
use studio_core::{
    Asset, KIND_PARAM, MediaSpec, NodeId, PBR_MATERIALS_PARAM, ParamValue, PortRef, RoutingPolicy,
    RoutingPreset, SetHolder, SideView, ThreeDKind, Usd,
};
use studio_ml::FAL;
use studio_ml::loopback::{Body, Loopback, Recording};

/// Pictures of four sizes, so that none can pass for another: of the front, the
/// left, the back and the right.
fn pictures(dir: &Path) -> Vec<PathBuf> {
    let sides = [300, 310, 320, 330];
    let of = |side: u32| still_of(dir, &format!("seen-{side}"), (side, side), &[]);
    sides.map(of).into()
}

/// The server as it is for four pictures, a mesh of all of them on Seed3D and a
/// splat of the first on Idol.
fn server() -> Loopback {
    let dir = tempfile::tempdir().unwrap();
    let (uploads, links) = uploads(&read_all(&pictures(dir.path())));
    let asked_for = |made: &str, number: u8, change: &dyn Fn(&mut Value)| {
        let json = serde_json::to_string(&Recording::load(made)).unwrap();
        let json = json.replace("-4000-8000-0000", &format!("-4000-8000-000{number}"));
        let json = json.replace("scrubbed", &format!("scrubbed{number}"));
        let mut recording: Recording = serde_json::from_str(&json).unwrap();
        let Some(Body::Json(input)) = &mut recording.exchanges[0].request.body else {
            panic!("a submission has an input");
        };
        change(input);
        recording
    };
    let mesh = asked_for("fal/mesh_made", 1, &|input| {
        for (field, link) in ["image", "left_image", "back_image", "right_image"]
            .into_iter()
            .zip(&links)
        {
            input[format!("{field}_url")] = link.as_str().into();
        }
    });
    let splat = asked_for("fal/splat_made", 2, &|input| {
        input["image_url"] = links[0].as_str().into();
    });
    Loopback::replay([uploads, mesh, splat])
}

/// An Image to 3D Node fed `front`, and as `views` what is on the other Nodes.
fn made_of(film: &mut Film<'_>, front: NodeId, views: &[(SideView, NodeId)]) -> NodeId {
    let node = film.add("image_to_3d", []);
    film.connect((front, "media"), (node, "front"));
    for (view, side) in views {
        film.connect((*side, "media"), (node, view.input()));
    }
    node
}

fn favour(film: &mut Film<'_>, preset: RoutingPreset) {
    film.send(Command::SetRoutingPolicy {
        project: film.project,
        policy: RoutingPolicy {
            preset,
            ..RoutingPolicy::default()
        },
    });
}

fn run(film: &mut Film<'_>) {
    if film.start(None).is_err() {
        let needs = needs(film);
        film.start(agreeing_to(needs)).unwrap();
    }
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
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

/// What was sent to `endpoint`, in order.
fn inputs(server: &Loopback, endpoint: &str) -> Vec<Value> {
    let requests = sent(server, "POST", endpoint);
    let inputs = requests.iter().map(|request| &request.body[..]);
    inputs
        .map(|body| serde_json::from_slice(body).unwrap())
        .collect()
}

fn a_fal_key_alone_makes_meshes_and_splats(
    studio: &mut dyn Studio,
    bundles: &Path,
    server: &Loopback,
) {
    studio.request(Request::new(set(FAL, KEY))).unwrap();
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let seen = Vec::from_iter(pictures(bundles).iter().map(|file| source(film, file)));
    let sides = Vec::from_iter(SideView::ALL.into_iter().zip(seen[1..].iter().copied()));

    let mesh = made_of(film, seen[0], &[]);
    let chosen = compiled(film, mesh);
    assert_eq!(chosen.endpoint.unwrap().id.0, SIZED_MESH_ENDPOINT);
    assert_eq!(chosen.cost.unwrap().usd, Usd::from_cents(40));
    film.set_param(mesh, PBR_MATERIALS_PARAM, Some(ParamValue::Bool(true)));
    let chosen = compiled(film, mesh);
    assert_eq!(chosen.endpoint.unwrap().id.0, SIZED_MESH_ENDPOINT);
    favour(film, RoutingPreset::Economy);
    let chosen = compiled(film, mesh);
    assert_eq!(chosen.endpoint.unwrap().id.0, MESH_ENDPOINT);
    assert_eq!(chosen.cost.unwrap().usd, Usd::from_cents(30));
    favour(film, RoutingPreset::Balanced);
    for (view, side) in sides {
        film.connect((side, "media"), (mesh, view.input()));
    }
    let chosen = compiled(film, mesh);
    assert_eq!(chosen.endpoint.unwrap().id.0, LISTED_VIEWS_ENDPOINT);
    assert_eq!(chosen.cost.unwrap().usd, Usd::from_cents(40));
    film.pin(mesh, NAMED_VIEWS_ENDPOINT);
    let cost = compiled(film, mesh).cost.unwrap();
    assert_eq!(cost.usd, Usd::from_nanos(504_000_000));

    let splat = made_of(film, seen[0], &[]);
    let kind = ParamValue::ThreeDKind(ThreeDKind::Splat);
    film.set_param(splat, KIND_PARAM, Some(kind));
    let chosen = compiled(film, splat);
    assert_eq!(chosen.endpoint.unwrap().id.0, SPLAT_ENDPOINT);
    assert_eq!(chosen.cost.unwrap().usd, Usd::from_cents(10));
    assert!(server.requests().is_empty(), "nothing leaves before");

    run(film);

    // Each of the four pictures is where it belongs.
    let put = sent(server, "PUT", "picture");
    let link_to = |file: &PathBuf| {
        let bytes = std::fs::read(file).unwrap();
        let upload = put.iter().find(|put| put.body == bytes);
        let url = upload.expect("it was uploaded").url.as_str();
        url.split('?').next().unwrap().to_owned()
    };
    let links = Vec::from_iter(pictures(bundles).iter().map(link_to));
    let [asked] = &inputs(server, NAMED_VIEWS_ENDPOINT)[..] else {
        panic!("expected one submission");
    };
    for (field, link) in ["image", "left_image", "back_image", "right_image"]
        .iter()
        .zip(&links)
    {
        assert_eq!(asked[format!("{field}_url")], json!(link), "{field}");
    }
    assert_eq!(
        inputs(server, SPLAT_ENDPOINT)[0]["image_url"],
        json!(links[0])
    );

    let chair = keep(film, mesh, "Chair");
    let MediaSpec::Mesh(spec) = &chair.spec else {
        panic!("expected a mesh, got {:?}", chair.spec);
    };
    assert_eq!(spec.triangles, 12);
    let bush = keep(film, splat, "Bush");
    let MediaSpec::Splat(spec) = &bush.spec else {
        panic!("expected a splat, got {:?}", bush.spec);
    };
    // The four Gaussians, and not the preview of points.
    assert_eq!(spec.gaussians, 4);
    for (asset, name, x) in [(chair.id, "Chair", 0.0), (bush.id, "Bush", 1.0)] {
        let place = placing(film, SetHolder::Shot(film.shot), asset, name, x);
        placed(film.send(place));
    }
    let set = resolved(film, film.shot);
    assert_eq!(set.set_pieces.len(), 2);

    // It takes no seed, and is asked again all the same.
    film.send(Command::Reroll {
        project: film.project,
        owner: film.owner,
        node: mesh,
    });
    run(film);
    let asked = inputs(server, NAMED_VIEWS_ENDPOINT);
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0], asked[1]);
    assert_eq!(inputs(server, SPLAT_ENDPOINT).len(), 1);
}

#[test]
fn a_fal_key_alone_makes_meshes_and_splats_in_process() {
    in_process(server(), a_fal_key_alone_makes_meshes_and_splats);
}

#[test]
fn a_fal_key_alone_makes_meshes_and_splats_over_json_rpc() {
    over_json_rpc(server(), a_fal_key_alone_makes_meshes_and_splats);
}
