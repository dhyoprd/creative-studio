//! The persisted, editable Node Graph: one JSON document per Shot (ADR-0007),
//! same serde types as the command API (ADR-0008).
use crate::camera::CameraPath;
use crate::ids::*;
use crate::time::Rational;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeGraph {
    pub shot: ShotId,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<Edge>,
    /// Plugins this graph uses, pinned by package hash (ADR-0016).
    pub plugins: BTreeMap<PluginId, BlobHash>,
    /// egui-snarl layout is graph metadata, opaque to the compiler (ADR-0012 / #8).
    pub layout: BTreeMap<NodeId, NodeLayout>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: NodeId,
    pub node_type: NodeTypeId,
    pub params: BTreeMap<String, ParamValue>,
    pub seed: u64,
    /// Output Node: its outputs become Assets when a Run yields a Take.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub output: bool,
    /// Bypasses Routing (user pinned an Endpoint).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin_endpoint: Option<EndpointId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", content = "v", rename_all = "snake_case")]
pub enum ParamValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Time(Rational),
    Asset(AssetId),
    Camera(CameraPath),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PortRef {
    pub node: NodeId,
    pub port: PortName,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Edge {
    pub from: PortRef,
    pub to: PortRef,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeLayout {
    pub x: f32,
    pub y: f32,
}

impl NodeGraph {
    pub fn new(shot: &str) -> Self {
        NodeGraph {
            shot: shot.into(),
            nodes: vec![],
            edges: vec![],
            plugins: BTreeMap::new(),
            layout: BTreeMap::new(),
        }
    }
    pub fn node_mut(&mut self, id: &NodeId) -> Option<&mut GraphNode> {
        self.nodes.iter_mut().find(|n| &n.id == id)
    }
}
