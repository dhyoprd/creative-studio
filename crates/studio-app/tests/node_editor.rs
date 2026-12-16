//! Ticket #75, API side: the Node type query and Node editor metadata, as one
//! walk written against a [`Studio`] and run in process and over JSON-RPC
//! against the real `studio-app --headless`.

mod common;

use std::collections::BTreeMap;
use std::path::Path;

use common::TestRoot;
use common::headless::Headless;
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, NodeEditorUpdate, Reply, Request};
use studio_core::{
    Capability, CostClass, EditRate, EditorPosition, Format, NodeEditor, NodeId, NodeTypeId,
    ParamValue, PortType, ProjectId, ShotId,
};

fn send(studio: &mut dyn Studio, command: Command) -> Reply {
    studio
        .request(Request::new(command))
        .unwrap_or_else(|error| panic!("refused: {error}"))
}

fn walk(studio: &mut dyn Studio, bundles: &Path) {
    let Reply::NodeTypes { node_types } = send(studio, Command::ListNodeTypes) else {
        panic!("expected NodeTypes");
    };
    let video = node_types
        .iter()
        .find(|t| t.id == NodeTypeId::new("text_to_video"))
        .expect("Text-to-video is registered");
    assert_eq!(video.inputs.len(), 1);
    assert_eq!(video.inputs[0].name, "prompt");
    assert_eq!(video.inputs[0].ty, PortType::Text);
    assert_eq!(video.outputs[0].ty, PortType::Video);
    assert_eq!(video.cost, CostClass::Expensive);
    assert_eq!(video.capability, Some(Capability::TextToVideo));
    assert!(
        matches!(video.params.get("duration"), Some(ParamValue::Rational(_))),
        "a param with its default: {:?}",
        video.params
    );
    let ids: Vec<_> = node_types.iter().map(|t| t.id.clone()).collect();
    let mut sorted = ids.clone();
    sorted.sort();
    assert_eq!(ids, sorted, "in id order");

    let Reply::Opened { project, .. } = send(
        studio,
        Command::CreateProject {
            path: bundles.to_owned(),
            name: "Layout".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(128, 96).unwrap(),
        },
    ) else {
        panic!("expected Opened");
    };
    let Reply::ShotCreated { shot, .. } = send(
        studio,
        Command::CreateShot {
            project,
            name: "Lighthouse".to_owned(),
            scene: None,
            index: None,
        },
    ) else {
        panic!("expected ShotCreated");
    };
    let node = |studio: &mut dyn Studio, node_type: &str| {
        let Reply::NodeAdded { node, .. } = send(
            studio,
            Command::AddNode {
                project,
                shot,
                node_type: NodeTypeId::new(node_type),
                params: BTreeMap::new(),
            },
        ) else {
            panic!("expected NodeAdded");
        };
        node
    };
    let (prompt, video) = (node(studio, "prompt"), node(studio, "text_to_video"));
    let before = editors(studio, project, shot);
    assert_eq!(before.len(), 2);

    let moved = NodeEditor {
        position: EditorPosition { x: 320, y: -64 },
        collapsed: true,
        comment: Some("Dusk".to_owned()),
    };
    let reply = send(
        studio,
        Command::SetNodeEditor {
            project,
            shot,
            nodes: vec![
                NodeEditorUpdate {
                    node: prompt,
                    editor: moved.clone(),
                },
                NodeEditorUpdate {
                    node: video,
                    editor: NodeEditor::default(),
                },
            ],
        },
    );
    assert!(matches!(reply, Reply::Applied { .. }), "{reply:?}");
    let after = editors(studio, project, shot);
    assert_eq!(after[&prompt], moved);
    assert_eq!(after[&video], NodeEditor::default());

    send(studio, Command::Undo { project });
    assert_eq!(editors(studio, project, shot), before, "one undo step");
}

fn editors(
    studio: &mut dyn Studio,
    project: ProjectId,
    shot: ShotId,
) -> BTreeMap<NodeId, NodeEditor> {
    let Reply::Snapshot { snapshot } = send(studio, Command::Snapshot { project }) else {
        panic!("expected Snapshot");
    };
    snapshot
        .project
        .storyboard
        .shot(shot)
        .unwrap()
        .graph
        .nodes
        .iter()
        .map(|node| (node.id, node.editor.clone()))
        .collect()
}

#[test]
fn node_types_and_editor_metadata_work_in_process() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);

    walk(&mut studio, root.bundles());
}

#[test]
fn node_types_and_editor_metadata_work_over_json_rpc() {
    let engine = Headless::start();
    let mut client = engine.client();

    walk(&mut client, &engine.bundles());
}
