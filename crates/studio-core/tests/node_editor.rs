//! Node editor metadata and the Node type query, through the engine's public
//! API with small fake Node types injected as the composition root would.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use studio_core::api::{Command, Event, Mutation, NodeEditorUpdate, Reply, Request};
use studio_core::{
    Capability, CostClass, EditRate, EditorPosition, Engine, Error, ExecCtx, ExecError, Executor,
    Format, NodeEditor, NodeId, NodeRegistry, NodeTypeDescriptor, NodeTypeId, NodeVersion,
    ParamValue, PortDecl, PortType, ProjectId, Revision, Services, ShotId, Value, Values,
};

struct Quiet;

impl Executor for Quiet {
    fn execute(&self, _: &ExecCtx<'_>, _: &Values) -> Result<Values, ExecError> {
        Ok(Values::from([(
            "text".to_owned(),
            Value::Text("done".to_owned()),
        )]))
    }
}

fn prompt() -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new("prompt"),
        version: NodeVersion::Native(1),
        inputs: Vec::new(),
        outputs: vec![PortDecl::new("text", PortType::Text)],
        params: BTreeMap::from([("text".to_owned(), ParamValue::Text(String::new()))]),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Cheap,
        capability: None,
    }
}

fn text_to_video() -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new("text_to_video"),
        version: NodeVersion::Native(1),
        inputs: vec![PortDecl::new("prompt", PortType::Text)],
        outputs: vec![PortDecl::new("video", PortType::Video)],
        params: BTreeMap::new(),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::TextToVideo),
    }
}

fn engine(cache: &Path) -> Engine {
    let mut node_types = NodeRegistry::default();
    // Registered out of id order, to see the list come back in it.
    for descriptor in [text_to_video(), prompt()] {
        node_types.register(descriptor, Arc::new(Quiet)).unwrap();
    }
    Engine::new(Services {
        node_types: Arc::new(node_types),
        ..Services::bare(cache.to_owned())
    })
}

fn send(engine: &Engine, command: Command) -> Result<Reply, Error> {
    engine.request(Request::new(command))
}

struct Fixture {
    engine: Engine,
    _bundles: tempfile::TempDir,
    _cache: tempfile::TempDir,
    project: ProjectId,
    shot: ShotId,
    revision: Revision,
}

impl Fixture {
    fn new() -> Fixture {
        let (cache, bundles) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let engine = engine(cache.path());
        let Ok(Reply::Opened { project, .. }) = send(
            &engine,
            Command::CreateProject {
                path: bundles.path().to_owned(),
                name: "Pilot".to_owned(),
                script: String::new(),
                edit_rate: EditRate::new(24, 1).unwrap(),
                primary_format: Format::new(1080, 1920).unwrap(),
            },
        ) else {
            panic!("expected Opened");
        };
        let Ok(Reply::ShotCreated { shot, revision }) = send(
            &engine,
            Command::CreateShot {
                project,
                name: "Lighthouse".to_owned(),
                scene: None,
                index: None,
            },
        ) else {
            panic!("expected ShotCreated");
        };
        Fixture {
            engine,
            _bundles: bundles,
            _cache: cache,
            project,
            shot,
            revision,
        }
    }

    fn add(&mut self, node_type: &str) -> NodeId {
        let Ok(Reply::NodeAdded { node, revision }) = send(
            &self.engine,
            Command::AddNode {
                project: self.project,
                owner: self.shot.into(),
                node_type: NodeTypeId::new(node_type),
                params: BTreeMap::new(),
            },
        ) else {
            panic!("expected NodeAdded");
        };
        self.revision = revision;
        node
    }

    fn set(&mut self, nodes: Vec<(NodeId, NodeEditor)>) -> Result<Revision, Error> {
        let nodes = nodes
            .into_iter()
            .map(|(node, editor)| NodeEditorUpdate { node, editor })
            .collect();
        let reply = send(
            &self.engine,
            Command::SetNodeEditor {
                project: self.project,
                owner: self.shot.into(),
                nodes,
            },
        )?;
        let Reply::Applied { revision } = reply else {
            panic!("expected Applied, got {reply:?}");
        };
        self.revision = revision;
        Ok(revision)
    }

    /// The editor metadata of every Node of the Shot, by Node.
    fn editors(&self) -> BTreeMap<NodeId, NodeEditor> {
        let Ok(Reply::Snapshot { snapshot }) = send(
            &self.engine,
            Command::Snapshot {
                project: self.project,
            },
        ) else {
            panic!("expected Snapshot");
        };
        snapshot
            .project
            .storyboard
            .shot(self.shot)
            .unwrap()
            .graph
            .nodes
            .iter()
            .map(|node| (node.id, node.editor.clone()))
            .collect()
    }
}

fn at(x: i32, y: i32) -> NodeEditor {
    NodeEditor {
        position: EditorPosition { x, y },
        ..NodeEditor::default()
    }
}

#[test]
fn the_node_types_are_listed_with_their_ports_params_cost_and_capability() {
    let cache = tempfile::tempdir().unwrap();
    let engine = engine(cache.path());

    let Ok(Reply::NodeTypes { node_types }) = send(&engine, Command::ListNodeTypes) else {
        panic!("expected NodeTypes");
    };

    assert_eq!(node_types, [prompt(), text_to_video()], "in id order");
    let json = serde_json::to_value(&node_types[1]).unwrap();
    assert_eq!(
        json["inputs"][0],
        serde_json::json!({"name": "prompt", "ty": "text"})
    );
    assert_eq!(json["cost"], "expensive");
    assert_eq!(json["capability"], "text_to_video");
}

#[test]
fn listing_node_types_is_about_the_engine_so_it_expects_no_revision() {
    let cache = tempfile::tempdir().unwrap();
    let engine = engine(cache.path());

    let refused = engine.request(Request::new(Command::ListNodeTypes).expecting(Revision(1)));

    assert!(
        matches!(refused, Err(Error::InvalidRequest { .. })),
        "{refused:?}"
    );
}

#[test]
fn a_new_node_lands_where_no_other_node_is() {
    let mut f = Fixture::new();
    let nodes: Vec<_> = (0..6).map(|_| f.add("prompt")).collect();

    let editors = f.editors();

    let distinct: std::collections::BTreeSet<_> = nodes
        .iter()
        .map(|n| (editors[n].position.x, editors[n].position.y))
        .collect();
    assert_eq!(distinct.len(), nodes.len(), "{editors:?}");
}

#[test]
fn editor_metadata_is_set_for_several_nodes_at_once_in_one_revision() {
    let mut f = Fixture::new();
    let (a, b) = (f.add("prompt"), f.add("text_to_video"));
    let before = f.revision;
    let events = f.engine.subscribe();
    let note = NodeEditor {
        position: EditorPosition { x: 40, y: -12 },
        collapsed: true,
        comment: Some("Keep the dusk".to_owned()),
    };

    let after = f.set(vec![(a, note.clone()), (b, at(500, 80))]).unwrap();

    assert_eq!(after, Revision(before.0 + 1));
    assert_eq!(f.editors()[&a], note);
    assert_eq!(f.editors()[&b], at(500, 80));
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Changed { what: Mutation::SetNodeEditor, revision, .. }) if revision == after
    ));
}

#[test]
fn setting_editor_metadata_is_one_undo_step_and_redo_reapplies_it() {
    let mut f = Fixture::new();
    let (a, b) = (f.add("prompt"), f.add("prompt"));
    let original = f.editors();

    f.set(vec![(a, at(10, 10)), (b, at(20, 20))]).unwrap();
    let moved = f.editors();
    send(&f.engine, Command::Undo { project: f.project }).unwrap();
    let undone = f.editors();
    send(&f.engine, Command::Redo { project: f.project }).unwrap();

    assert_ne!(moved, original);
    assert_eq!(undone, original, "both Nodes revert in one step");
    assert_eq!(f.editors(), moved);
}

#[test]
fn a_set_naming_a_missing_node_changes_nothing_not_even_the_others() {
    let mut f = Fixture::new();
    let a = f.add("prompt");
    let (original, revision) = (f.editors(), f.revision);

    let refused = f.set(vec![(a, at(5, 5)), (NodeId(99), at(6, 6))]);

    assert_eq!(refused, Err(Error::NodeNotFound { node: NodeId(99) }));
    assert_eq!(f.editors(), original);
    assert_eq!(f.revision, revision);
}

#[test]
fn a_set_needs_a_node_and_names_each_node_once() {
    let mut f = Fixture::new();
    let a = f.add("prompt");
    let original = f.editors();

    for nodes in [Vec::new(), vec![(a, at(1, 1)), (a, at(2, 2))]] {
        let refused = f.set(nodes);
        assert!(
            matches!(refused, Err(Error::InvalidArgument { .. })),
            "{refused:?}"
        );
    }

    assert_eq!(f.editors(), original);
}

#[test]
fn a_blank_comment_is_no_comment() {
    let mut f = Fixture::new();
    let a = f.add("prompt");

    f.set(vec![(
        a,
        NodeEditor {
            comment: Some("  ".to_owned()),
            ..at(3, 4)
        },
    )])
    .unwrap();

    assert_eq!(f.editors()[&a], at(3, 4));
}

#[test]
fn editor_metadata_survives_closing_and_reopening_the_project() {
    let mut f = Fixture::new();
    let a = f.add("prompt");
    let note = NodeEditor {
        position: EditorPosition { x: -7, y: 31 },
        collapsed: true,
        comment: Some("Warmer".to_owned()),
    };
    f.set(vec![(a, note.clone())]).unwrap();
    let Ok(Reply::OpenProjects { projects }) = send(&f.engine, Command::ListOpenProjects) else {
        panic!("expected OpenProjects");
    };
    let bundle = projects[0].bundle.clone();
    send(&f.engine, Command::CloseProject { project: f.project }).unwrap();

    let Ok(Reply::Opened { project, .. }) = send(&f.engine, Command::OpenProject { path: bundle })
    else {
        panic!("expected Opened");
    };
    f.project = project;

    assert_eq!(f.editors()[&a], note);
}

#[test]
fn a_graph_stored_before_editor_metadata_still_loads_with_default_metadata() {
    let stored: studio_core::Node =
        serde_json::from_str(r#"{"id":3,"node_type":"prompt"}"#).unwrap();

    assert_eq!(stored.editor, NodeEditor::default());
}
