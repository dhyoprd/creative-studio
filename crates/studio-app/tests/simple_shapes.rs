//! Ticket #329: a shape that ships with the app is added to a project as an
//! Asset like any other, to block out a place with.

mod common;

use std::path::Path;

use common::film::Film;
use common::harbour::{self, placed};
use common::sounds::{in_process, over_json_rpc};
use common::studio::Studio;
use common::ui::UiHarness;
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use studio_core::api::{Command, Reply};
use studio_core::{
    AssetId, BlobHash, Correction, Error, MediaSpec, MeshSpec, Millionths, SetHolder, SimpleShape,
};

/// The Asset that the reply names, and whether it was there before.
fn added(reply: &Reply) -> (AssetId, bool) {
    match reply {
        Reply::AssetKept { asset, already, .. } => (*asset, *already),
        other => panic!("expected AssetKept, got {other:?}"),
    }
}

fn each_shape_is_an_asset_once(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let project = film.project;
    let mut shapes = Vec::new();
    // As high as the person that the Set Viewport draws.
    assert_eq!(SimpleShape::Figure.size()[1], 1.75);
    for (shape, name) in [
        (SimpleShape::Floor, "Floor"),
        (SimpleShape::Box, "Box"),
        (SimpleShape::Cylinder, "Cylinder"),
        (SimpleShape::Ball, "Ball"),
        (SimpleShape::Figure, "Human figure"),
    ] {
        let reply = film.in_one_step(Command::AddSimpleShape { project, shape });

        let (id, already) = added(&reply);
        assert!(!already, "{name}");
        let asset = film.snapshot().project.asset(id).unwrap().clone();
        assert_eq!(asset.name, name);
        assert!(!asset.user_media, "nobody brought it");
        assert_eq!(asset.made_with, []);
        assert_eq!(asset.correction, Correction::NONE);
        let MediaSpec::Mesh(MeshSpec {
            bounds, animated, ..
        }) = asset.spec
        else {
            panic!("{name} is a mesh, and not {:?}", asset.spec);
        };
        assert!(!animated);
        assert_eq!(bounds.from[1], Millionths::ZERO, "it stands on the ground");
        for (axis, side) in shape.size().into_iter().enumerate() {
            let [from, to] = [bounds.from, bounds.to].map(|corner| corner[axis].value());
            assert!((to - from - side).abs() < 0.001, "{name}: {from} to {to}");
            assert!(
                axis == 1 || (from + to).abs() / 2.0 < 0.05,
                "{name}: {from} to {to}"
            );
        }
        shapes.push((shape, id));
    }

    let before = film.snapshot();
    for (shape, id) in shapes {
        let again = film.send(Command::AddSimpleShape { project, shape });
        assert_eq!(added(&again), (id, true));
    }
    assert_eq!(film.snapshot(), before);
}

#[test]
fn each_shape_is_an_asset_once_in_process() {
    in_process(each_shape_is_an_asset_once);
}

#[test]
fn each_shape_is_an_asset_once_over_json_rpc() {
    over_json_rpc(each_shape_is_an_asset_once);
}

/// It is there at once, and its Asset with it.
fn a_shape_is_placed_in_one_step(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let project = film.project;
    let scene = harbour::scene(film, "Pier");
    let holder = SetHolder::Scene(scene);
    let place = |shape, name: Option<&str>, x| Command::PlaceSimpleShape {
        project,
        holder,
        shape,
        name: name.map(str::to_owned),
        transform: harbour::at(x),
    };
    let crate_ = placed(film.in_one_step(place(SimpleShape::Box, Some("Crate"), 1.0)));

    let now = film.snapshot().project;
    let [asset] = &now.assets[..] else {
        panic!("it has {:?}", now.assets);
    };
    assert_eq!((&asset.name[..], asset.user_media), ("Box", false));
    let [piece] = &now.storyboard.scenes[0].location.items.set_pieces[..] else {
        panic!("it has {:?}", now.storyboard.scenes[0].location);
    };
    assert_eq!((piece.id, piece.asset), (crate_, asset.id));
    assert_eq!(
        (&piece.name[..], piece.transform),
        ("Crate", harbour::at(1.0))
    );

    // Another is of the same Asset, and is called as that is.
    let other = placed(film.in_one_step(place(SimpleShape::Box, None, 2.0)));
    let now = film.snapshot().project;
    assert_eq!(now.assets.len(), 1);
    let pieces = &now.storyboard.scenes[0].location.items.set_pieces;
    assert_eq!((pieces[1].id, &pieces[1].name[..]), (other, "Box"));

    // What can't be placed leaves no Asset either.
    let before = film.snapshot();
    let mut flat = harbour::at(0.0);
    flat.scale[0] = Millionths::ZERO;
    let refused = film.refusal(Command::PlaceSimpleShape {
        project,
        holder,
        shape: SimpleShape::Ball,
        name: None,
        transform: flat,
    });
    assert!(
        matches!(refused, Error::TransformRefused { .. }),
        "{refused}"
    );
    assert_eq!(film.snapshot(), before);
}

#[test]
fn a_shape_is_placed_in_one_step_in_process() {
    in_process(a_shape_is_placed_in_one_step);
}

#[test]
fn a_shape_is_placed_in_one_step_over_json_rpc() {
    over_json_rpc(a_shape_is_placed_in_one_step);
}

/// Whoever draws a Set on this machine reads it from there.
fn a_client_is_told_where_an_asset_is(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let project = film.project;
    let shape = SimpleShape::Box;
    let (asset, _) = added(&film.send(Command::AddSimpleShape { project, shape }));
    let before = film.snapshot();
    let file = match film.send(Command::LocateAsset { project, asset }) {
        Reply::AssetLocated { asset: of, file } if of == asset => file,
        other => panic!("expected AssetLocated, got {other:?}"),
    };
    let blob = before.project.asset(asset).unwrap().blob;
    assert_eq!(BlobHash::of(&std::fs::read(file).unwrap()), blob);
    assert_eq!(film.snapshot(), before);

    let asset = AssetId(asset.0 + 1);
    let refused = film.refusal(Command::LocateAsset { project, asset });
    assert!(matches!(refused, Error::AssetNotFound { .. }), "{refused}");
}

#[test]
fn a_client_is_told_where_an_asset_is_in_process() {
    in_process(a_client_is_told_where_an_asset_is);
}

#[test]
fn a_client_is_told_where_an_asset_is_over_json_rpc() {
    over_json_rpc(a_client_is_told_where_an_asset_is);
}

/// Importing the very bytes of one makes them the user's.
fn what_is_imported_is_another_asset(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let shape = SimpleShape::Box;
    let file = bundles.join("crate.glb");
    std::fs::write(&file, studio_3d::simple_shape(shape)).unwrap();
    let imported = film.import(&file);

    let project = film.project;
    let (own, already) = added(&film.send(Command::AddSimpleShape { project, shape }));

    assert!(!already && own != imported);
    let assets = film.snapshot().project.assets;
    assert!(assets[0].user_media && !assets[1].user_media);
    assert_eq!(assets[0].blob, assets[1].blob);
}

#[test]
fn what_is_imported_is_another_asset_in_process() {
    in_process(what_is_imported_is_another_asset);
}

#[test]
fn the_assets_panel_offers_them_in_a_menu() {
    let mut ui = UiHarness::open();
    let (project, bundle, _) = ui.root.create("Pilot", "");
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");

    ui.menu("Add a shape", "Human figure");
    assert!(ui.has("Human figure"));
    assert!(ui.mentions("1.75"));
    ui.click("Add a shape");
    let of_menu = |node: &egui_kittest::Node<'_>| node.accesskit_node().role() == Role::Button;
    let item = ui.harness.get_all_by_label("Human figure").find(of_menu);
    item.expect("the menu offers it").click();
    ui.settle();

    assert!(ui.mentions("It is an Asset already"));
    assert_eq!(ui.engine_project().1.project.assets.len(), 1);
}
