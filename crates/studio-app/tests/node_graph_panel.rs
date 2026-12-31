//! The Node Graph panel of the desktop workspace (#75): every gesture is
//! driven through the headless UI, and its result is read back from the
//! engine through the API snapshot, never from what the panel shows.
//!
//! The canvas is a panned, zoomed layer, where a widget's accessibility rect
//! isn't where it is drawn. So Nodes and pins are found by where their text
//! is painted, and gestures are pointer events at those places.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use common::TestRoot;
use common::ui::UiHarness;
use egui::{Key, Pos2, Role, pos2};
use egui_kittest::kittest::Queryable;
use studio_core::api::{Command, Reply};
use studio_core::{
    Capability, Connection, CostClass, EndpointId, ExecCtx, ExecError, JobNode, JobRequest, Node,
    NodeEditor, NodeId, NodeTypeDescriptor, NodeTypeId, NodeVersion, ParamValue, PortDecl, PortRef,
    PortType, ProjectId, ProviderRegistry, Resolution, ResolutionChoice, Revision, ShotId,
    Storyboard, Values,
};
use studio_ml::TestProviderConfig;
use studio_ml::test_provider::{METERED_TEXT_TO_VIDEO_ENDPOINT, TestProvider};
use studio_ui::Selection;

/// A root with a Node type `styled`, which takes a `style` text or none.
fn with_an_optional_input() -> TestRoot {
    TestRoot::with_services(|services| {
        let mut node_types = studio_app::nodes::node_types();
        let video = NodeTypeId::new("text_to_video");
        let mut styled = node_types.get(&video).unwrap().clone();
        let executor = node_types.executor(&video).unwrap().clone();
        styled.id = NodeTypeId::new("styled");
        styled.inputs.truncate(1);
        styled
            .inputs
            .push(PortDecl::optional("style", PortType::Text));
        node_types.register(styled, executor).unwrap();
        services.node_types = Arc::new(node_types);
    })
}

#[test]
fn an_optional_input_says_in_words_that_it_is_until_it_is_connected() {
    let mut ui = UiHarness::restored_in(with_an_optional_input(), None);
    open_project(&mut ui, |root, project| {
        let shot = root.create_shot(project, None, "Lighthouse").unwrap();
        root.add_node(project, shot, "prompt", []);
        root.add_node(project, shot, "styled", []);
    });
    select_the_shot(&mut ui);

    // On the input called style, and not on the required prompt.
    let word = label_rect(&ui, "optional", 0);
    assert_eq!(ui.painted_at("optional").len(), 1);
    let beside = |port| (label_rect(&ui, port, 0).center().y - word.center().y).abs() < 1.0;
    assert!(beside("style") && !beside("prompt"));

    let (from, to) = (output_pin(&ui, "text", 0), input_pin(&ui, "style", 0));
    ui.drag_between(from, to);

    assert_eq!(graph(&ui).1.len(), 1, "it is wired as any input");
    assert!(ui.painted_at("optional").is_empty());
}

/// Where a pin is from the text of its port, in canvas units: the canvas is
/// zoomed, so the labels' height says how many screen points one is.
const PIN: f32 = 9.4;
/// The height of a port's label, in canvas units.
const LABEL_HEIGHT: f32 = 12.0;

/// Opens a project in the workspace after `setup` has built it through the
/// engine, as a project the user made earlier.
fn open_project(ui: &mut UiHarness, setup: impl FnOnce(&TestRoot, ProjectId)) -> ProjectId {
    let (project, bundle, _) = ui.root.create("Pilot", "");
    setup(&ui.root, project);
    reopen(ui, project, &bundle)
}

/// Closes the engine's copy of `project` and opens its bundle in the
/// workspace.
fn reopen(ui: &mut UiHarness, project: ProjectId, bundle: &std::path::Path) -> ProjectId {
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(bundle);
    ui.menu("File", "Open Project…");
    assert!(ui.has("Scenes"), "the project did not show");
    ui.engine_project().0
}

/// A Shot "Lighthouse" with a prompt feeding a Text-to-video Node.
fn wired(root: &TestRoot, project: ProjectId) -> (ShotId, NodeId, NodeId) {
    let shot = root.create_shot(project, None, "Lighthouse").unwrap();
    let prompt = root.add_node(project, shot, "prompt", []);
    let video = root.add_node(project, shot, "text_to_video", []);
    root.connect(project, shot, (prompt, "text"), (video, "prompt"));
    (shot, prompt, video)
}

/// A Shot "Lighthouse" with a prompt, a Text-to-video Node and a Test Tint
/// Node, none of them connected.
fn loose(root: &TestRoot, project: ProjectId) -> ShotId {
    let shot = root.create_shot(project, None, "Lighthouse").unwrap();
    root.add_node(project, shot, "prompt", []);
    root.add_node(project, shot, "text_to_video", []);
    root.add_node(project, shot, "test_tint", []);
    shot
}

/// Opens the Shot preset and selects the Shot "Lighthouse".
fn select_the_shot(ui: &mut UiHarness) {
    ui.click("Shot");
    ui.click("Lighthouse");
    // A Node is drawn once the canvas has measured it.
    ui.harness.run_ok();
}

/// The Nodes of the only Shot the engine holds, and its connections.
fn graph(ui: &UiHarness) -> (Vec<Node>, Vec<Connection>) {
    let storyboard: Storyboard = ui.engine_project().1.project.storyboard;
    let shot = storyboard
        .unplaced
        .iter()
        .chain(storyboard.scenes.iter().flat_map(|scene| &scene.shots))
        .next()
        .expect("a Shot");
    (shot.graph.nodes.clone(), shot.graph.connections.clone())
}

fn node_of_type(ui: &UiHarness, node_type: &str) -> Node {
    graph(ui)
        .0
        .into_iter()
        .find(|node| node.node_type.0 == node_type)
        .unwrap_or_else(|| panic!("no {node_type} Node"))
}

fn revision(ui: &UiHarness) -> Revision {
    ui.engine_project().1.revision
}

/// Where the Node titled `title` is drawn, on its header.
fn header(ui: &UiHarness, title: &str) -> Pos2 {
    let found = ui.painted_at(title);
    assert_eq!(found.len(), 1, "{title:?} is drawn {} times", found.len());
    found[0].center()
}

/// Where a port is, by the text of its label: the Node's `n`th label of
/// that text, counting from the left.
fn label_rect(ui: &UiHarness, text: &str, n: usize) -> egui::Rect {
    let mut found = ui.painted_at(text);
    found.sort_by(|a, b| a.min.x.total_cmp(&b.min.x));
    *found
        .get(n)
        .unwrap_or_else(|| panic!("no label {text:?} number {n}: {found:?}"))
}

/// The pin of the input labelled `text`.
fn input_pin(ui: &UiHarness, text: &str, n: usize) -> Pos2 {
    let rect = label_rect(ui, text, n);
    let zoom = rect.height() / LABEL_HEIGHT;
    pos2(rect.left() - PIN * zoom, rect.center().y)
}

/// The pin of the output labelled `text`. An output's label is aligned right,
/// so it is painted leftwards from what [`label_rect`] has as its left.
fn output_pin(ui: &UiHarness, text: &str, n: usize) -> Pos2 {
    let rect = label_rect(ui, text, n);
    let zoom = rect.height() / LABEL_HEIGHT;
    pos2(rect.left() + PIN * zoom, rect.center().y)
}

#[test]
fn it_asks_for_a_shot_before_drawing_a_graph_and_then_draws_it_with_its_ports() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        wired(root, project);
    });
    ui.click("Shot");
    assert!(ui.has("No Shot selected"));

    ui.click("Lighthouse");

    assert!(!ui.has("No Shot selected"));
    for text in ["Prompt #1", "Text to video #2", "text", "prompt"] {
        assert_eq!(ui.painted_at(text).len(), 1, "{text:?} is drawn once");
    }
}

/// Where the title of each Node is on screen, which moves with the view.
fn view(ui: &UiHarness) -> [egui::Rect; 2] {
    ["Prompt #1", "Text to video #2"].map(|title| ui.painted_at(title)[0])
}

/// At the size the window opens in.
#[test]
fn opening_a_shot_shows_every_node_whole_and_returning_keeps_the_users_view() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        wired(root, project);
        root.create_shot(project, None, "Elsewhere").unwrap();
    });

    select_the_shot(&mut ui);
    // A Node's ports come after its title, once there is room for them.
    ui.wait_until("the Nodes are drawn", |ui| {
        !ui.painted_at("video").is_empty()
    });
    for title in ["Prompt #1", "Text to video #2"] {
        assert!(ui.shows_whole(title), "{title:?} is cut off");
    }
    // Its output is at the last Node's right edge.
    let output = output_pin(&ui, "video", 0).x;
    let edge = ui.rect("Preview Viewport").left();
    assert!(
        output < edge,
        "the output is at {output}, the panel ends at {edge}"
    );
    let opened = view(&ui);
    ui.harness.run_steps(8);
    ui.settle();
    assert_eq!(view(&ui), opened, "it holds still");

    let empty = opened[0].center() - egui::vec2(0.0, 60.0);
    ui.drag_between(empty, empty + egui::vec2(0.0, 90.0));
    let panned = view(&ui);
    assert_ne!(panned, opened, "the user moved the view");

    ui.click("Elsewhere");
    ui.click("Lighthouse");
    ui.harness.run_ok();
    assert_eq!(view(&ui), panned);
}

#[test]
fn the_add_node_menu_lists_the_registered_node_types_and_adds_the_one_picked() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        root.create_shot(project, None, "Lighthouse").unwrap();
    });
    select_the_shot(&mut ui);
    let Ok(Reply::NodeTypes { node_types }) = ui.root.send(Command::ListNodeTypes) else {
        panic!("expected NodeTypes");
    };
    let before = revision(&ui);

    ui.click("Add Node");

    for node_type in &node_types {
        let name = node_type.id.0.replace('_', " ");
        let name = name[..1].to_uppercase() + &name[1..];
        assert!(ui.has(&name), "the menu lacks {name:?}");
    }
    ui.click("Text to video");
    let (nodes, _) = graph(&ui);
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].node_type.0, "text_to_video");
    assert_eq!(revision(&ui), Revision(before.0 + 1));
    ui.settle();
    ui.harness.run_steps(5);
    assert_eq!(ui.painted_at("Text to video #1").len(), 1, "and it shows");
}

#[test]
fn dragging_a_wire_from_an_output_to_a_matching_input_connects_them() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        loose(root, project);
    });
    select_the_shot(&mut ui);
    let (from, to) = (output_pin(&ui, "text", 0), input_pin(&ui, "prompt", 0));

    ui.drag_between(from, to);

    let (_, connections) = graph(&ui);
    let (prompt, video) = (
        node_of_type(&ui, "prompt").id,
        node_of_type(&ui, "text_to_video").id,
    );
    assert_eq!(
        connections,
        [Connection {
            from: PortRef::new(prompt, "text"),
            to: PortRef::new(video, "prompt"),
        }]
    );
}

#[test]
fn a_connection_between_mistyped_ports_is_refused_and_the_reason_shown() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        loose(root, project);
    });
    select_the_shot(&mut ui);
    let before = revision(&ui);
    // A prompt makes text; Test Tint takes frames.
    let (from, to) = (output_pin(&ui, "text", 0), input_pin(&ui, "frames", 0));

    ui.drag_between(from, to);

    assert!(graph(&ui).1.is_empty(), "nothing was connected");
    assert_eq!(revision(&ui), before, "and nothing was sent");
    assert!(
        ui.mentions("Can't connect text to frames"),
        "the reason is shown"
    );
}

#[test]
fn an_asset_source_naming_audio_cannot_be_wired_to_a_picture_input() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        let tone = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../studio-media/tests/fixtures/tone.wav"
        );
        let asset = ParamValue::Asset(root.import(project, tone.into()));
        let shot = root.create_shot(project, None, "Lighthouse").unwrap();
        root.add_node(project, shot, "asset_source", [("asset", asset)]);
        root.add_node(project, shot, "test_tint", []);
    });
    select_the_shot(&mut ui);
    let (from, to) = (output_pin(&ui, "media", 0), input_pin(&ui, "frames", 0));

    ui.drag_between(from, to);

    assert!(graph(&ui).1.is_empty(), "nothing was connected");
    assert!(
        ui.mentions("Can't connect audio to frames"),
        "the reason is shown"
    );
}

/// Drags a wire from an Asset source, naming the fixture `asset` if any, to
/// the first image of an Image-to-video Node.
fn wire_to_first_image<'a>(asset: Option<&str>) -> UiHarness<'a> {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        let shot = root.create_shot(project, None, "Lighthouse").unwrap();
        let source = root.add_node(project, shot, "asset_source", []);
        root.add_node(project, shot, "image_to_video", []);
        if let Some(name) = asset {
            let fixtures = concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../studio-media/tests/fixtures"
            );
            let asset = root.import(project, std::path::Path::new(fixtures).join(name));
            root.apply(Command::SetParam {
                project,
                owner: shot.into(),
                node: source,
                name: "asset".to_owned(),
                value: Some(ParamValue::Asset(asset)),
            })
            .unwrap();
        }
    });
    select_the_shot(&mut ui);
    let (from, to) = (
        output_pin(&ui, "media", 0),
        input_pin(&ui, "first_image", 0),
    );
    ui.drag_between(from, to);
    ui
}

#[test]
fn an_asset_source_is_wired_to_an_image_input_unless_its_asset_is_a_video() {
    for asset in [Some("quadrants.png"), None] {
        let ui = wire_to_first_image(asset);

        let connections = graph(&ui).1;
        let [wire] = &connections[..] else {
            panic!("naming {asset:?}, expected one connection: {connections:?}");
        };
        assert_eq!(wire.from.port, "media");
        assert_eq!(wire.to.port, "first_image");
    }

    let ui = wire_to_first_image(Some("counter-vp9.webm"));

    assert!(graph(&ui).1.is_empty(), "nothing was connected");
    assert!(
        ui.mentions("Can't connect video to image"),
        "the reason is shown"
    );
}

/// The engine puts new Nodes side by side. What compile says is wrong with
/// one is drawn on it, and must not make it cover its own output, or the next
/// Node's input, with the other Node.
#[test]
fn a_node_with_compile_errors_stays_clear_of_the_node_beside_it() {
    for (node_type, output) in [
        ("asset_source", "media"),
        ("text_to_video", "video"),
        ("text_to_image", "image"),
        ("image_to_video", "video"),
        ("test_tint", "video"),
    ] {
        let mut ui = UiHarness::open();
        open_project(&mut ui, |root, project| {
            let shot = root.create_shot(project, None, "Lighthouse").unwrap();
            root.add_node(project, shot, node_type, []);
            root.add_node(project, shot, "test_tint", []);
        });
        select_the_shot(&mut ui);
        let mut errors = ui.harness.query_all_by_label_contains("Node 1's");
        assert!(errors.next().is_some(), "{node_type} shows its error");

        let zoom = label_rect(&ui, output, 0).height() / LABEL_HEIGHT;
        let from = output_pin(&ui, output, 0);
        let to = input_pin(&ui, "frames", usize::from(node_type == "test_tint"));

        assert!(
            from.x + PIN * zoom < to.x,
            "{node_type} reaches {from:?}, and the Node beside it starts at {to:?}"
        );
    }
}

/// A root with the metered test Endpoints, and a Node type `open_ended` that
/// generates video of a length only its Endpoint will know.
fn metered() -> TestRoot {
    TestRoot::with_services(|services| {
        let provider = TestProvider::new(TestProviderConfig {
            metered: true,
            ..TestProviderConfig::default()
        });
        services.providers = Arc::new(ProviderRegistry::new(vec![Arc::new(provider)]));
        let mut node_types = studio_app::nodes::node_types();
        let never_run = |_: &ExecCtx<'_>, _: &Values| -> Result<JobRequest, ExecError> {
            unreachable!("nothing Runs it")
        };
        let open_ended = NodeTypeDescriptor {
            ordered_params: Vec::new(),
            ranges: BTreeMap::new(),
            id: NodeTypeId::new("open_ended"),
            version: NodeVersion::Native(1),
            inputs: vec![PortDecl::new("prompt", PortType::Text)],
            outputs: vec![PortDecl::new("video", PortType::Video)],
            params: BTreeMap::new(),
            added_params: BTreeSet::new(),
            reads_set: false,
            cost: CostClass::Expensive,
            capability: Some(Capability::TextToVideo),
        };
        node_types
            .register(open_ended, Arc::new(JobNode::new(never_run, &["video"])))
            .unwrap();
        services.node_types = Arc::new(node_types);
    })
}

#[test]
fn a_minimum_cost_and_an_unmet_limit_stay_clear_of_the_node_beside_them() {
    let hd = ResolutionChoice::Named(Resolution::new(720).unwrap());
    let too_fine = ("resolution", ParamValue::Resolution(hd));
    for (node_type, param, shown) in [
        ("open_ended", None, "at least $0.00"),
        ("text_to_video", Some(too_fine), "it doesn't offer 720p"),
    ] {
        let mut ui = UiHarness::restored_in(metered(), None);
        open_project(&mut ui, |root, project| {
            let shot = root.create_shot(project, None, "Lighthouse").unwrap();
            let prompt = root.add_node(project, shot, "prompt", []);
            let node = root.add_node(project, shot, node_type, []);
            let beside = root.add_node(project, shot, "test_tint", []);
            root.connect(project, shot, (prompt, "text"), (node, "prompt"));
            root.connect(project, shot, (node, "video"), (beside, "frames"));
            let endpoint = Some(EndpointId(METERED_TEXT_TO_VIDEO_ENDPOINT.to_owned()));
            root.apply(Command::PinEndpoint {
                project,
                owner: shot.into(),
                node,
                endpoint,
            })
            .unwrap();
            if let Some((name, value)) = param {
                root.apply(Command::SetParam {
                    project,
                    owner: shot.into(),
                    node,
                    name: name.to_owned(),
                    value: Some(value),
                })
                .unwrap();
            }
        });
        select_the_shot(&mut ui);
        let mut says = ui.harness.query_all_by_label_contains(shown);
        assert!(says.next().is_some(), "{node_type} says {shown:?}");

        let zoom = label_rect(&ui, "frames", 0).height() / LABEL_HEIGHT;
        let from = output_pin(&ui, "video", 0);
        let to = input_pin(&ui, "frames", 0);

        assert!(
            from.x + PIN * zoom < to.x,
            "{node_type} reaches {from:?}, and the Node beside it starts at {to:?}"
        );
    }
}

#[test]
fn right_clicking_a_connected_input_disconnects_it() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        wired(root, project);
    });
    select_the_shot(&mut ui);
    assert_eq!(graph(&ui).1.len(), 1);

    ui.secondary_click_at(input_pin(&ui, "prompt", 0));

    assert!(graph(&ui).1.is_empty());
}

#[test]
fn a_drag_moves_a_node_in_one_undoable_step() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        wired(root, project);
    });
    select_the_shot(&mut ui);
    let original = node_of_type(&ui, "prompt").editor;
    let before = revision(&ui);

    ui.drag_between(
        header(&ui, "Prompt #1"),
        header(&ui, "Prompt #1") + egui::vec2(60.0, 90.0),
    );

    let moved = node_of_type(&ui, "prompt").editor;
    assert_eq!(
        revision(&ui),
        Revision(before.0 + 1),
        "one command, not one per pixel"
    );
    assert!(moved.position.x > original.position.x + 20, "{moved:?}");
    assert!(moved.position.y > original.position.y + 20, "{moved:?}");
    assert_eq!(
        node_of_type(&ui, "text_to_video").editor.position,
        wired_positions().1,
        "the other Node stayed where it was"
    );

    ui.command(Key::Z);

    assert_eq!(node_of_type(&ui, "prompt").editor, original, "one undo");
    // And the canvas follows what the project says.
    ui.settle();
    let drawn = ui.painted_at("Prompt #1");
    assert_eq!(drawn.len(), 1);
}

/// Where the engine puts the first two Nodes of a graph.
fn wired_positions() -> (studio_core::EditorPosition, studio_core::EditorPosition) {
    (
        studio_core::EditorPosition { x: 0, y: 0 },
        studio_core::EditorPosition { x: 320, y: 0 },
    )
}

#[test]
fn a_node_is_deleted_with_its_connections_by_the_delete_key() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        wired(root, project);
    });
    select_the_shot(&mut ui);

    ui.click_at(header(&ui, "Text to video #2"));
    assert!(matches!(
        ui.harness.state().selection(),
        Selection::Node { .. }
    ));
    ui.harness.key_press(Key::Delete);
    ui.settle();

    let (nodes, connections) = graph(&ui);
    assert_eq!(
        nodes
            .iter()
            .map(|n| n.node_type.0.as_str())
            .collect::<Vec<_>>(),
        ["prompt"]
    );
    assert!(connections.is_empty());
    assert!(matches!(ui.harness.state().selection(), Selection::Shot(_)));
}

#[test]
fn a_node_is_deleted_from_its_menu() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        wired(root, project);
    });
    select_the_shot(&mut ui);

    ui.secondary_click_at(header(&ui, "Prompt #1"));
    ui.click("Delete Node");

    assert_eq!(graph(&ui).0.len(), 1);
    assert_eq!(
        node_of_type(&ui, "text_to_video").node_type.0,
        "text_to_video"
    );
}

#[test]
fn collapsing_and_commenting_are_stored_and_survive_reopening_the_project() {
    let mut ui = UiHarness::open();
    let project = open_project(&mut ui, |root, project| {
        wired(root, project);
    });
    let bundle = {
        let Ok(Reply::OpenProjects { projects }) = ui.root.send(Command::ListOpenProjects) else {
            panic!("expected OpenProjects");
        };
        projects[0].bundle.clone()
    };
    select_the_shot(&mut ui);

    ui.secondary_click_at(header(&ui, "Prompt #1"));
    ui.click("Edit comment");
    let comment = ui.harness.get_by_label("Comment on Prompt #1");
    comment.focus();
    comment.type_text("Keep the dusk");
    ui.settle();
    // Letting go of the text box stores the comment.
    ui.click("Lighthouse");
    ui.secondary_click_at(header(&ui, "Prompt #1"));
    ui.click("Collapse");

    let stored: NodeEditor = node_of_type(&ui, "prompt").editor;
    assert_eq!(stored.comment.as_deref(), Some("Keep the dusk"));
    assert!(stored.collapsed);
    assert!(!node_of_type(&ui, "text_to_video").editor.collapsed);

    ui.menu("File", "Close Project");
    reopen_closed(&mut ui, &bundle);
    let _ = project;
    ui.click("Lighthouse");
    ui.settle();
    ui.harness.run_steps(5);

    let after = node_of_type(&ui, "prompt").editor;
    assert_eq!(after, stored);
    assert_eq!(
        ui.painted_at("Prompt #1").len(),
        1,
        "drawn again, collapsed"
    );
    assert!(
        ui.painted_at("text").is_empty(),
        "a collapsed Node shows no ports"
    );
}

/// Opens `bundle` through the dialog, after the workspace closed it.
fn reopen_closed(ui: &mut UiHarness, bundle: &std::path::Path) {
    ui.dialogs.answer(bundle);
    ui.menu("File", "Open Project…");
    assert!(ui.has("Scenes"), "the project did not show");
}

#[test]
fn a_node_the_engine_changes_elsewhere_is_drawn_where_the_project_has_it() {
    let mut ui = UiHarness::open();
    let project = open_project(&mut ui, |root, project| {
        wired(root, project);
    });
    select_the_shot(&mut ui);
    let shot = ui.engine_project().1.project.storyboard.unplaced[0].id;
    let prompt = node_of_type(&ui, "prompt").id;
    let before = header(&ui, "Prompt #1");

    // Another client moves it; undo of this window's own edits is not involved.
    ui.root
        .apply(Command::SetNodeEditor {
            project,
            owner: shot.into(),
            nodes: vec![studio_core::api::NodeEditorUpdate {
                node: prompt,
                editor: NodeEditor {
                    position: studio_core::EditorPosition { x: 120, y: 100 },
                    ..NodeEditor::default()
                },
            }],
        })
        .unwrap();
    ui.hover("Lighthouse");
    ui.settle();

    let after = header(&ui, "Prompt #1");
    // By 120 and 100 canvas units, at whatever the zoom is.
    let moved = after - before;
    assert!(moved.y > 50.0, "{moved:?}");
    assert!((moved.x / moved.y - 1.2).abs() < 0.02, "{moved:?}");
    let _ = Role::Button;
}
