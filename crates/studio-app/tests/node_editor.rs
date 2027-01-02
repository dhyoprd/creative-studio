//! Ticket #75, API side: the Node type query and Node editor metadata, as one
//! walk written against a [`Studio`] and run in process and over JSON-RPC
//! against the real `studio-app --headless`.

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use common::TestRoot;
use common::headless::Headless;
use common::studio::{InProcess, Studio};
use studio_app::ServerConfig;
use studio_app::headless::Server;
use studio_core::api::{Command, NodeEditorUpdate, Reply, Request};
use studio_core::{
    Capability, CostClass, EditRate, EditorPosition, Format, NodeEditor, NodeId, NodeTypeId,
    ParamValue, PortDecl, PortType, ProjectId, ShotId,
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
    let inputs: Vec<_> = video.inputs.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(
        inputs,
        ["prompt", "camera", "audio", "depth", "pose", "edges"]
    );
    assert_eq!(video.inputs[0].ty, PortType::Text);
    assert!(!video.inputs[0].optional);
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
                owner: shot.into(),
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
            owner: shot.into(),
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

/// An engine whose Text to video also takes a `style`, or none.
fn with_an_optional_input() -> TestRoot {
    TestRoot::with_services(|services| {
        let mut node_types = studio_core::NodeRegistry::default();
        let first = studio_app::nodes::node_types();
        for descriptor in first.descriptors() {
            let executor = first.executor(&descriptor.id).unwrap().clone();
            let mut descriptor = descriptor.clone();
            if descriptor.id.0 == "text_to_video" {
                let style = PortDecl::optional("style", PortType::Text);
                descriptor.inputs.push(style);
            }
            node_types.register(descriptor, executor).unwrap();
        }
        services.node_types = Arc::new(node_types);
    })
}

#[test]
fn a_client_sees_which_inputs_are_optional_over_both_transports() {
    let root = with_an_optional_input();
    let config = ServerConfig {
        port: 0,
        token_file: root.dir().join("engine.token"),
    };
    let server = Server::bind(root.engine.clone(), &config).unwrap();
    let address = server.local_addr().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    // It serves until it is dropped, with the runtime.
    runtime.spawn(server.serve());
    let token = std::fs::read_to_string(&config.token_file).unwrap();
    let mut over_json_rpc = common::wire::connect(address, token.trim());
    let mut in_process = InProcess::new(&root.engine);

    for studio in [&mut in_process as &mut dyn Studio, &mut over_json_rpc] {
        let Reply::NodeTypes { node_types } = send(studio, Command::ListNodeTypes) else {
            panic!("expected NodeTypes");
        };
        let optional: Vec<(&str, &str)> = node_types
            .iter()
            .flat_map(|t| t.inputs.iter().map(move |input| (t, input)))
            .filter(|(_, input)| input.optional)
            .map(|(t, input)| (t.id.0.as_str(), input.name.as_str()))
            .collect();
        assert_eq!(
            optional,
            [
                ("image_to_3d", "left"),
                ("image_to_3d", "back"),
                ("image_to_3d", "right"),
                ("image_to_video", "camera"),
                ("image_to_video", "audio"),
                ("image_to_video", "depth"),
                ("image_to_video", "pose"),
                ("image_to_video", "edges"),
                ("mix", "audio_1"),
                ("mix", "audio_2"),
                ("mix", "audio_3"),
                ("mix", "audio_4"),
                ("mix", "audio_5"),
                ("mix", "audio_6"),
                ("mix", "audio_7"),
                ("mix", "audio_8"),
                ("talking_video", "prompt"),
                ("text_to_image", "depth"),
                ("text_to_image", "pose"),
                ("text_to_image", "edges"),
                ("text_to_video", "camera"),
                ("text_to_video", "audio"),
                ("text_to_video", "depth"),
                ("text_to_video", "pose"),
                ("text_to_video", "edges"),
                ("text_to_video", "style"),
                ("video_to_audio", "prompt"),
            ]
        );
    }
}
