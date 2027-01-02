//! What a Run needn't make again. Compile says what every Node costs; which
//! of those costs are already paid depends on what the engine has cached and
//! has under way at that moment, so it is told beside the Execution DAG and
//! never in it: the DAG stays the same for the same graph (ADR-0004).

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::compile::{DagNode, ExecutionDag};
use crate::graph::NodeId;
use crate::pricing::Estimate;

/// Which results of an Execution DAG are there already, and what a Run of it
/// would newly cost, as of the moment it was asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Reuse {
    /// The Nodes whose result is cached, in the DAG's order.
    pub cached: Vec<NodeId>,
    /// The Nodes whose result is being made by a Run in progress, which
    /// another Run joins, in the DAG's order.
    pub in_flight: Vec<NodeId>,
    /// What a Run of the DAG would add to what is already paid for: the cost
    /// of every other Node. Nodes with the same key share one result, which
    /// is counted once.
    pub new_cost: Estimate,
    /// The Nodes that render only the outputs a Run needs, and which of those are
    /// cached, in the DAG's order.
    // A list and not a map: within a tagged enum, as a reply is, serde can't read the
    // keys of a map as numbers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cached_outputs: Vec<CachedOutputs>,
}

/// Which outputs of one Node are cached for its current key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CachedOutputs {
    pub node: NodeId,
    /// The names of their ports, in the order that the Node declares them.
    pub outputs: Vec<String>,
}

/// Where the engine has a Node's result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standing {
    Cached,
    InFlight,
    /// Nowhere: a Run makes it.
    Missing,
}

impl Reuse {
    /// The names of the output ports of `node` that are cached, if it is one that
    /// renders only what a Run needs.
    pub fn cached_outputs_of(&self, node: NodeId) -> &[String] {
        let mut nodes = self.cached_outputs.iter();
        let cached = nodes.find(|cached| cached.node == node);
        cached.map_or(&[], |cached| &cached.outputs)
    }

    /// What `dag` can reuse, given where each Node's result stands.
    pub(crate) fn of(dag: &ExecutionDag, standing: impl Fn(&DagNode) -> Standing) -> Reuse {
        let mut reuse = Reuse {
            cached: Vec::new(),
            in_flight: Vec::new(),
            new_cost: Estimate::default(),
            cached_outputs: Vec::new(),
        };
        let mut counted = BTreeSet::new();
        for node in &dag.nodes {
            match standing(node) {
                Standing::Cached => reuse.cached.push(node.id),
                Standing::InFlight => reuse.in_flight.push(node.id),
                Standing::Missing if counted.insert(node.key) => {
                    reuse.new_cost = reuse.new_cost + node.cost.unwrap_or_default();
                }
                Standing::Missing => {}
            }
        }
        reuse
    }

    /// The Nodes of `dag`, which this was made of, whose result a Run has to
    /// make, in the DAG's order. Any of those that share a key may be the one
    /// that makes it.
    pub(crate) fn missing<'a>(&self, dag: &'a ExecutionDag) -> Vec<&'a DagNode> {
        let there = |id| self.cached.contains(id) || self.in_flight.contains(id);
        dag.nodes.iter().filter(|node| !there(&node.id)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Reply;
    use crate::blobs::BlobHash;
    use crate::compile::CacheKey;
    use crate::model::Revision;
    use crate::money::Usd;
    use crate::node_types::{NodeTypeId, NodeVersion};
    use crate::storyboard::ShotId;

    fn node(id: u64, key: &str, cost: Option<Estimate>) -> DagNode {
        DagNode {
            voice: None,
            characters: Vec::new(),
            camera: None,
            sound_length: None,
            id: NodeId(id),
            node_type: NodeTypeId::new("any"),
            version: NodeVersion::Native(1),
            params: Default::default(),
            assets: Default::default(),
            set: None,
            seed: 0,
            endpoint: None,
            cost,
            takes_user_media: false,
            makes_user_media: false,
            made_from: Vec::new(),
            warnings: Vec::new(),
            rejected: Vec::new(),
            inputs: Vec::new(),
            output: false,
            key: CacheKey(BlobHash::of(key.as_bytes())),
        }
    }

    fn cents(cents: u64) -> Option<Estimate> {
        Some(Estimate::exactly(Usd::from_cents(cents)))
    }

    fn reuse(nodes: Vec<DagNode>, cached: &[u64], in_flight: &[u64]) -> Reuse {
        let dag = ExecutionDag {
            owner: ShotId(1).into(),
            revision: Revision(1),
            nodes,
            cost: Estimate::default(),
            est_cost_usd: 0.0,
        };
        Reuse::of(&dag, |node| match node.id.0 {
            id if cached.contains(&id) => Standing::Cached,
            id if in_flight.contains(&id) => Standing::InFlight,
            _ => Standing::Missing,
        })
    }

    #[test]
    fn the_new_cost_leaves_out_what_is_cached_or_in_flight() {
        let nodes = || {
            vec![
                node(1, "prompt", None),
                node(2, "still", cents(4)),
                node(3, "video", cents(50)),
                node(4, "other", cents(7)),
            ]
        };

        let nothing_yet = reuse(nodes(), &[], &[]);
        let some = reuse(nodes(), &[1, 2], &[3]);

        assert_eq!(nothing_yet.new_cost, cents(61).unwrap());
        assert_eq!(some.cached, [NodeId(1), NodeId(2)]);
        assert_eq!(some.in_flight, [NodeId(3)]);
        assert_eq!(some.new_cost, cents(7).unwrap());
    }

    #[test]
    fn a_minimum_that_is_cached_leaves_the_new_cost_exact() {
        let at_least = Estimate {
            usd: Usd::from_cents(5),
            minimum: true,
        };
        let nodes = || vec![node(1, "a", Some(at_least)), node(2, "b", cents(1))];

        assert!(reuse(nodes(), &[], &[]).new_cost.minimum);
        assert_eq!(reuse(nodes(), &[1], &[]).new_cost, cents(1).unwrap());
    }

    #[test]
    fn nodes_that_share_a_result_pay_for_it_once() {
        let twins = vec![node(1, "same", cents(9)), node(2, "same", cents(9))];

        assert_eq!(reuse(twins, &[], &[]).new_cost, cents(9).unwrap());
    }

    #[test]
    fn a_reply_says_which_outputs_are_cached_and_can_be_read_again() {
        let nodes = vec![node(1, "render", None)];
        let dag = ExecutionDag {
            owner: ShotId(1).into(),
            revision: Revision(1),
            nodes,
            cost: Estimate::default(),
            est_cost_usd: 0.0,
        };
        let mut reuse = Reuse::of(&dag, |_| Standing::Cached);
        reuse.cached_outputs.push(CachedOutputs {
            node: NodeId(1),
            outputs: vec!["depth".to_owned()],
        });
        let reply = Reply::Compiled { dag, reuse };

        let wire = serde_json::to_string(&reply).unwrap();

        assert_eq!(serde_json::from_str::<Reply>(&wire).unwrap(), reply);
    }
}
