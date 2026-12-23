//! Compile: a Shot's Node Graph becomes an immutable Execution DAG, with
//! every Capability Routed to an Endpoint and the Run's cost estimated
//! before anything runs (ADR-0004).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::{Asset, AssetId};
use crate::blobs::BlobHash;
use crate::error::Error;
use crate::exec::MediaRef;
use crate::graph::{Node, NodeGraph, NodeId, ParamKind, ParamValue, PortRef};
use crate::model::{Project, Revision};
use crate::node_types::{NodeRegistry, NodeTypeDescriptor, NodeTypeId, NodeVersion, PortType};
use crate::providers::{Capability, EndpointDescriptor, EndpointId};
use crate::routing::{RoutingError, RoutingPolicy, route};
use crate::storyboard::ShotId;

/// The resolved param compile gives each generation Node: the primary
/// Format's frame size.
pub const FRAME_SIZE_PARAM: &str = "frame_size";
/// The resolved param compile gives each generation Node that makes video:
/// the Edit Rate.
pub const EDIT_RATE_PARAM: &str = "edit_rate";

/// The compiled form of one Shot's Node Graph at one revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExecutionDag {
    /// The Shot whose Node Graph this is.
    pub shot: ShotId,
    /// The project revision the Node Graph was compiled at.
    pub revision: Revision,
    /// Every Node, each after the Nodes it takes inputs from.
    pub nodes: Vec<DagNode>,
    /// What a Run of the whole DAG would cost, in US dollars, if nothing
    /// were cached: the sum of its routed Endpoints' estimates.
    pub est_cost_usd: f32,
}

impl ExecutionDag {
    /// What a Run of `targets` executes: them and every Node that feeds
    /// them, or without `targets` the whole DAG. Fails with
    /// [`Error::NodeNotFound`] for a target the DAG doesn't have.
    pub(crate) fn plan(mut self, targets: Option<&[NodeId]>) -> Result<RunPlan, Error> {
        let Some(targets) = targets else {
            return Ok(RunPlan {
                dag: self,
                yields_take: true,
            });
        };
        if let Some(&node) = targets
            .iter()
            .find(|&&target| !self.nodes.iter().any(|n| n.id == target))
        {
            return Err(Error::NodeNotFound { node });
        }
        let mut wanted: BTreeSet<NodeId> = targets.iter().copied().collect();
        // Each Node comes after the ones feeding it, so backwards every
        // wanted Node is met before them.
        for node in self.nodes.iter().rev() {
            if wanted.contains(&node.id) {
                wanted.extend(node.inputs.iter().map(|input| input.from.node));
            }
        }
        let yields_take = self
            .nodes
            .iter()
            .all(|node| !node.output || wanted.contains(&node.id));
        self.nodes.retain(|node| wanted.contains(&node.id));
        self.est_cost_usd = est_cost_usd(&self.nodes);
        Ok(RunPlan {
            dag: self,
            yields_take,
        })
    }
}

/// The part of an Execution DAG one Run executes.
#[derive(Debug)]
pub(crate) struct RunPlan {
    pub(crate) dag: ExecutionDag,
    /// Whether it completes the Shot's Output Nodes, so yields a Take.
    pub(crate) yields_take: bool,
}

/// What running `nodes` costs if nothing is cached.
fn est_cost_usd(nodes: &[DagNode]) -> f32 {
    nodes
        .iter()
        .filter_map(|n| n.endpoint.as_ref())
        .map(|e| e.est_cost_usd)
        .sum()
}

/// A Node output's content address (ADR-0006): a BLAKE3 hash over the
/// Node's type and version, params, seed, routed Endpoint and its model
/// hash, and the keys of the outputs that feed it. Equal keys mean equal
/// inputs, so an output already made under a key can be reused.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct CacheKey(pub BlobHash);

impl fmt::Display for CacheKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// One Node of an Execution DAG.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DagNode {
    pub id: NodeId,
    pub node_type: NodeTypeId,
    /// The Node type's version at compile.
    pub version: NodeVersion,
    /// Every param the Node runs with: those set on it, its type's defaults
    /// for the rest, and for a generation Node the frame size and, if it
    /// makes video, the Edit Rate.
    pub params: BTreeMap<String, ParamValue>,
    /// The media of each Asset param, by param name, as of compile.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub assets: BTreeMap<String, MediaRef>,
    /// The Node's seed.
    pub seed: u64,
    /// The Endpoint Routing chose, for a Node that asks for a Capability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<EndpointDescriptor>,
    /// Each input with the output that feeds it.
    pub inputs: Vec<DagInput>,
    /// Whether this is an Output Node.
    pub output: bool,
    /// Its outputs' content address.
    pub key: CacheKey,
}

impl DagNode {
    /// The key over everything that determines this Node's outputs, given
    /// the keys of the Nodes feeding it.
    fn content_key(&self, upstream: &BTreeMap<NodeId, CacheKey>) -> CacheKey {
        /// What the key hashes, in a stable serde form.
        #[derive(Serialize)]
        struct Keyed<'a> {
            node_type: &'a NodeTypeId,
            version: NodeVersion,
            params: BTreeMap<&'a str, &'a ParamValue>,
            seed: u64,
            endpoint: Option<(&'a EndpointId, &'a str)>,
            inputs: Vec<(&'a str, Option<&'a CacheKey>, &'a str)>,
            /// An Asset param counts by its bytes, not by its id, which
            /// means other bytes in another project.
            #[serde(skip_serializing_if = "Vec::is_empty")]
            assets: Vec<(&'a str, &'a BlobHash)>,
        }
        let keyed = Keyed {
            node_type: &self.node_type,
            version: self.version,
            params: self
                .params
                .iter()
                .filter(|(_, value)| !matches!(value, ParamValue::Asset(_)))
                .map(|(name, value)| (name.as_str(), value))
                .collect(),
            seed: self.seed,
            endpoint: self
                .endpoint
                .as_ref()
                .map(|e| (&e.id, e.model_hash.as_str())),
            inputs: self
                .inputs
                .iter()
                .map(|i| {
                    (
                        i.port.as_str(),
                        upstream.get(&i.from.node),
                        i.from.port.as_str(),
                    )
                })
                .collect(),
            assets: self
                .assets
                .iter()
                .map(|(name, media)| (name.as_str(), &media.blob))
                .collect(),
        };
        let bytes = serde_json::to_vec(&keyed).expect("the keyed fields always serialise");
        CacheKey(BlobHash::of(&bytes))
    }
}

/// One input of a [`DagNode`] and the upstream output feeding it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DagInput {
    /// The input's name.
    pub port: String,
    /// The upstream Node's output that feeds it.
    pub from: PortRef,
}

/// One reason a Node Graph doesn't compile. Compile reports all of them at once.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "problem", rename_all = "snake_case")]
pub enum CompileError {
    /// These Nodes feed each other in a cycle.
    #[error("Nodes {} form a cycle", list(nodes))]
    Cycle { nodes: Vec<NodeId> },

    /// No registered Node type has this id.
    #[error("Node {node} has the unknown Node type {node_type:?}")]
    UnknownNodeType { node: NodeId, node_type: NodeTypeId },

    /// A connection feeds an input the Node's type doesn't have.
    #[error("Node {node} has no input {port:?}")]
    UnknownInput { node: NodeId, port: String },

    /// A connection comes from an output the Node's type doesn't have.
    #[error("Node {node} has no output {port:?}")]
    UnknownOutput { node: NodeId, port: String },

    /// An input has no connection.
    #[error("Node {node}'s input {port:?} is not connected")]
    UnconnectedInput { node: NodeId, port: String },

    /// A connection feeds an input from an output of another type.
    #[error("{from} ({from_type}) can't feed {to} ({to_type})")]
    MistypedConnection {
        from: PortRef,
        from_type: PortType,
        to: PortRef,
        to_type: PortType,
    },

    /// A Node is marked as an Output Node, but its type outputs no media.
    #[error("Node {node} is an Output Node but produces no media")]
    OutputNodeNotMedia { node: NodeId },

    /// A param is set that the Node's type doesn't take.
    #[error("Node {node} has no param {param:?}")]
    UnknownParam { node: NodeId, param: String },

    /// A param is set to a value of the wrong type.
    #[error("Node {node}'s param {param:?} must be {expected}, not {actual}")]
    MistypedParam {
        node: NodeId,
        param: String,
        expected: ParamKind,
        actual: ParamKind,
    },

    /// An Asset param is not set.
    #[error("Node {node}'s param {param:?} names no Asset")]
    NoAsset { node: NodeId, param: String },

    /// A param names an Asset the project doesn't have.
    #[error("Node {node} uses the unknown Asset {asset}")]
    UnknownAsset { node: NodeId, asset: AssetId },

    /// No registered Endpoint offers the Capability the Node asks for.
    #[error("no Endpoint offers {capability} for Node {node}")]
    NoEligibleEndpoint {
        node: NodeId,
        capability: Capability,
    },

    /// The Node is pinned to an Endpoint that isn't registered, such as a retired one.
    #[error("Node {node} is pinned to the unknown Endpoint {endpoint}")]
    UnknownEndpoint { node: NodeId, endpoint: EndpointId },

    /// The Node is pinned to an Endpoint that doesn't offer its Capability.
    #[error("Node {node} is pinned to {endpoint}, which doesn't offer {capability}")]
    PinLacksCapability {
        node: NodeId,
        endpoint: EndpointId,
        capability: Capability,
    },

    /// The Node is pinned, but its type asks for no Capability.
    #[error("Node {node} is pinned to {endpoint}, but it asks for no Capability")]
    PinWithoutCapability { node: NodeId, endpoint: EndpointId },

    /// Several Endpoints offer the Capability and nothing ranks them yet:
    /// pin the Node to one.
    #[error(
        "several Endpoints offer {capability} for Node {node}: pin it to one of {}",
        list(endpoints)
    )]
    AmbiguousRouting {
        node: NodeId,
        capability: Capability,
        endpoints: Vec<EndpointId>,
    },
}

impl CompileError {
    /// The Nodes this problem is about, each once and in id order: where a
    /// client attaches it. A problem that names none is about the Node Graph
    /// as a whole.
    pub fn nodes(&self) -> Vec<NodeId> {
        let mut nodes = match self {
            CompileError::Cycle { nodes } => nodes.clone(),
            CompileError::MistypedConnection { from, to, .. } => vec![from.node, to.node],
            CompileError::UnknownNodeType { node, .. }
            | CompileError::UnknownInput { node, .. }
            | CompileError::UnknownOutput { node, .. }
            | CompileError::UnconnectedInput { node, .. }
            | CompileError::OutputNodeNotMedia { node }
            | CompileError::UnknownParam { node, .. }
            | CompileError::MistypedParam { node, .. }
            | CompileError::NoAsset { node, .. }
            | CompileError::UnknownAsset { node, .. }
            | CompileError::NoEligibleEndpoint { node, .. }
            | CompileError::UnknownEndpoint { node, .. }
            | CompileError::PinLacksCapability { node, .. }
            | CompileError::PinWithoutCapability { node, .. }
            | CompileError::AmbiguousRouting { node, .. } => vec![*node],
        };
        nodes.sort();
        nodes.dedup();
        nodes
    }
}

fn list(items: &[impl fmt::Display]) -> String {
    items
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Compiles the Node Graph of `shot` in `project`, as of `revision`. Fails
/// with [`Error::GraphInvalid`] listing every problem, or
/// [`Error::ShotNotFound`]. Runs nothing.
pub fn compile(
    project: &Project,
    shot: ShotId,
    revision: Revision,
    node_types: &NodeRegistry,
    endpoints: &[EndpointDescriptor],
    policy: &RoutingPolicy,
) -> Result<ExecutionDag, Error> {
    let graph = &project
        .storyboard
        .shot(shot)
        .ok_or(Error::ShotNotFound { shot })?
        .graph;
    let mut compiler = Compiler {
        project,
        graph,
        node_types,
        endpoints,
        policy,
        errors: Vec::new(),
    };
    let mut compiled: BTreeMap<NodeId, DagNode> = graph
        .nodes
        .iter()
        .filter_map(|node| compiler.node(node))
        .map(|node| (node.id, node))
        .collect();
    let mut errors = compiler.errors;
    errors.extend(connection_errors(graph, node_types, &project.assets));
    let order = match topological_order(graph) {
        Ok(order) => order,
        Err(cycles) => {
            errors.extend(
                cycles
                    .into_iter()
                    .map(|nodes| CompileError::Cycle { nodes }),
            );
            Vec::new()
        }
    };
    if !errors.is_empty() {
        return Err(Error::GraphInvalid { shot, errors });
    }
    let mut keys = BTreeMap::new();
    let nodes: Vec<DagNode> = order
        .into_iter()
        .filter_map(|id| compiled.remove(&id))
        .map(|mut node| {
            // Topological order: every upstream key is already known.
            node.key = node.content_key(&keys);
            keys.insert(node.id, node.key);
            node
        })
        .collect();
    Ok(ExecutionDag {
        shot,
        revision,
        est_cost_usd: est_cost_usd(&nodes),
        nodes,
    })
}

/// Compiles one Node at a time, collecting every problem it finds.
struct Compiler<'a> {
    project: &'a Project,
    graph: &'a NodeGraph,
    node_types: &'a NodeRegistry,
    endpoints: &'a [EndpointDescriptor],
    policy: &'a RoutingPolicy,
    errors: Vec<CompileError>,
}

impl Compiler<'_> {
    /// The Node's DAG form, or `None` if its type is unknown. Its other
    /// problems are recorded, and its DAG form is then never used.
    fn node(&mut self, node: &Node) -> Option<DagNode> {
        let Some(node_type) = self.node_types.get(&node.node_type) else {
            self.errors.push(CompileError::UnknownNodeType {
                node: node.id,
                node_type: node.node_type.clone(),
            });
            return None;
        };
        if node.output && !node_type.outputs.iter().any(|p| p.ty.is_media()) {
            self.errors
                .push(CompileError::OutputNodeNotMedia { node: node.id });
        }
        let mut params = self.params(node, node_type);
        if let Some(capability) = node_type.capability {
            self.resolve_generation_params(capability, &mut params);
        }
        let assets = self.assets(node.id, &params);
        let inputs = self.inputs(node, node_type);
        let endpoint = self.endpoint(node, node_type);
        Some(DagNode {
            id: node.id,
            node_type: node.node_type.clone(),
            version: node_type.version,
            params,
            assets,
            seed: node.seed,
            endpoint,
            inputs,
            output: node.output,
            // Set once every upstream key is known.
            key: CacheKey(BlobHash::of(&[])),
        })
    }

    /// The type's defaults, overlaid with the params set on the Node.
    fn params(
        &mut self,
        node: &Node,
        node_type: &NodeTypeDescriptor,
    ) -> BTreeMap<String, ParamValue> {
        let mut params = node_type.params.clone();
        for (param, value) in &node.params {
            match node_type.param_kind(param) {
                None => self.errors.push(CompileError::UnknownParam {
                    node: node.id,
                    param: param.clone(),
                }),
                Some(expected) if expected != value.kind() => {
                    // Its default stands for nothing to check further.
                    if expected == ParamKind::Asset {
                        params.remove(param);
                    }
                    self.errors.push(CompileError::MistypedParam {
                        node: node.id,
                        param: param.clone(),
                        expected,
                        actual: value.kind(),
                    })
                }
                Some(_) => {
                    params.insert(param.clone(), value.clone());
                }
            }
        }
        params
    }

    /// A generation Node renders at the primary Format's frame size, and
    /// video at the Edit Rate, so they are part of its cache key. A still has
    /// no rate, so its key has none: projects of any Edit Rate share it.
    fn resolve_generation_params(
        &self,
        capability: Capability,
        params: &mut BTreeMap<String, ParamValue>,
    ) {
        params.insert(
            FRAME_SIZE_PARAM.to_owned(),
            ParamValue::FrameSize(self.project.primary_format),
        );
        match capability {
            Capability::TextToVideo | Capability::ImageToVideo => {
                params.insert(
                    EDIT_RATE_PARAM.to_owned(),
                    ParamValue::EditRate(self.project.edit_rate),
                );
            }
            Capability::TextToImage => {}
        }
    }

    /// The media of each Asset param.
    fn assets(
        &mut self,
        node: NodeId,
        params: &BTreeMap<String, ParamValue>,
    ) -> BTreeMap<String, MediaRef> {
        let mut assets = BTreeMap::new();
        for (name, value) in params {
            let ParamValue::Asset(asset) = *value else {
                continue;
            };
            if asset == AssetId::UNSET {
                self.errors.push(CompileError::NoAsset {
                    node,
                    param: name.clone(),
                });
                continue;
            }
            match self.project.assets.iter().find(|a| a.id == asset) {
                Some(found) => {
                    let media = MediaRef {
                        blob: found.blob,
                        spec: found.spec.clone(),
                    };
                    assets.insert(name.clone(), media);
                }
                None => self.errors.push(CompileError::UnknownAsset { node, asset }),
            }
        }
        assets
    }

    /// Each of the type's inputs with the output that feeds it.
    fn inputs(&mut self, node: &Node, node_type: &NodeTypeDescriptor) -> Vec<DagInput> {
        let mut inputs = Vec::new();
        for input in &node_type.inputs {
            let feeding = self
                .graph
                .connections
                .iter()
                .find(|c| c.to.node == node.id && c.to.port == input.name);
            match feeding {
                Some(c) => inputs.push(DagInput {
                    port: input.name.clone(),
                    from: c.from.clone(),
                }),
                None => self.errors.push(CompileError::UnconnectedInput {
                    node: node.id,
                    port: input.name.clone(),
                }),
            }
        }
        inputs
    }

    /// The Endpoint Routing chooses for a Node that asks for a Capability.
    fn endpoint(
        &mut self,
        node: &Node,
        node_type: &NodeTypeDescriptor,
    ) -> Option<EndpointDescriptor> {
        let Some(capability) = node_type.capability else {
            if let Some(pin) = &node.pin {
                self.errors.push(CompileError::PinWithoutCapability {
                    node: node.id,
                    endpoint: pin.clone(),
                });
            }
            return None;
        };
        match route(capability, node.pin.as_ref(), self.policy, self.endpoints) {
            Ok(endpoint) => Some(endpoint.clone()),
            Err(error) => {
                self.errors.push(routing_error(node.id, capability, error));
                None
            }
        }
    }
}

fn routing_error(node: NodeId, capability: Capability, error: RoutingError) -> CompileError {
    match error {
        RoutingError::UnknownEndpoint(endpoint) => CompileError::UnknownEndpoint { node, endpoint },
        RoutingError::PinLacksCapability(endpoint) => CompileError::PinLacksCapability {
            node,
            endpoint,
            capability,
        },
        RoutingError::NoEligibleEndpoint => CompileError::NoEligibleEndpoint { node, capability },
        RoutingError::Ambiguous(endpoints) => CompileError::AmbiguousRouting {
            node,
            capability,
            endpoints,
        },
    }
}

/// Every connection to or from a port its Node's type lacks, or between
/// ports of types that don't fit. Nodes of unknown type are reported once, elsewhere.
fn connection_errors(
    graph: &NodeGraph,
    node_types: &NodeRegistry,
    assets: &[Asset],
) -> Vec<CompileError> {
    let typed = |node: NodeId| {
        let node = graph.node(node)?;
        Some((node, node_types.get(&node.node_type)?))
    };
    let mut errors = Vec::new();
    for c in &graph.connections {
        let from_type = typed(c.from.node).and_then(|(node, t)| {
            let port = t.output_of(node, &c.from.port, assets);
            if port.is_none() {
                errors.push(CompileError::UnknownOutput {
                    node: c.from.node,
                    port: c.from.port.clone(),
                });
            }
            port
        });
        let to_type = typed(c.to.node).and_then(|(_, t)| {
            let port = t.input(&c.to.port);
            if port.is_none() {
                errors.push(CompileError::UnknownInput {
                    node: c.to.node,
                    port: c.to.port.clone(),
                });
            }
            port
        });
        if let (Some(from_type), Some(to_type)) = (from_type, to_type)
            && !to_type.accepts(from_type)
        {
            errors.push(CompileError::MistypedConnection {
                from: c.from.clone(),
                from_type,
                to: c.to.clone(),
                to_type,
            });
        }
    }
    errors
}

/// The Nodes with each after every Node that feeds it, ties broken by the
/// order they were added; or, if the graph has cycles, the Nodes of each
/// cycle in id order.
fn topological_order(graph: &NodeGraph) -> Result<Vec<NodeId>, Vec<Vec<NodeId>>> {
    let index: BTreeMap<NodeId, usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id, i))
        .collect();
    let mut downstream = vec![Vec::new(); graph.nodes.len()];
    let mut feeding = vec![0usize; graph.nodes.len()];
    for c in &graph.connections {
        if let (Some(&from), Some(&to)) = (index.get(&c.from.node), index.get(&c.to.node)) {
            downstream[from].push(to);
            feeding[to] += 1;
        }
    }
    let mut ready: BTreeSet<usize> = (0..graph.nodes.len())
        .filter(|&i| feeding[i] == 0)
        .collect();
    let mut order = Vec::with_capacity(graph.nodes.len());
    while let Some(next) = ready.pop_first() {
        order.push(graph.nodes[next].id);
        for &to in &downstream[next] {
            feeding[to] -= 1;
            if feeding[to] == 0 {
                ready.insert(to);
            }
        }
    }
    if order.len() == graph.nodes.len() {
        return Ok(order);
    }
    let cycles = strongly_connected(&downstream)
        .into_iter()
        .filter(|scc| scc.len() > 1 || downstream[scc[0]].contains(&scc[0]))
        .map(|scc| {
            let mut nodes: Vec<NodeId> = scc.into_iter().map(|i| graph.nodes[i].id).collect();
            nodes.sort();
            nodes
        });
    let mut cycles: Vec<_> = cycles.collect();
    cycles.sort();
    Err(cycles)
}

/// Tarjan's strongly connected components of the graph `edges[from] = [to…]`.
fn strongly_connected(edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    struct Tarjan<'a> {
        edges: &'a [Vec<usize>],
        index: Vec<Option<usize>>,
        low: Vec<usize>,
        on_stack: Vec<bool>,
        stack: Vec<usize>,
        next: usize,
        components: Vec<Vec<usize>>,
    }
    impl Tarjan<'_> {
        fn visit(&mut self, v: usize) {
            self.index[v] = Some(self.next);
            self.low[v] = self.next;
            self.next += 1;
            self.stack.push(v);
            self.on_stack[v] = true;
            for &w in &self.edges[v] {
                match self.index[w] {
                    None => {
                        self.visit(w);
                        self.low[v] = self.low[v].min(self.low[w]);
                    }
                    Some(w_index) if self.on_stack[w] => {
                        self.low[v] = self.low[v].min(w_index);
                    }
                    Some(_) => {}
                }
            }
            if Some(self.low[v]) == self.index[v] {
                let mut component = Vec::new();
                while let Some(w) = self.stack.pop() {
                    self.on_stack[w] = false;
                    component.push(w);
                    if w == v {
                        break;
                    }
                }
                self.components.push(component);
            }
        }
    }
    let n = edges.len();
    let mut tarjan = Tarjan {
        edges,
        index: vec![None; n],
        low: vec![0; n],
        on_stack: vec![false; n],
        stack: Vec::new(),
        next: 0,
        components: Vec::new(),
    };
    for v in 0..n {
        if tarjan.index[v].is_none() {
            tarjan.visit(v);
        }
    }
    tarjan.components
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Connection;
    use crate::media::{AudioSpec, ImageSpec, MediaSpec, VideoSpec};
    use crate::model::{EditRate, Format};
    use crate::node_types::{CostClass, PortDecl};
    use crate::routing::tests::endpoint;
    use crate::storyboard::{Shot, Slot, Storyboard};
    use crate::time::Rational;

    const SHOT: ShotId = ShotId(7);

    #[test]
    fn every_compile_error_names_the_nodes_it_is_about() {
        let (a, b) = (NodeId(1), NodeId(2));
        let from = PortRef::new(a, "video");
        let to = PortRef::new(b, "prompt");

        assert_eq!(CompileError::Cycle { nodes: vec![a, b] }.nodes(), [a, b]);
        assert_eq!(
            CompileError::UnconnectedInput {
                node: b,
                port: "prompt".to_owned()
            }
            .nodes(),
            [b]
        );
        assert_eq!(
            CompileError::MistypedConnection {
                from,
                from_type: PortType::Video,
                to,
                to_type: PortType::Text,
            }
            .nodes(),
            [a, b],
            "a wire is about both its ends"
        );
        assert_eq!(CompileError::Cycle { nodes: vec![] }.nodes(), []);
    }
    const T2V: Capability = Capability::TextToVideo;

    fn node_type(
        id: &str,
        inputs: &[(&str, PortType)],
        outputs: &[(&str, PortType)],
        params: &[(&str, ParamValue)],
        capability: Option<Capability>,
    ) -> NodeTypeDescriptor {
        let ports =
            |ports: &[(&str, PortType)]| ports.iter().map(|(n, t)| PortDecl::new(n, *t)).collect();
        NodeTypeDescriptor {
            id: NodeTypeId::new(id),
            version: NodeVersion::Native(1),
            inputs: ports(inputs),
            outputs: ports(outputs),
            params: params
                .iter()
                .map(|(n, v)| ((*n).to_owned(), v.clone()))
                .collect(),
            cost: if capability.is_some() {
                CostClass::Expensive
            } else {
                CostClass::Cheap
            },
            capability,
        }
    }

    fn registry() -> NodeRegistry {
        let mut registry = NodeRegistry::default();
        let text = |s: &str| ParamValue::Text(s.to_owned());
        for descriptor in [
            node_type(
                "prompt",
                &[],
                &[("text", PortType::Text)],
                &[("text", text(""))],
                None,
            ),
            node_type(
                "text_to_video",
                &[("prompt", PortType::Text)],
                &[("video", PortType::Video)],
                &[("duration", ParamValue::Rational(Rational::whole(4)))],
                Some(T2V),
            ),
            node_type(
                "caption",
                &[("text", PortType::Text)],
                &[("text", PortType::Text)],
                &[],
                None,
            ),
            node_type(
                "source",
                &[],
                &[("media", PortType::Frames)],
                &[("asset", ParamValue::Asset(AssetId(0)))],
                None,
            ),
            node_type(
                "tint",
                &[("frames", PortType::Frames)],
                &[("video", PortType::Video)],
                &[],
                None,
            ),
            node_type(
                "text_to_image",
                &[("prompt", PortType::Text)],
                &[("image", PortType::Image)],
                &[],
                Some(Capability::TextToImage),
            ),
            node_type(
                "animate",
                &[("first_image", PortType::Image)],
                &[("video", PortType::Video)],
                &[],
                None,
            ),
            node_type(
                "listen",
                &[("sound", PortType::Audio)],
                &[("text", PortType::Text)],
                &[],
                None,
            ),
        ] {
            registry
                .register(descriptor, std::sync::Arc::new(crate::run::tests::NoOp))
                .unwrap();
        }
        registry
    }

    /// A graph built Node by Node: each `add` returns the new Node's id.
    #[derive(Default)]
    struct Graph(NodeGraph);

    impl Graph {
        fn add(&mut self, node_type: &str) -> NodeId {
            let id = self.0.allocate();
            let node = Node::new(id, NodeTypeId::new(node_type));
            self.0.insert_node(node, None, Vec::new()).unwrap();
            id
        }

        fn connect(&mut self, from: NodeId, out: &str, to: NodeId, input: &str) {
            let connection = Connection {
                from: PortRef::new(from, out),
                to: PortRef::new(to, input),
            };
            self.0.connect(connection, None).unwrap();
        }

        fn set(&mut self, node: NodeId, param: &str, value: ParamValue) {
            self.0
                .set_param(node, param.to_owned(), Some(value))
                .unwrap();
        }

        fn output(&mut self, node: NodeId) {
            self.0.set_output(node, true).unwrap();
        }

        fn pin(&mut self, node: NodeId, endpoint: &str) {
            self.0
                .pin(node, Some(EndpointId(endpoint.to_owned())))
                .unwrap();
        }
    }

    /// A 1080×1920, 24 fps project whose only Shot, `SHOT`, owns `graph`.
    fn project(graph: Graph) -> Project {
        let mut storyboard = Storyboard::default();
        let mut shot = Shot::new(SHOT, "Lighthouse".to_owned());
        shot.graph = graph.0;
        let unplaced = Slot {
            scene: None,
            index: None,
        };
        storyboard.insert_shot(shot, unplaced).unwrap();
        Project {
            name: "Pilot".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(1080, 1920).unwrap(),
            storyboard,
            assets: Vec::new(),
            timeline: Default::default(),
        }
    }

    fn compile_with(graph: Graph, endpoints: &[EndpointDescriptor]) -> Result<ExecutionDag, Error> {
        compile(
            &project(graph),
            SHOT,
            Revision(3),
            &registry(),
            endpoints,
            &RoutingPolicy::default(),
        )
    }

    fn errors(compiled: Result<ExecutionDag, Error>) -> Vec<CompileError> {
        match compiled {
            Err(Error::GraphInvalid { shot, errors }) => {
                assert_eq!(shot, SHOT);
                errors
            }
            other => panic!("expected GraphInvalid, got {other:?}"),
        }
    }

    #[test]
    fn a_prompt_feeding_text_to_video_routes_to_the_endpoint_and_estimates_its_cost() {
        let mut graph = Graph::default();
        let video = graph.add("text_to_video");
        let prompt = graph.add("prompt");
        graph.set(
            prompt,
            "text",
            ParamValue::Text("A lighthouse at dusk".into()),
        );
        graph.connect(prompt, "text", video, "prompt");
        graph.output(video);
        let t2v = endpoint("test/text-to-video", &[T2V]);

        let dag = compile_with(graph, &[endpoint("other", &[]), t2v.clone()]).unwrap();

        assert_eq!(
            (dag.shot, dag.revision, dag.est_cost_usd),
            (SHOT, Revision(3), 0.25)
        );
        let order: Vec<_> = dag.nodes.iter().map(|n| n.id).collect();
        assert_eq!(order, [prompt, video], "a Node comes after its inputs");
        let (prompt_node, video_node) = (&dag.nodes[0], &dag.nodes[1]);
        assert_eq!(prompt_node.endpoint, None);
        assert_eq!(
            prompt_node.params,
            BTreeMap::from([(
                "text".to_owned(),
                ParamValue::Text("A lighthouse at dusk".into())
            )])
        );
        assert_eq!(video_node.endpoint, Some(t2v));
        assert!(video_node.output);
        assert_eq!(
            video_node.inputs,
            [DagInput {
                port: "prompt".into(),
                from: PortRef::new(prompt, "text"),
            }]
        );
        assert_eq!(
            video_node.params,
            BTreeMap::from([
                (
                    "duration".to_owned(),
                    ParamValue::Rational(Rational::whole(4))
                ),
                (
                    "frame_size".to_owned(),
                    ParamValue::FrameSize(Format::new(1080, 1920).unwrap())
                ),
                (
                    "edit_rate".to_owned(),
                    ParamValue::EditRate(EditRate::new(24, 1).unwrap())
                ),
            ])
        );
    }

    /// Each Node's key in a prompt feeding Text-to-video, with the prompt's
    /// text and the video's seed as given.
    fn keys(text: &str, seed: u64) -> (CacheKey, CacheKey) {
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        let video = graph.add("text_to_video");
        graph.set(prompt, "text", ParamValue::Text(text.into()));
        graph.connect(prompt, "text", video, "prompt");
        graph.0.nodes[1].seed = seed;
        let dag = compile_with(graph, &[endpoint("test/text-to-video", &[T2V])]).unwrap();
        (dag.nodes[0].key, dag.nodes[1].key)
    }

    #[test]
    fn a_key_is_stable_and_changes_with_the_seed_and_with_any_upstream_key() {
        let (prompt, video) = keys("A lighthouse", 0);

        assert_eq!(keys("A lighthouse", 0), (prompt, video));
        let reseeded = keys("A lighthouse", 1);
        assert_eq!(
            reseeded.0, prompt,
            "the seed is the video's, not the prompt's"
        );
        assert_ne!(reseeded.1, video);
        let reworded = keys("A harbour", 0);
        assert_ne!(reworded.0, prompt);
        assert_ne!(
            reworded.1, video,
            "a changed input changes every key downstream"
        );
    }

    /// A generation Node with something in every part of its key, and the
    /// keys of the Nodes feeding it.
    fn keyed_node() -> (DagNode, BTreeMap<NodeId, CacheKey>) {
        let input = |port: &str, from, out| DagInput {
            port: port.to_owned(),
            from: PortRef::new(from, out),
        };
        let node = DagNode {
            id: NodeId(3),
            node_type: NodeTypeId::new("text_to_video"),
            version: NodeVersion::Native(1),
            params: BTreeMap::from([(
                "duration".to_owned(),
                ParamValue::Rational(Rational::whole(4)),
            )]),
            assets: BTreeMap::new(),
            seed: 7,
            endpoint: Some(endpoint("test/text-to-video", &[T2V])),
            inputs: vec![
                input("prompt", NodeId(1), "text"),
                input("style", NodeId(2), "text"),
            ],
            output: true,
            key: CacheKey(BlobHash::of(&[])),
        };
        let upstream = BTreeMap::from([
            (NodeId(1), CacheKey(BlobHash::of(b"one"))),
            (NodeId(2), CacheKey(BlobHash::of(b"two"))),
        ]);
        (node, upstream)
    }

    /// The key is kept on disk across engine builds, so changing how it is
    /// made throws away every paid result. Change this value only on purpose.
    #[test]
    fn a_key_is_the_same_in_every_build() {
        let (node, upstream) = keyed_node();

        assert_eq!(
            node.content_key(&upstream).to_string(),
            "8fc1d7fae834b035e2dc02fb9a9bdd008030c908353c8512209ce0384f770246"
        );
    }

    #[test]
    fn every_key_input_changes_the_key() {
        type Edit = fn(&mut DagNode, &mut BTreeMap<NodeId, CacheKey>);
        let edits: [(&str, Edit); 12] = [
            ("Node type", |n, _| n.node_type = NodeTypeId::new("other")),
            ("Node type version", |n, _| {
                n.version = NodeVersion::Native(2)
            }),
            ("a param's value", |n, _| {
                n.params.insert(
                    "duration".to_owned(),
                    ParamValue::Rational(Rational::whole(5)),
                );
            }),
            ("a further param", |n, _| {
                n.params.insert("loop".to_owned(), ParamValue::Bool(true));
            }),
            ("seed", |n, _| n.seed = 8),
            ("Endpoint", |n, _| {
                n.endpoint.as_mut().unwrap().id = EndpointId("other".to_owned())
            }),
            ("model hash", |n, _| {
                n.endpoint.as_mut().unwrap().model_hash = "other".to_owned()
            }),
            ("no Endpoint", |n, _| n.endpoint = None),
            ("input port", |n, _| n.inputs[0].port = "other".to_owned()),
            ("output port feeding an input", |n, _| {
                n.inputs[0].from.port = "other".to_owned()
            }),
            ("an input fewer", |n, _| {
                n.inputs.pop();
            }),
            ("an upstream key", |_, upstream| {
                upstream.insert(NodeId(2), CacheKey(BlobHash::of(b"other")));
            }),
        ];
        let (node, upstream) = keyed_node();
        let key = node.content_key(&upstream);

        for (what, edit) in edits {
            let (mut node, mut upstream) = keyed_node();
            edit(&mut node, &mut upstream);
            assert_ne!(node.content_key(&upstream), key, "{what}");
        }
    }

    #[test]
    fn nothing_else_changes_the_key() {
        let (node, upstream) = keyed_node();
        let key = node.content_key(&upstream);
        let (mut other, _) = keyed_node();
        // The same graph with other Node ids, not marked as an Output Node,
        // routed to the same Endpoint at another price and quality.
        other.id = NodeId(30);
        other.output = false;
        other.inputs[0].from.node = NodeId(10);
        other.inputs[1].from.node = NodeId(20);
        let renumbered = BTreeMap::from([
            (NodeId(10), upstream[&NodeId(1)]),
            (NodeId(20), upstream[&NodeId(2)]),
        ]);
        let endpoint = other.endpoint.as_mut().unwrap();
        endpoint.est_cost_usd = 9.0;
        endpoint.quality = 0.9;
        endpoint.local = !endpoint.local;

        assert_eq!(other.content_key(&renumbered), key);
    }

    #[test]
    fn editor_metadata_changes_no_key_no_compile_result_and_no_cost() {
        use crate::graph::{EditorPosition, NodeEditor};
        let compiled = |editor: Option<NodeEditor>| {
            let mut graph = Graph::default();
            let prompt = graph.add("prompt");
            let video = graph.add("text_to_video");
            graph.connect(prompt, "text", video, "prompt");
            graph.output(video);
            if let Some(editor) = editor {
                for node in [prompt, video] {
                    graph.0.set_editor(node, editor.clone()).unwrap();
                }
            }
            let t2v = endpoint("test/text-to-video", &[T2V]);
            compile_with(graph, &[t2v]).unwrap()
        };
        let plain = compiled(None);

        let tidied = compiled(Some(NodeEditor {
            position: EditorPosition { x: -300, y: 940 },
            collapsed: true,
            comment: Some("Check the light on the lens".to_owned()),
        }));

        assert_eq!(
            tidied, plain,
            "the Execution DAG, so every key and the cost"
        );
        assert!(plain.est_cost_usd > 0.0, "a cost that could have changed");
    }

    /// The key of an Asset source whose param names Asset `id` of a project
    /// where that Asset holds `bytes`.
    fn source_key(id: u64, bytes: &[u8]) -> CacheKey {
        let mut graph = Graph::default();
        let source = graph.add("source");
        graph.set(source, "asset", ParamValue::Asset(AssetId(id)));
        let mut project = project(graph);
        project.assets.push(Asset {
            id: AssetId(id),
            name: "still.png".to_owned(),
            blob: BlobHash::of(bytes),
            spec: MediaSpec::Image(ImageSpec {
                width: 2,
                height: 2,
                codec: "png".to_owned(),
            }),
        });
        compile(
            &project,
            SHOT,
            Revision(3),
            &registry(),
            &[],
            &RoutingPolicy::default(),
        )
        .unwrap()
        .nodes[0]
            .key
    }

    /// Asset ids are per project, and the disk cache is shared across them.
    #[test]
    fn an_asset_param_keys_by_the_assets_bytes_not_its_id() {
        let key = source_key(1, b"one");

        assert_ne!(source_key(1, b"two"), key);
        assert_eq!(source_key(2, b"one"), key);
    }

    /// Compiles an Asset source naming an Asset of `spec`, feeding the input
    /// `input` of a Node of type `to`.
    fn compile_source(spec: MediaSpec, to: &str, input: &str) -> Result<ExecutionDag, Error> {
        let mut graph = Graph::default();
        let source = graph.add("source");
        graph.set(source, "asset", ParamValue::Asset(AssetId(1)));
        let fed = graph.add(to);
        graph.connect(source, "media", fed, input);
        let mut project = project(graph);
        project.assets.push(Asset {
            id: AssetId(1),
            name: "imported".to_owned(),
            blob: BlobHash::of(b"imported"),
            spec,
        });
        compile(
            &project,
            SHOT,
            Revision(3),
            &registry(),
            &[],
            &RoutingPolicy::default(),
        )
    }

    #[test]
    fn an_asset_source_naming_audio_feeds_an_audio_input_and_no_picture_input() {
        let audio = || {
            MediaSpec::Audio(AudioSpec {
                codec: "mp3".to_owned(),
                sample_rate: 44_100,
                channels: 2,
                duration: Rational::whole(1),
            })
        };
        let still = MediaSpec::Image(ImageSpec {
            width: 2,
            height: 2,
            codec: "png".to_owned(),
        });

        let refused = errors(compile_source(audio(), "tint", "frames"));

        let [error] = &refused[..] else {
            panic!("expected one error, got {refused:#?}");
        };
        assert_eq!(
            *error,
            CompileError::MistypedConnection {
                from: PortRef::new(NodeId(1), "media"),
                from_type: PortType::Audio,
                to: PortRef::new(NodeId(2), "frames"),
                to_type: PortType::Frames,
            }
        );
        assert_eq!(
            error.to_string(),
            "Node 1's port \"media\" (audio) can't feed Node 2's port \"frames\" (frames)"
        );
        assert!(compile_source(audio(), "listen", "sound").is_ok());
        assert!(compile_source(still.clone(), "tint", "frames").is_ok());
        assert_eq!(
            errors(compile_source(still, "listen", "sound")).len(),
            1,
            "a picture is not sound"
        );
    }

    /// A still that is Asset 1, and a video that is Asset 2.
    fn a_still_and_a_video() -> Vec<Asset> {
        let still = MediaSpec::Image(ImageSpec {
            width: 2,
            height: 2,
            codec: "png".to_owned(),
        });
        let video = MediaSpec::Video(VideoSpec {
            width: 2,
            height: 2,
            codec: "vp9".to_owned(),
            frame_rate: Rational::whole(24),
            frames: 24,
            duration: Rational::whole(1),
        });
        [("still.png", still), ("clip.webm", video)]
            .into_iter()
            .zip(1..)
            .map(|((name, spec), id)| Asset {
                id: AssetId(id),
                name: name.to_owned(),
                blob: BlobHash::of(name.as_bytes()),
                spec,
            })
            .collect()
    }

    /// What compile says of an Asset source, its param set to `asset`, that
    /// feeds the input `input` of a Node of type `to`.
    fn feeding(asset: Option<ParamValue>, to: &str, input: &str) -> Vec<CompileError> {
        let mut graph = Graph::default();
        let source = graph.add("source");
        if let Some(asset) = asset {
            graph.set(source, "asset", asset);
        }
        let fed = graph.add(to);
        graph.connect(source, "media", fed, input);
        let mut project = project(graph);
        project.assets = a_still_and_a_video();
        match compile(
            &project,
            SHOT,
            Revision(3),
            &registry(),
            &[],
            &RoutingPolicy::default(),
        ) {
            Ok(_) => Vec::new(),
            refused => errors(refused),
        }
    }

    #[test]
    fn an_asset_source_is_typed_by_the_asset_it_names() {
        let [still, video] = [1, 2].map(|id| Some(ParamValue::Asset(AssetId(id))));

        assert_eq!(feeding(still.clone(), "animate", "first_image"), []);
        assert_eq!(feeding(still, "tint", "frames"), [], "as in M1");
        assert_eq!(feeding(video.clone(), "tint", "frames"), [], "as in M1");
        let refused = feeding(video, "animate", "first_image");
        assert_eq!(
            refused,
            [CompileError::MistypedConnection {
                from: PortRef::new(NodeId(1), "media"),
                from_type: PortType::Video,
                to: PortRef::new(NodeId(2), "first_image"),
                to_type: PortType::Image,
            }]
        );
        assert_eq!(
            refused[0].to_string(),
            "Node 1's port \"media\" (video) can't feed Node 2's port \"first_image\" (image)"
        );
    }

    /// It is wired before its Asset is chosen, so the only thing wrong is
    /// what the user still has to do. Text it can never be.
    #[test]
    fn an_asset_source_with_no_asset_yet_may_feed_any_media_input() {
        let (node, param) = (NodeId(1), "asset".to_owned());

        for (to, input) in [
            ("animate", "first_image"),
            ("tint", "frames"),
            ("listen", "sound"),
        ] {
            assert_eq!(
                feeding(None, to, input),
                [CompileError::NoAsset {
                    node,
                    param: param.clone()
                }]
            );
            assert_eq!(
                feeding(Some(ParamValue::Asset(AssetId(9))), to, input),
                [CompileError::UnknownAsset {
                    node,
                    asset: AssetId(9)
                }]
            );
        }
        assert_eq!(feeding(None, "caption", "text").len(), 2);
    }

    #[test]
    fn a_still_is_generated_at_the_frame_size_and_no_rate() {
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        let still = graph.add("text_to_image");
        graph.connect(prompt, "text", still, "prompt");
        graph.output(still);

        let t2i = endpoint("t2i", &[Capability::TextToImage]);
        let dag = compile_with(graph, &[t2i]).unwrap();

        assert_eq!(
            dag.nodes[1].params,
            BTreeMap::from([(
                "frame_size".to_owned(),
                ParamValue::FrameSize(Format::new(1080, 1920).unwrap())
            )])
        );
    }

    #[test]
    fn a_frames_input_accepts_video() {
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        let video = graph.add("text_to_video");
        let tint = graph.add("tint");
        graph.connect(prompt, "text", video, "prompt");
        graph.connect(video, "video", tint, "frames");
        graph.output(tint);

        let dag = compile_with(graph, &[endpoint("t2v", &[T2V])]).unwrap();

        assert_eq!(dag.nodes.len(), 3);
        assert_eq!(dag.est_cost_usd, 0.25);
    }

    #[test]
    fn an_empty_graph_compiles_to_nothing_and_costs_nothing() {
        let dag = compile_with(Graph::default(), &[]).unwrap();

        assert_eq!((dag.nodes.len(), dag.est_cost_usd), (0, 0.0));
    }

    #[test]
    fn compile_reports_every_error_at_once() {
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        graph.output(prompt);
        graph.set(prompt, "colour", ParamValue::Text("red".into()));
        let unrouted = graph.add("text_to_video");
        graph.connect(prompt, "text", unrouted, "prompt");
        graph.set(unrouted, "duration", ParamValue::Text("four".into()));
        let unfed = graph.add("text_to_video");
        graph.pin(unfed, "retired");
        let mystery = graph.add("mystery");
        let (a, b) = (graph.add("caption"), graph.add("caption"));
        graph.connect(a, "text", b, "text");
        graph.connect(b, "text", a, "text");
        let fed_video = graph.add("caption");
        graph.connect(unrouted, "video", fed_video, "text");
        let wrong_ports = graph.add("caption");
        graph.connect(prompt, "words", wrong_ports, "text");
        graph.connect(prompt, "text", wrong_ports, "subtitle");
        let pinned_prompt = graph.add("prompt");
        graph.pin(pinned_prompt, "t2v");

        let errors = errors(compile_with(graph, &[]));

        let expected = [
            CompileError::OutputNodeNotMedia { node: prompt },
            CompileError::UnknownParam {
                node: prompt,
                param: "colour".into(),
            },
            CompileError::MistypedParam {
                node: unrouted,
                param: "duration".into(),
                expected: ParamKind::Rational,
                actual: ParamKind::Text,
            },
            CompileError::NoEligibleEndpoint {
                node: unrouted,
                capability: T2V,
            },
            CompileError::UnconnectedInput {
                node: unfed,
                port: "prompt".into(),
            },
            CompileError::UnknownEndpoint {
                node: unfed,
                endpoint: EndpointId("retired".into()),
            },
            CompileError::UnknownNodeType {
                node: mystery,
                node_type: NodeTypeId::new("mystery"),
            },
            CompileError::Cycle { nodes: vec![a, b] },
            CompileError::MistypedConnection {
                from: PortRef::new(unrouted, "video"),
                from_type: PortType::Video,
                to: PortRef::new(fed_video, "text"),
                to_type: PortType::Text,
            },
            CompileError::UnknownOutput {
                node: prompt,
                port: "words".into(),
            },
            CompileError::UnknownInput {
                node: wrong_ports,
                port: "subtitle".into(),
            },
            CompileError::PinWithoutCapability {
                node: pinned_prompt,
                endpoint: EndpointId("t2v".into()),
            },
        ];
        for error in &expected {
            assert!(errors.contains(error), "missing {error:?} in {errors:#?}");
        }
        assert_eq!(errors.len(), expected.len(), "{errors:#?}");
    }

    #[test]
    fn a_pin_routes_among_several_eligible_endpoints_and_without_one_compile_asks_for_it() {
        let endpoints = [endpoint("a", &[T2V]), endpoint("b", &[T2V])];
        let graph = |pin: Option<&str>| {
            let mut graph = Graph::default();
            let prompt = graph.add("prompt");
            let video = graph.add("text_to_video");
            graph.connect(prompt, "text", video, "prompt");
            if let Some(pin) = pin {
                graph.pin(video, pin);
            }
            (graph, video)
        };

        let (pinned, _) = graph(Some("b"));
        let dag = compile_with(pinned, &endpoints).unwrap();
        let (unpinned, video) = graph(None);
        let errors = errors(compile_with(unpinned, &endpoints));

        assert_eq!(
            dag.nodes[1].endpoint.as_ref().map(|e| &e.id),
            Some(&EndpointId("b".into()))
        );
        assert_eq!(
            errors,
            [CompileError::AmbiguousRouting {
                node: video,
                capability: T2V,
                endpoints: vec![EndpointId("a".into()), EndpointId("b".into())],
            }]
        );
    }

    #[test]
    fn a_pin_to_an_endpoint_without_the_capability_does_not_compile() {
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        let video = graph.add("text_to_video");
        graph.connect(prompt, "text", video, "prompt");
        graph.pin(video, "depth");

        let errors = errors(compile_with(
            graph,
            &[endpoint("depth", &[]), endpoint("t2v", &[T2V])],
        ));

        assert_eq!(
            errors,
            [CompileError::PinLacksCapability {
                node: video,
                endpoint: EndpointId("depth".into()),
                capability: T2V,
            }]
        );
    }

    #[test]
    fn compiling_a_missing_shot_is_refused() {
        let compiled = compile(
            &project(Graph::default()),
            ShotId(99),
            Revision(3),
            &registry(),
            &[],
            &RoutingPolicy::default(),
        );

        assert_eq!(
            compiled.unwrap_err(),
            Error::ShotNotFound { shot: ShotId(99) }
        );
    }
}
