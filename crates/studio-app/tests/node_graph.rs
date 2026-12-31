//! Ticket #46: authoring a Shot's Node Graph and compiling it, routed to the
//! test Provider's Endpoint, through the in-process Command/Event API of the
//! test composition root.

mod common;

use std::collections::BTreeMap;

use common::TestRoot;
use studio_core::api::{Command, Event, Mutation, Reply};
use studio_core::{
    CompileError, EditRate, EndpointId, Error, ExecutionDag, Format, ModelId, NodeGraph, NodeId,
    NodeTypeId, ParamValue, PortRef, ProjectId, Rational, Revision, ShotId,
};

const TEST_ENDPOINT: &str = "test/text-to-video";

struct Shot<'a> {
    root: &'a TestRoot,
    project: ProjectId,
    shot: ShotId,
}

impl<'a> Shot<'a> {
    /// An unplaced Shot in a new 1080×1920, 24 fps project.
    fn new(root: &'a TestRoot) -> Self {
        let (project, _, _) = root.create("Pilot", "");
        let shot = root.create_shot(project, None, "Lighthouse").unwrap();
        Shot {
            root,
            project,
            shot,
        }
    }

    fn add(&self, node_type: &str) -> Result<NodeId, Error> {
        match self.root.send(Command::AddNode {
            project: self.project,
            owner: self.shot.into(),
            node_type: NodeTypeId::new(node_type),
            params: BTreeMap::new(),
        })? {
            Reply::NodeAdded { node, .. } => Ok(node),
            other => panic!("expected NodeAdded, got {other:?}"),
        }
    }

    fn connect(&self, from: NodeId, out: &str, to: NodeId, input: &str) -> Command {
        Command::Connect {
            project: self.project,
            owner: self.shot.into(),
            from: PortRef::new(from, out),
            to: PortRef::new(to, input),
        }
    }

    fn set_text(&self, node: NodeId, param: &str, text: &str) -> Command {
        Command::SetParam {
            project: self.project,
            owner: self.shot.into(),
            node,
            name: param.to_owned(),
            value: Some(ParamValue::Text(text.to_owned())),
        }
    }

    fn output(&self, node: NodeId) -> Command {
        Command::SetOutputNode {
            project: self.project,
            owner: self.shot.into(),
            node,
            output: true,
        }
    }

    fn pin(&self, node: NodeId, endpoint: &str) -> Command {
        Command::PinEndpoint {
            project: self.project,
            owner: self.shot.into(),
            node,
            endpoint: Some(EndpointId(endpoint.to_owned())),
        }
    }

    fn apply(&self, command: Command) -> Result<Revision, Error> {
        self.root.apply(command)
    }

    fn compile(&self) -> Result<ExecutionDag, Error> {
        match self.root.send(Command::Compile {
            project: self.project,
            owner: self.shot.into(),
        })? {
            Reply::Compiled { dag, .. } => Ok(dag),
            other => panic!("expected Compiled, got {other:?}"),
        }
    }

    fn graph(&self) -> NodeGraph {
        let storyboard = self.root.storyboard(self.project);
        storyboard.shot(self.shot).expect("the Shot").graph.clone()
    }

    /// A prompt feeding a Text-to-video Output Node; returns (prompt, video).
    fn prompt_to_video(&self) -> (NodeId, NodeId) {
        let prompt = self.add("prompt").unwrap();
        let video = self.add("text_to_video").unwrap();
        self.apply(self.set_text(prompt, "text", "A lighthouse at dusk"))
            .unwrap();
        self.apply(self.connect(prompt, "text", video, "prompt"))
            .unwrap();
        self.apply(self.output(video)).unwrap();
        (prompt, video)
    }
}

#[test]
fn compiling_a_prompt_feeding_text_to_video_routes_to_the_test_provider_and_runs_nothing() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let (prompt, video) = shot.prompt_to_video();
    let before = root.snapshot(shot.project);
    let events = root.engine.subscribe();

    let dag = shot.compile().unwrap();

    assert_eq!(
        (dag.owner, dag.revision),
        (shot.shot.into(), before.revision)
    );
    let order: Vec<_> = dag.nodes.iter().map(|n| n.id).collect();
    assert_eq!(order, [prompt, video]);
    let endpoint = dag.nodes[1].endpoint.as_ref().expect("a routed Endpoint");
    assert_eq!(endpoint.id, EndpointId(TEST_ENDPOINT.into()));
    assert!(endpoint.est_cost_usd > 0.0);
    assert_eq!(dag.est_cost_usd, endpoint.est_cost_usd);
    assert!(dag.nodes[1].output);
    assert_eq!(dag.nodes[0].endpoint, None);
    let params = &dag.nodes[1].params;
    assert_eq!(
        params.get("frame_size"),
        Some(&ParamValue::FrameSize(Format::new(1080, 1920).unwrap()))
    );
    assert_eq!(
        params.get("edit_rate"),
        Some(&ParamValue::EditRate(EditRate::new(24, 1).unwrap()))
    );
    assert_eq!(
        params.get("duration"),
        Some(&ParamValue::Rational(Rational::whole(4)))
    );
    // Compiling is a query: nothing changed and nothing ran.
    assert_eq!(root.snapshot(shot.project), before);
    assert_eq!(events.try_iter().count(), 0);
}

#[test]
fn a_node_pinned_to_the_test_endpoint_compiles_to_it() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let (_, video) = shot.prompt_to_video();

    shot.apply(shot.pin(video, TEST_ENDPOINT)).unwrap();

    let dag = shot.compile().unwrap();
    let endpoint = dag.nodes[1].endpoint.as_ref().unwrap();
    assert_eq!(endpoint.id, EndpointId(TEST_ENDPOINT.into()));
}

#[test]
fn compile_reports_every_error_of_the_graph_at_once() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let prompt = shot.add("prompt").unwrap();
    let video = shot.add("text_to_video").unwrap();
    shot.apply(shot.pin(video, "retired/model")).unwrap();
    shot.apply(shot.output(prompt)).unwrap();
    let mystery = shot.add("mystery").unwrap();

    let compiled = shot.compile();

    let Err(Error::GraphInvalid {
        owner: failed,
        errors,
    }) = compiled
    else {
        panic!("expected GraphInvalid, got {compiled:?}");
    };
    assert_eq!(failed, shot.shot.into());
    assert_eq!(
        errors,
        [
            CompileError::OutputNodeNotMedia { node: prompt },
            CompileError::UnconnectedInput {
                node: video,
                port: "prompt".into(),
            },
            CompileError::UnknownEndpoint {
                node: video,
                endpoint: EndpointId("retired/model".into()),
            },
            CompileError::UnknownNodeType {
                node: mystery,
                node_type: NodeTypeId::new("mystery"),
            },
        ]
    );
}

/// Applies one of each Node Graph mutation, returning what each was.
fn every_mutation(shot: &Shot) -> Vec<Mutation> {
    let prompt = shot.add("prompt").unwrap();
    let video = shot.add("text_to_video").unwrap();
    let spare = shot.add("prompt").unwrap();
    for command in [
        shot.set_text(prompt, "text", "A lighthouse at dusk"),
        shot.connect(prompt, "text", video, "prompt"),
        shot.output(video),
        shot.pin(video, TEST_ENDPOINT),
        Command::SetNodeRouting {
            project: shot.project,
            owner: shot.shot.into(),
            node: video,
            model: Some(ModelId("test-procedural".into())),
            allow_other_models: true,
        },
        Command::Disconnect {
            project: shot.project,
            owner: shot.shot.into(),
            from: PortRef::new(prompt, "text"),
            to: PortRef::new(video, "prompt"),
        },
        shot.connect(spare, "text", video, "prompt"),
        Command::RemoveNode {
            project: shot.project,
            owner: shot.shot.into(),
            node: spare,
        },
        Command::SetParam {
            project: shot.project,
            owner: shot.shot.into(),
            node: prompt,
            name: "text".into(),
            value: None,
        },
    ] {
        shot.apply(command).unwrap();
    }
    use Mutation::*;
    vec![
        AddNode,
        AddNode,
        AddNode,
        SetParam,
        Connect,
        SetOutputNode,
        PinEndpoint,
        SetNodeRouting,
        Disconnect,
        Connect,
        RemoveNode,
        SetParam,
    ]
}

#[test]
fn every_graph_mutation_bumps_the_revision_and_emits_a_change() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let start = root.snapshot(shot.project).revision;
    let events = root.engine.subscribe();

    let expected = every_mutation(&shot);

    let changes: Vec<_> = events
        .try_iter()
        .map(|event| match event {
            Event::Changed { revision, what, .. } => (revision, what),
            other => panic!("expected only changed events, got {other:?}"),
        })
        .collect();
    let revisions = (start.0 + 1..).map(Revision);
    assert_eq!(changes, revisions.zip(expected).collect::<Vec<_>>());
}

#[test]
fn every_graph_mutation_undoes_back_to_an_empty_graph_and_redoes_forward() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let count = every_mutation(&shot).len();
    let done = shot.graph();
    let mut states = vec![done.clone()];
    for _ in 0..count {
        root.undo(shot.project).unwrap();
        states.push(shot.graph());
    }

    assert_eq!(states.last().unwrap().nodes, []);
    for state in states.iter().rev().skip(1) {
        root.redo(shot.project).unwrap();
        assert_eq!(&shot.graph(), state);
    }
    assert_eq!(shot.graph(), done);
    let distinct: std::collections::HashSet<_> = states.iter().map(|s| format!("{s:?}")).collect();
    assert_eq!(distinct.len(), count + 1, "every step changed the graph");
}

#[test]
fn a_removed_node_comes_back_with_its_connections_and_its_id_is_never_reused() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    shot.prompt_to_video();
    let with_prompt = shot.graph();
    let prompt = with_prompt.nodes[0].id;

    shot.apply(Command::RemoveNode {
        project: shot.project,
        owner: shot.shot.into(),
        node: prompt,
    })
    .unwrap();
    let removed = shot.graph();
    let next = shot.add("prompt").unwrap();
    root.undo(shot.project).unwrap();
    root.undo(shot.project).unwrap();

    assert_eq!(removed.connections, []);
    let restored = shot.graph();
    assert_eq!(
        (restored.nodes, restored.connections),
        (with_prompt.nodes.clone(), with_prompt.connections)
    );
    let after_undo = shot.add("prompt").unwrap();
    let ids: Vec<_> = with_prompt.nodes.iter().map(|n| n.id).collect();
    assert!(!ids.contains(&next) && !ids.contains(&after_undo) && after_undo != next);
}

#[test]
fn the_node_graph_is_stored_as_one_json_document_in_the_api_form_and_survives_reopening() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    shot.prompt_to_video();
    let graph = shot.graph();
    let id = shot.shot;
    let bundle = root.bundles().join("Pilot.studio");
    let root = root.restart();

    let database = common::database_in(&bundle);
    let conn = rusqlite::Connection::open(&database[0]).unwrap();
    let stored: String = conn
        .query_row(
            "SELECT node_graph FROM shot WHERE id = ?1",
            [id.0 as i64],
            |row| row.get(0),
        )
        .unwrap();
    drop(conn);
    let (project, _) = root.open(&bundle).unwrap();

    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stored).unwrap(),
        serde_json::to_value(&graph).unwrap()
    );
    let reopened = root.storyboard(project);
    assert_eq!(reopened.shot(id).unwrap().graph, graph);
}

#[test]
fn a_refused_graph_mutation_changes_nothing_and_emits_nothing() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let (prompt, video) = shot.prompt_to_video();
    let before = root.snapshot(shot.project);
    let events = root.engine.subscribe();
    let gone = NodeId(99);

    let refusals = [
        (
            shot.connect(prompt, "text", video, "prompt"),
            Error::InputAlreadyConnected {
                input: PortRef::new(video, "prompt"),
                from: PortRef::new(prompt, "text"),
            },
        ),
        (
            shot.connect(gone, "text", video, "prompt"),
            Error::NodeNotFound { node: gone },
        ),
        (
            Command::Disconnect {
                project: shot.project,
                owner: shot.shot.into(),
                from: PortRef::new(video, "video"),
                to: PortRef::new(prompt, "text"),
            },
            Error::ConnectionNotFound {
                from: PortRef::new(video, "video"),
                to: PortRef::new(prompt, "text"),
            },
        ),
        (
            shot.set_text(gone, "text", "lost"),
            Error::NodeNotFound { node: gone },
        ),
        (shot.output(gone), Error::NodeNotFound { node: gone }),
        (
            shot.pin(gone, TEST_ENDPOINT),
            Error::NodeNotFound { node: gone },
        ),
        (
            Command::RemoveNode {
                project: shot.project,
                owner: shot.shot.into(),
                node: gone,
            },
            Error::NodeNotFound { node: gone },
        ),
        (
            Command::AddNode {
                project: shot.project,
                owner: ShotId(99).into(),
                node_type: NodeTypeId::new("prompt"),
                params: BTreeMap::new(),
            },
            Error::ShotNotFound { shot: ShotId(99) },
        ),
    ];
    for (command, error) in refusals {
        assert_eq!(root.send(command), Err(error));
    }
    let blank = root.send(Command::AddNode {
        project: shot.project,
        owner: shot.shot.into(),
        node_type: NodeTypeId::new(" "),
        params: BTreeMap::new(),
    });

    assert!(
        matches!(blank, Err(Error::InvalidArgument { .. })),
        "{blank:?}"
    );
    assert_eq!(root.snapshot(shot.project), before);
    assert_eq!(events.try_iter().count(), 0);
}

#[test]
fn a_node_can_be_added_with_params_already_set() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);

    let reply = root
        .send(Command::AddNode {
            project: shot.project,
            owner: shot.shot.into(),
            node_type: NodeTypeId::new("prompt"),
            params: BTreeMap::from([("text".to_owned(), ParamValue::Text("A lighthouse".into()))]),
        })
        .unwrap();

    let Reply::NodeAdded { node, .. } = reply else {
        panic!("expected NodeAdded, got {reply:?}");
    };
    let graph = shot.graph();
    assert_eq!(
        graph.node(node).unwrap().params.get("text"),
        Some(&ParamValue::Text("A lighthouse".into()))
    );
}
