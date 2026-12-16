//! The compile overlay of the Node Graph panel (#76): after each graph
//! change the panel asks compile what a Run would do, and draws each Node's
//! routed Endpoint and cost, the Run's total, and every reason the graph does
//! not compile on the Node it is about.
//!
//! The canvas is a panned, zoomed layer, so Nodes and their text are found by
//! where the text is painted.

mod common;

use common::TestRoot;
use common::ui::UiHarness;
use egui::{Pos2, Rect};
use egui_kittest::kittest::Queryable;
use studio_core::api::Command;
use studio_core::{NodeId, ProjectId, ShotId};

/// Opens a project in the workspace after `setup` has built it through the
/// engine, as a project the user made earlier.
fn open_project(ui: &mut UiHarness, setup: impl FnOnce(&TestRoot, ProjectId)) {
    let (project, bundle, _) = ui.root.create("Pilot", "");
    setup(&ui.root, project);
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    assert!(ui.has("Scenes"), "the project did not show");
}

fn shot(root: &TestRoot, project: ProjectId) -> ShotId {
    root.create_shot(project, None, "Lighthouse").unwrap()
}

/// Opens the Shot preset and selects the Shot "Lighthouse".
fn select_the_shot(ui: &mut UiHarness) {
    ui.click("Shot");
    ui.click("Lighthouse");
    // A Node is drawn once the canvas has measured it.
    ui.harness.run_ok();
}

fn painted_once(ui: &UiHarness, text: &str) -> Rect {
    let found = ui.painted_at(text);
    assert_eq!(found.len(), 1, "{text:?} is drawn {} times", found.len());
    found[0]
}

fn header(ui: &UiHarness, title: &str) -> Pos2 {
    painted_once(ui, title).center()
}

const OFFLINE: &str = "Node 2's input \"prompt\" is not connected";

#[test]
fn each_generation_node_shows_its_routed_endpoint_and_cost_and_the_run_its_total() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        let shot = shot(root, project);
        let prompt = root.add_node(project, shot, "prompt", []);
        let video = root.add_node(project, shot, "text_to_video", []);
        root.connect(project, shot, (prompt, "text"), (video, "prompt"));
    });

    select_the_shot(&mut ui);
    assert_eq!(ui.painted_at("test/text-to-video").len(), 1);
    // The Node may sit at the edge of the canvas, with its cost out of view.
    assert_eq!(ui.harness.get_all_by_label("$0.01").count(), 1);
    assert!(ui.has("Estimated cost $0.01"));
    // The prompt asks for no Capability, so it has nothing routed.
    let routed = painted_once(&ui, "test/text-to-video");
    let video = painted_once(&ui, "Text to video #2");
    assert!(
        (routed.center().x - video.center().x).abs() < 150.0
            && routed.min.y > video.max.y
            && routed.min.y - video.max.y < 150.0,
        "the Endpoint is on its Node: {routed:?} under {video:?}"
    );
}

#[test]
fn the_overlay_follows_the_graph_as_it_changes() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        let shot = shot(root, project);
        let prompt = root.add_node(project, shot, "prompt", []);
        let video = root.add_node(project, shot, "text_to_video", []);
        root.connect(project, shot, (prompt, "text"), (video, "prompt"));
    });
    select_the_shot(&mut ui);
    assert!(ui.has("Estimated cost $0.01"));

    // Another generation Node, made in the panel's own add-Node menu. Nothing
    // feeds it yet, so the graph no longer compiles.
    ui.click("Add Node");
    ui.click("Text to video");
    assert!(
        ui.mentions("Estimated cost unknown"),
        "the new Node does not compile"
    );
    assert!(!ui.has("Estimated cost $0.01"));

    ui.command(egui::Key::Z);

    assert!(ui.has("Estimated cost $0.01"), "undo takes it back");
}

#[test]
fn a_graph_that_does_not_compile_shows_every_reason_at_once_on_the_node_it_names() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        let shot = shot(root, project);
        root.add_node(project, shot, "prompt", []);
        // Neither is connected to anything.
        root.add_node(project, shot, "text_to_video", []);
        root.add_node(project, shot, "text_to_video", []);
    });

    select_the_shot(&mut ui);

    let (first, second) = (
        "Node 2's input \"prompt\" is not connected",
        "Node 3's input \"prompt\" is not connected",
    );
    assert_eq!(first, OFFLINE);
    let (first_at, second_at) = (painted_once(&ui, first), painted_once(&ui, second));
    for (title, error, other) in [
        ("Text to video #2", first_at, second_at),
        ("Text to video #3", second_at, first_at),
    ] {
        let header = header(&ui, title);
        assert!(
            error.center().distance(header) < other.center().distance(header),
            "{title}'s reason is nearer to it than the other's: {error:?}"
        );
        assert!(
            error.min.y > header.y,
            "{title}'s reason is under its title"
        );
    }
    assert!(!ui.has("Estimated cost $0.00"), "no cost is claimed");
    assert!(ui.mentions("Estimated cost unknown"));
    assert_eq!(
        ui.harness.query_all_by_label("$0.01").count(),
        0,
        "nothing is routed"
    );
}

#[test]
fn a_reason_goes_once_the_graph_is_fixed() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        let shot = shot(root, project);
        root.add_node(project, shot, "prompt", []);
        root.add_node(project, shot, "text_to_video", []);
    });
    select_the_shot(&mut ui);
    assert_eq!(ui.painted_at(OFFLINE).len(), 1);

    let (project, snapshot) = ui.engine_project();
    let shot = snapshot.project.storyboard.unplaced[0].id;
    let (prompt, video) = (NodeId(1), NodeId(2));
    // Another client of the engine connects it; the window follows.
    ui.root
        .connect(project, shot, (prompt, "text"), (video, "prompt"));
    ui.settle();

    assert!(ui.painted_at(OFFLINE).is_empty());
    assert!(ui.has("Estimated cost $0.01"));
}
