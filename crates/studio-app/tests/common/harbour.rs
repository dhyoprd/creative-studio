//! A Scene to put things into, and the commands that do.

use studio_core::api::{Command, Reply};
use studio_core::{
    AssetId, Millionths, ResolvedSet, SceneId, SetHolder, SetItemId, ShotId, SimpleShape, Transform,
};

use super::film::Film;

pub fn metres(numbers: [f64; 3]) -> [Millionths; 3] {
    numbers.map(|number| Millionths::new(number).unwrap())
}

pub fn at(x: f64) -> Transform {
    Transform {
        position: metres([x, 0.0, 0.0]),
        ..Transform::default()
    }
}

/// A Scene with two Shots, and a Shot outside of it.
pub struct Harbour {
    pub scene: SceneId,
    pub shots: [ShotId; 2],
    pub unplaced: ShotId,
    pub cube: AssetId,
}

impl Harbour {
    pub fn new(film: &mut Film) -> Harbour {
        let scene = scene(film, "Harbour");
        let shots = ["Quay", "Boat"].map(|name| {
            let shot = film.create_shot(name);
            move_to(film, shot, Some(scene));
            shot
        });
        Harbour {
            scene,
            shots,
            unplaced: film.shot,
            cube: shape(film, SimpleShape::Box),
        }
    }
}

pub fn scene(film: &mut Film, name: &str) -> SceneId {
    let (project, name) = (film.project, name.to_owned());
    let index = None;
    match film.send(Command::CreateScene {
        project,
        name,
        index,
    }) {
        Reply::SceneCreated { scene, .. } => scene,
        other => panic!("expected SceneCreated, got {other:?}"),
    }
}

pub fn move_to(film: &mut Film, shot: ShotId, scene: Option<SceneId>) {
    film.send(Command::MoveShot {
        project: film.project,
        shot,
        scene,
        index: None,
    });
}

pub fn shape(film: &mut Film, shape: SimpleShape) -> AssetId {
    let project = film.project;
    match film.send(Command::AddSimpleShape { project, shape }) {
        Reply::AssetKept { asset, .. } => asset,
        other => panic!("expected AssetKept, got {other:?}"),
    }
}

pub fn placing(film: &Film, holder: SetHolder, asset: AssetId, name: &str, x: f64) -> Command {
    placing_at(film, holder, asset, name, at(x))
}

pub fn placing_at(
    film: &Film,
    holder: SetHolder,
    asset: AssetId,
    name: &str,
    transform: Transform,
) -> Command {
    Command::PlaceSetPiece {
        project: film.project,
        holder,
        asset,
        name: Some(name.to_owned()),
        transform,
    }
}

/// The id of what was placed.
pub fn placed(reply: Reply) -> SetItemId {
    match reply {
        Reply::SetItemPlaced { item, .. } => item,
        other => panic!("expected SetItemPlaced, got {other:?}"),
    }
}

pub fn resolved(film: &mut Film, shot: ShotId) -> ResolvedSet {
    let project = film.project;
    match film.send(Command::ResolveSet { project, shot }) {
        Reply::ResolvedSet { set } => set,
        other => panic!("expected ResolvedSet, got {other:?}"),
    }
}
