//! The Node Graph: the editable graph of Nodes, owned by one Shot or Cue,
//! that describes how its media is produced, and the rules for editing it.
//! Every edit either succeeds whole or changes nothing.

use std::collections::BTreeMap;
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::{Asset, AssetId};
use crate::camera::Millionths;
use crate::camera_fit::CameraFit;
use crate::character::CharacterId;
use crate::control::Strength;
use crate::error::Error;
use crate::fitting::ResolutionChoice;
use crate::image_to_3d::ThreeDKind;
use crate::model::{EditRate, Format};
use crate::node_types::{NodeTypeDescriptor, NodeTypeId, PortType};
use crate::place::Place;
use crate::providers::{EndpointDescriptor, EndpointId, ModelId};
use crate::speech::VoiceChoice;
use crate::time::Rational;

/// A Node's id within its Node Graph. Ids are never reused, even after a
/// delete, so a handle kept to a removed Node is refused rather than
/// reaching a newer one.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct NodeId(pub u64);

impl NodeId {
    /// What a Job that no Node submits goes by. No Node has it.
    pub const NONE: NodeId = NodeId(0);
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A Shot's or Cue's Node Graph. It is stored as one JSON document per owner,
/// in exactly this serde form (ADR-0007).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NodeGraph {
    /// The Nodes, in the order they were added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<Node>,
    /// Each feeds one Node's input from another Node's output.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connections: Vec<Connection>,
    /// The id the next added Node gets.
    #[serde(
        default = "NodeGraph::first_id",
        skip_serializing_if = "NodeGraph::is_first_id"
    )]
    next_node: NodeId,
}

impl Default for NodeGraph {
    fn default() -> NodeGraph {
        NodeGraph {
            nodes: Vec::new(),
            connections: Vec::new(),
            next_node: NodeGraph::first_id(),
        }
    }
}

/// One operation in a Node Graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Node {
    pub id: NodeId,
    /// The registered Node type this Node is one of.
    pub node_type: NodeTypeId,
    /// The params set on this Node. Any other param has its type's default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, ParamValue>,
    /// Whether this is an Output Node, whose media becomes the Take's Assets.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub output: bool,
    /// What this Node is pinned to, which Routing then keeps to whatever the
    /// project's Routing Policy prefers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<NodePin>,
    /// Whether another Model may stand in for the one it is pinned to, if none
    /// of that Model's Endpoints is eligible, and for the one its Job was to
    /// go to, pinned or not, if that Model's Endpoints fail during a Run. It
    /// counts for nothing while the Node is pinned to an Endpoint.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_other_models: bool,
    /// The seed a generation Node asks its Endpoint for. It is part of the
    /// cache key, so only changing it gets a new result (ADR-0006).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub seed: u64,
    /// How a Node editor shows this Node. It is kept with the Node but is
    /// never an input of compile, so it can never change a cache key, the
    /// Execution DAG or what a Run costs (ADR-0006).
    #[serde(default, skip_serializing_if = "NodeEditor::is_default")]
    pub editor: NodeEditor,
}

/// What a Node is pinned to, so that a look the user likes stays: one of the
/// two, never both. In JSON an Endpoint is its id alone, and a Model is
/// `{"model": "wan-2.2"}`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum NodePin {
    /// This Endpoint and no other.
    Endpoint(EndpointId),
    /// The best of this Model's Endpoints.
    Model { model: ModelId },
}

impl NodePin {
    /// Whether `endpoint` is one that it allows.
    pub(crate) fn covers(&self, endpoint: &EndpointDescriptor) -> bool {
        match self {
            NodePin::Endpoint(id) => *id == endpoint.id,
            NodePin::Model { model } => *model == endpoint.model,
        }
    }
}

fn is_zero(seed: &u64) -> bool {
    *seed == 0
}

/// Where a Node sits on a Node editor's canvas, in whole canvas units. Whole
/// so that a position is exact in JSON and a Node Graph stays comparable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct EditorPosition {
    pub x: i32,
    pub y: i32,
}

/// What a Node editor remembers about one Node: where it is, whether it is
/// folded away and a note the author left on it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct NodeEditor {
    #[serde(default)]
    pub position: EditorPosition,
    /// Whether the editor shows only the Node's title.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub collapsed: bool,
    /// A note on the Node. Never blank: a blank one is no comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

impl NodeEditor {
    fn is_default(&self) -> bool {
        *self == NodeEditor::default()
    }

    /// The same metadata with a blank comment taken away.
    pub(crate) fn tidied(self) -> NodeEditor {
        NodeEditor {
            comment: self.comment.filter(|comment| !comment.trim().is_empty()),
            ..self
        }
    }
}

/// One port of one Node.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct PortRef {
    pub node: NodeId,
    pub port: String,
}

impl PortRef {
    /// The port named `port` of Node `node`.
    pub fn new(node: NodeId, port: &str) -> PortRef {
        PortRef {
            node,
            port: port.to_owned(),
        }
    }
}

impl fmt::Display for PortRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Node {}'s port {:?}", self.node, self.port)
    }
}

/// Feeds the input `to` from the output `from`. An input has at most one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Connection {
    pub from: PortRef,
    pub to: PortRef,
}

/// A param's value.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ParamValue {
    Text(String),
    Integer(i64),
    Bool(bool),
    /// An exact number, such as a duration in seconds.
    Rational(Rational),
    FrameSize(Format),
    Resolution(ResolutionChoice),
    EditRate(EditRate),
    /// One of the project's Assets, which compile resolves to its media.
    Asset(AssetId),
    /// How much of the camera a Node insists on.
    CameraFit(CameraFit),
    /// Some of the project's Characters, in order, which compile resolves to
    /// their names and references. One that is named again counts once.
    Characters(Vec<CharacterId>),
    /// How strongly a Control Map is to steer. Compile resolves it to a
    /// [`ParamValue::Number`].
    Strength(Strength),
    /// A number in whatever unit its param is in.
    Number(Millionths),
    /// When what an input is given starts.
    Place(Place),
    /// Who speaks, which compile resolves to a Voice. `None` until somebody is
    /// chosen.
    Voice(Option<VoiceChoice>),
    /// Which 3D media a Node is to make.
    ThreeDKind(ThreeDKind),
}

/// The type of a [`ParamValue`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ParamKind {
    Text,
    Integer,
    Bool,
    Rational,
    FrameSize,
    Resolution,
    EditRate,
    Asset,
    CameraFit,
    Characters,
    Strength,
    Number,
    Place,
    Voice,
    ThreeDKind,
}

impl ParamValue {
    /// This value's type.
    pub fn kind(&self) -> ParamKind {
        match self {
            ParamValue::Text(_) => ParamKind::Text,
            ParamValue::Integer(_) => ParamKind::Integer,
            ParamValue::Bool(_) => ParamKind::Bool,
            ParamValue::Rational(_) => ParamKind::Rational,
            ParamValue::FrameSize(_) => ParamKind::FrameSize,
            ParamValue::Resolution(_) => ParamKind::Resolution,
            ParamValue::EditRate(_) => ParamKind::EditRate,
            ParamValue::Asset(_) => ParamKind::Asset,
            ParamValue::CameraFit(_) => ParamKind::CameraFit,
            ParamValue::Characters(_) => ParamKind::Characters,
            ParamValue::Strength(_) => ParamKind::Strength,
            ParamValue::Number(_) => ParamKind::Number,
            ParamValue::Place(_) => ParamKind::Place,
            ParamValue::Voice(_) => ParamKind::Voice,
            ParamValue::ThreeDKind(_) => ParamKind::ThreeDKind,
        }
    }
}

impl fmt::Display for ParamKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ParamKind::Text => "text",
            ParamKind::Integer => "integer",
            ParamKind::Bool => "bool",
            ParamKind::Rational => "rational",
            ParamKind::FrameSize => "frame_size",
            ParamKind::Resolution => "resolution",
            ParamKind::EditRate => "edit_rate",
            ParamKind::Asset => "asset",
            ParamKind::CameraFit => "camera fit",
            ParamKind::Characters => "characters",
            ParamKind::Strength => "strength",
            ParamKind::Number => "number",
            ParamKind::Place => "place",
            ParamKind::Voice => "voice",
            ParamKind::ThreeDKind => "kind of 3D media",
        })
    }
}

/// A removed Node's connections, each with the position it had.
pub(crate) type Detached = Vec<(usize, Connection)>;

impl NodeGraph {
    fn first_id() -> NodeId {
        NodeId(1)
    }

    fn is_first_id(id: &NodeId) -> bool {
        *id == NodeGraph::first_id()
    }

    /// The Node with id `node`.
    pub fn node(&self, node: NodeId) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == node)
    }

    /// The type of what the output `of` puts out, as precisely as this graph
    /// says it: a Node that gives back what it is fed puts out an image if
    /// that is one. `types` finds a Node type, and `assets` are the project's.
    /// `None` if there is no such output.
    ///
    /// Compile and every client that offers to connect Nodes type outputs by
    /// this, and check them with [`PortType::accepts`].
    pub fn output_type<'t>(
        &self,
        of: &PortRef,
        types: impl Fn(&NodeTypeId) -> Option<&'t NodeTypeDescriptor>,
        assets: &[Asset],
    ) -> Option<PortType> {
        let declared = |of: &PortRef| {
            let node = self.node(of.node)?;
            let node_type = types(&node.node_type)?;
            Some((node_type, node_type.output_of(node, &of.port, assets)?))
        };
        let (mut node_type, first) = declared(of)?;
        let (mut at, mut ty) = (of, first);
        // As many steps as there are Nodes, as it may go in a circle.
        for _ in &self.nodes {
            let input = node_type
                .followed_input()
                .filter(|_| ty == PortType::Frames);
            let feeding = input.and_then(|input| {
                let mut wires = self.connections.iter();
                wires.find(|c| c.to.node == at.node && c.to.port == input)
            });
            let Some(before) = feeding.and_then(|wire| Some((wire, declared(&wire.from)?))) else {
                break;
            };
            (at, (node_type, ty)) = (&before.0.from, before.1);
        }
        // What else feeds it can't, and that wire is refused.
        let is_followed = matches!(ty, PortType::Image | PortType::Video) || at == of;
        Some(if is_followed { ty } else { PortType::Frames })
    }

    /// Hands out the next Node id, past every id in use.
    pub(crate) fn allocate(&mut self) -> NodeId {
        let past = self.nodes.iter().map(|n| n.id.0 + 1).max().unwrap_or(1);
        let id = NodeId(self.next_node.0.max(past));
        self.next_node = NodeId(id.0 + 1);
        id
    }

    /// Inserts `node` at `index`, or after the last Node, with the
    /// connections it had back at their positions.
    pub(crate) fn insert_node(
        &mut self,
        node: Node,
        index: Option<usize>,
        detached: Detached,
    ) -> Result<(), Error> {
        if node.node_type.0.trim().is_empty() {
            return Err(Error::InvalidArgument {
                reason: "a Node needs a Node type that isn't blank".to_owned(),
            });
        }
        if node.params.keys().any(|name| name.trim().is_empty()) {
            return Err(Error::InvalidArgument {
                reason: "a param needs a name that isn't blank".to_owned(),
            });
        }
        if self.node(node.id).is_some() {
            return Err(Error::Internal {
                message: format!("Node {} is already in the graph", node.id),
            });
        }
        let index = index.unwrap_or(self.nodes.len()).min(self.nodes.len());
        self.nodes.insert(index, node);
        for (position, connection) in detached {
            let position = position.min(self.connections.len());
            self.connections.insert(position, connection);
        }
        Ok(())
    }

    /// Removes a Node with its connections, returning it, where it was and
    /// the connections with their positions.
    pub(crate) fn remove_node(&mut self, node: NodeId) -> Result<(Node, usize, Detached), Error> {
        let index = self.node_index(node)?;
        let removed = self.nodes.remove(index);
        let mut detached = Vec::new();
        let mut position = 0;
        self.connections.retain(|c| {
            let touches = c.from.node == node || c.to.node == node;
            if touches {
                detached.push((position, c.clone()));
            }
            position += 1;
            !touches
        });
        Ok((removed, index, detached))
    }

    /// Adds a connection at `index`, or after the last. Both Nodes must
    /// exist and the input must be free; whether the ports exist and their
    /// types match is for compile to say.
    pub(crate) fn connect(
        &mut self,
        connection: Connection,
        index: Option<usize>,
    ) -> Result<(), Error> {
        for end in [&connection.from, &connection.to] {
            self.node_index(end.node)?;
            if end.port.trim().is_empty() {
                return Err(Error::InvalidArgument {
                    reason: "a connection needs port names that aren't blank".to_owned(),
                });
            }
        }
        if let Some(existing) = self.connections.iter().find(|c| c.to == connection.to) {
            return Err(Error::InputAlreadyConnected {
                input: connection.to,
                from: existing.from.clone(),
            });
        }
        let index = index
            .unwrap_or(self.connections.len())
            .min(self.connections.len());
        self.connections.insert(index, connection);
        Ok(())
    }

    /// Removes a connection, returning where it was.
    pub(crate) fn disconnect(&mut self, connection: &Connection) -> Result<usize, Error> {
        let index = self
            .connections
            .iter()
            .position(|c| c == connection)
            .ok_or_else(|| Error::ConnectionNotFound {
                from: connection.from.clone(),
                to: connection.to.clone(),
            })?;
        self.connections.remove(index);
        Ok(index)
    }

    /// Sets a param, or with `None` returns it to its default, returning
    /// what it was.
    pub(crate) fn set_param(
        &mut self,
        node: NodeId,
        name: String,
        value: Option<ParamValue>,
    ) -> Result<Option<ParamValue>, Error> {
        if name.trim().is_empty() {
            return Err(Error::InvalidArgument {
                reason: "a param needs a name that isn't blank".to_owned(),
            });
        }
        let params = &mut self.node_mut(node)?.params;
        Ok(match value {
            Some(value) => params.insert(name, value),
            None => params.remove(&name),
        })
    }

    /// Marks or unmarks a Node as an Output Node, returning what it was.
    pub(crate) fn set_output(&mut self, node: NodeId, output: bool) -> Result<bool, Error> {
        Ok(std::mem::replace(&mut self.node_mut(node)?.output, output))
    }

    /// Sets a Node's pin and whether other Models are allowed, returning what
    /// both were.
    pub(crate) fn set_routing(
        &mut self,
        node: NodeId,
        pin: Option<NodePin>,
        allow_other_models: bool,
    ) -> Result<(Option<NodePin>, bool), Error> {
        let node = self.node_mut(node)?;
        Ok((
            std::mem::replace(&mut node.pin, pin),
            std::mem::replace(&mut node.allow_other_models, allow_other_models),
        ))
    }

    /// Sets a Node's seed, returning what it was.
    pub(crate) fn set_seed(&mut self, node: NodeId, seed: u64) -> Result<u64, Error> {
        Ok(std::mem::replace(&mut self.node_mut(node)?.seed, seed))
    }

    /// Sets a Node's editor metadata, returning what it was.
    pub(crate) fn set_editor(
        &mut self,
        node: NodeId,
        editor: NodeEditor,
    ) -> Result<NodeEditor, Error> {
        Ok(std::mem::replace(&mut self.node_mut(node)?.editor, editor))
    }

    /// Where a new Node goes so that it covers no other: the first cell of a
    /// grid, row by row, that holds no Node.
    pub(crate) fn free_position(&self) -> EditorPosition {
        const COLUMNS: usize = 4;
        const CELL: (i32, i32) = (320, 180);
        let cell = |n: usize| EditorPosition {
            x: CELL.0 * (n % COLUMNS) as i32,
            y: CELL.1 * (n / COLUMNS) as i32,
        };
        (0..)
            .map(cell)
            .find(|at| self.nodes.iter().all(|node| node.editor.position != *at))
            .expect("a grid has endless cells")
    }

    fn node_index(&self, node: NodeId) -> Result<usize, Error> {
        self.nodes
            .iter()
            .position(|n| n.id == node)
            .ok_or(Error::NodeNotFound { node })
    }

    fn node_mut(&mut self, node: NodeId) -> Result<&mut Node, Error> {
        let index = self.node_index(node)?;
        Ok(&mut self.nodes[index])
    }
}

impl Node {
    /// A new Node with no params set, not an Output Node, and unpinned.
    pub(crate) fn new(id: NodeId, node_type: NodeTypeId) -> Node {
        Node {
            id,
            node_type,
            params: BTreeMap::new(),
            output: false,
            pin: None,
            allow_other_models: false,
            seed: 0,
            editor: NodeEditor::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A project from before Nodes could be pinned to a Model holds the id.
    #[test]
    fn a_pin_to_an_endpoint_is_stored_as_its_id_and_one_to_a_model_names_it() {
        let mut node = Node::new(NodeId(1), NodeTypeId::new("text_to_video"));
        let plain = r#"{"id":1,"node_type":"text_to_video"}"#;
        assert_eq!(serde_json::to_string(&node).unwrap(), plain);

        for (pin, others, stored) in [
            (
                NodePin::Endpoint(EndpointId("fal/wan".to_owned())),
                false,
                r#"{"id":1,"node_type":"text_to_video","pin":"fal/wan"}"#,
            ),
            (
                NodePin::Model {
                    model: ModelId("wan-2.2".to_owned()),
                },
                true,
                r#"{"id":1,"node_type":"text_to_video","pin":{"model":"wan-2.2"},"allow_other_models":true}"#,
            ),
        ] {
            node.pin = Some(pin);
            node.allow_other_models = others;
            assert_eq!(serde_json::to_string(&node).unwrap(), stored);
            assert_eq!(serde_json::from_str::<Node>(stored).unwrap(), node);
        }
    }

    #[test]
    fn an_empty_graph_is_stored_as_an_empty_document_and_ids_are_never_reused() {
        let mut graph: NodeGraph = serde_json::from_str("{}").unwrap();
        assert_eq!(graph, NodeGraph::default());

        let first = graph.allocate();
        graph
            .insert_node(
                Node::new(first, NodeTypeId::new("prompt")),
                None,
                Vec::new(),
            )
            .unwrap();
        graph.remove_node(first).unwrap();
        let second = graph.allocate();

        assert_eq!((first, second), (NodeId(1), NodeId(2)));
        let stored: NodeGraph =
            serde_json::from_str(&serde_json::to_string(&graph).unwrap()).unwrap();
        assert_eq!(stored, graph);
    }
}
