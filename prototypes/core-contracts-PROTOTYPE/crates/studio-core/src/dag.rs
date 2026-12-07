//! Node Graph -> immutable Execution DAG: validate, route, key (ADR-0004, ADR-0006).
use crate::graph::{NodeGraph, ParamValue};
use crate::ids::*;
use crate::media::MediaRef;
use crate::provider::{route, EndpointDescriptor, RoutingPolicy};
use crate::registry::{CostClass, NodeRegistry, NodeVersion};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, Serialize)]
pub struct DagNode {
    pub id: NodeId,
    pub node_type: NodeTypeId,
    pub version: NodeVersion,
    pub params: BTreeMap<String, ParamValue>,
    pub seed: u64,
    pub endpoint: Option<EndpointDescriptor>,
    /// (my input port, upstream node, upstream output port)
    pub inputs: Vec<(PortName, NodeId, PortName)>,
    /// Asset params resolved to blob refs; the key hashes these, not AssetIds.
    pub assets: BTreeMap<AssetId, MediaRef>,
    #[serde(skip)]
    pub cost: CostClass,
    pub output: bool,
    pub key: CacheKey,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExecutionDag {
    pub shot: ShotId,
    pub revision: Revision,
    /// Topological order.
    pub nodes: Vec<DagNode>,
    pub est_cost_usd: f32,
}

pub struct CompileEnv<'a> {
    pub registry: &'a NodeRegistry,
    pub endpoints: &'a [EndpointDescriptor],
    pub policy: &'a RoutingPolicy,
    pub assets: &'a BTreeMap<AssetId, MediaRef>,
}

pub fn compile(g: &NodeGraph, rev: Revision, env: &CompileEnv) -> Result<ExecutionDag, Vec<String>> {
    let mut errors = vec![];
    // --- topo sort (Kahn) ---
    let mut indeg: HashMap<&NodeId, usize> = g.nodes.iter().map(|n| (&n.id, 0)).collect();
    for e in &g.edges {
        *indeg.entry(&e.to.node).or_default() += 1;
    }
    let mut ready: Vec<&NodeId> = g.nodes.iter().map(|n| &n.id).filter(|id| indeg[id] == 0).collect();
    let mut order = vec![];
    while let Some(id) = ready.pop() {
        order.push(id.clone());
        for e in g.edges.iter().filter(|e| &e.from.node == id) {
            let d = indeg.get_mut(&e.to.node).unwrap();
            *d -= 1;
            if *d == 0 {
                ready.push(&e.to.node);
            }
        }
    }
    if order.len() != g.nodes.len() {
        return Err(vec!["Node Graph has a cycle".into()]);
    }

    let mut keys: HashMap<NodeId, CacheKey> = HashMap::new();
    let mut out = vec![];
    let mut cost = 0.0;
    for id in order {
        let n = g.nodes.iter().find(|n| n.id == id).unwrap();
        let Some((desc, _)) = env.registry.get(&n.node_type) else {
            errors.push(format!("{id}: unknown node type {} (Plugin missing?)", n.node_type));
            continue;
        };
        // Plugin pin check: a different installed hash fails to compile (ADR-0016).
        if let NodeVersion::Plugin { plugin, package } = &desc.version {
            match g.plugins.get(plugin) {
                Some(pinned) if pinned == package => {}
                Some(pinned) => errors.push(format!(
                    "{id}: Plugin {plugin} pinned at {pinned:?} but {package:?} is installed; re-pin to use it"
                )),
                None => errors.push(format!("{id}: graph does not pin Plugin {plugin}")),
            }
        }
        // Port type check.
        let mut inputs = vec![];
        for decl in &desc.inputs {
            let Some(e) = g.edges.iter().find(|e| e.to.node == id && e.to.port == decl.name) else {
                errors.push(format!("{id}: input {} unconnected", decl.name));
                continue;
            };
            let up = g.nodes.iter().find(|u| u.id == e.from.node).unwrap();
            let up_desc = &env.registry.get(&up.node_type).unwrap().0;
            let produced = up_desc.outputs.iter().find(|p| p.name == e.from.port).map(|p| &p.ty);
            match produced {
                Some(t) if decl.ty.accepts(t) => {}
                t => errors.push(format!("{id}.{}: expects {:?}, got {t:?}", decl.name, decl.ty)),
            }
            inputs.push((decl.name.clone(), e.from.node.clone(), e.from.port.clone()));
        }
        if n.output && !desc.outputs.iter().all(|p| p.ty.persistable()) {
            errors.push(format!("{id}: an Output Node must produce media (Takes are Assets)"));
        }
        // Routing, pinned into the DAG.
        let endpoint = match desc.capability {
            Some(cap) => match route(cap, n.pin_endpoint.as_ref(), env.policy, env.endpoints) {
                Ok(ep) => {
                    cost += ep.est_cost_usd;
                    Some(ep)
                }
                Err(e) => {
                    errors.push(format!("{id}: {e}"));
                    None
                }
            },
            None => None,
        };
        let mut assets = BTreeMap::new();
        for v in n.params.values() {
            if let ParamValue::Asset(a) = v {
                match env.assets.get(a) {
                    Some(m) => {
                        assets.insert(*a, m.clone());
                    }
                    None => errors.push(format!("{id}: unknown Asset {a:?}")),
                }
            }
        }
        // Cache key: type, version, params, seed, Endpoint + model hash, input keys.
        let mut h = blake3::Hasher::new();
        h.update(n.node_type.0.as_bytes());
        h.update(serde_json::to_string(&desc.version).unwrap().as_bytes());
        for (k, v) in &n.params {
            h.update(k.as_bytes());
            match v {
                ParamValue::Asset(a) => h.update(&assets.get(a).map(|m| m.blob.0).unwrap_or_default()),
                v => h.update(serde_json::to_string(v).unwrap().as_bytes()),
            };
        }
        h.update(&n.seed.to_le_bytes());
        if let Some(ep) = &endpoint {
            h.update(ep.id.0.as_bytes());
            h.update(ep.model_hash.as_bytes());
        }
        for (p, up, up_port) in &inputs {
            h.update(p.0.as_bytes());
            h.update(&keys.get(up).map(|k| k.0).unwrap_or_default());
            h.update(up_port.0.as_bytes());
        }
        let key = BlobHash(*h.finalize().as_bytes());
        keys.insert(id.clone(), key);
        out.push(DagNode {
            id,
            node_type: n.node_type.clone(),
            version: desc.version.clone(),
            params: n.params.clone(),
            seed: n.seed,
            endpoint,
            inputs,
            assets,
            cost: desc.cost,
            output: n.output,
            key,
        });
    }
    if errors.is_empty() {
        Ok(ExecutionDag { shot: g.shot.clone(), revision: rev, nodes: out, est_cost_usd: cost })
    } else {
        Err(errors)
    }
}
