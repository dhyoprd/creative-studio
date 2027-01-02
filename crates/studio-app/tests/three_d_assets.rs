//! Ticket #338: 3D Assets in the workspace. Each mesh has a picture, and the Inspector
//! corrects one for every Set that has it.

mod common;

use common::pier::{self, CRATE, Pier, millionths};
use common::sounds::fixture;
use egui::pos2;
use egui_kittest::kittest::Queryable;
use studio_core::api::Command;
use studio_core::{Asset, Correction, TrackKind};

fn chair_and_splat(pier: &Pier) {
    for name in ["chair.glb", "splat.ply"] {
        let path = fixture("../../../studio-3d/tests/fixtures").join(name);
        let project = pier.project;
        (pier.ui.root)
            .send(Command::ImportMedia { project, path })
            .unwrap();
    }
}

/// The pier with the Assets panel in front.
fn open() -> Pier {
    let mut pier = pier::open();
    pier.ui.click("Assets");
    pier
}

/// The box that the crate is of.
fn box_(pier: &Pier) -> Asset {
    pier.now().assets[0].clone()
}

#[test]
fn each_mesh_has_a_picture_and_a_splat_a_sign() {
    let mut pier = open();
    chair_and_splat(&pier);
    for picture in ["Picture of Box", "Picture of chair.glb"] {
        pier.ui.wait_until(picture, |ui| ui.has(picture));
    }
    assert!(pier.ui.has("No picture of splat.ply"));
    for text in ["12 triangles", "5 Gaussians"] {
        assert!(pier.ui.has(text), "{text}");
    }

    // One that is turned has another.
    pier.ui.click("Box, Mesh");
    pier.ui.click("Turn +90° about X");
    pier.ui.wait_until("both pictures of it", |ui| {
        let pictures = ui.harness.query_all_by_label("Picture of Box");
        pictures.count() == 2
    });
}

#[test]
fn an_asset_is_corrected_in_the_inspector_for_every_set() {
    let mut pier = open();
    pier.ui.click("Box, Mesh");
    // In its row and in the Inspector.
    let sizes = |pier: &Pier, size| pier.ui.harness.query_all_by_label(size).count();
    assert_eq!(sizes(&pier, "1.00 × 1.00 × 1.00 m"), 2);
    let imported = box_(&pier);

    pier.fill("Asset scale", "2.5");
    assert_eq!(box_(&pier).correction.scale.value(), 2.5);
    assert_eq!(sizes(&pier, "2.50 × 2.50 × 2.50 m"), 2);
    pier.ui.click("Turn −90° about X");
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let turned = millionths([-half, 0.0, 0.0, half]);
    assert_eq!(box_(&pier).correction.rotation, turned);
    for shot in [pier.arrival, pier.farewell] {
        let set = pier.now().resolved_set(shot).unwrap();
        assert_eq!(set.set_pieces[0].correction, box_(&pier).correction);
    }
    assert_eq!(box_(&pier).blob, imported.blob);
    pier.ui.click("Turn +90° about X");
    assert_eq!(box_(&pier).correction.rotation, Correction::NONE.rotation);
    pier.fill("Asset turn", "30");
    assert_eq!(pier.shown("Asset turn"), "30");
    for _ in 0..4 {
        pier.undo();
    }
    assert_eq!(box_(&pier), imported);

    pier.fill("Asset scale", "0");
    assert!(pier.ui.mentions("its scale has to be above 0"));
    assert_eq!(box_(&pier), imported);
}

/// The Shot stays selected, so its Set shows what becomes of it.
#[test]
fn an_asset_is_corrected_beside_a_set_piece_of_it() {
    let mut pier = open();
    pier.ui.click(CRATE);
    assert!(
        !pier.ui.is_enabled("Set Piece position x"),
        "it is inherited"
    );
    pier.fill("Asset scale", "3");
    assert_eq!(box_(&pier).correction.scale.value(), 3.0);
    assert!(pier.ui.has("Crate, Set Piece, in the Location"));
}

/// Also while a Shot is selected, whose Set goes on being shown.
#[test]
fn the_shot_stays_selected_with_an_asset() {
    let mut pier = open();
    assert!(pier.ui.has("Lens"));
    pier.ui.click("Box, Mesh");
    assert!(pier.ui.has("Asset scale"));
    assert!(pier.ui.has("Lens"), "the Set is still there");
    pier.ui.click("Storyboard");
    pier.ui.click("Arrival");
    assert!(!pier.ui.has("Asset scale"));
}

#[test]
fn a_three_d_asset_let_go_on_the_timeline_says_why_it_cannot_go_there() {
    let why = "“Box” can't go on the Timeline";
    // Where there is no Track yet.
    let mut pier = open();
    let timeline = pier
        .ui
        .rect("Seed the Timeline from the Storyboard, or add a Track");
    pier.ui.drag_to("Box, Mesh", timeline.center());
    assert!(pier.ui.mentions(why));
    assert!(!pier.ui.has("Asset scale"), "a drag is no click");

    let mut pier = open();
    let project = pier.project;
    let kind = TrackKind::Video;
    (pier.ui.root)
        .send(Command::AddTrack { project, kind })
        .unwrap();
    pier.ui.settle();
    let lane = pier.ui.rect("Lane of Video 1");
    let at = pos2(lane.left() + 80.0, lane.center().y);
    pier.ui.drag_to("Box, Mesh", at);
    assert!(pier.ui.mentions(why));
    let timeline = pier.now().timeline;
    assert!(timeline.tracks.iter().all(|track| track.clips.is_empty()));
}
