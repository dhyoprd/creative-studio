//! What compile says of the selected Node Graph (ADR-0004): which
//! Endpoint each Node would be routed to and what the Run would cost, or
//! every reason the graph does not compile. It is the engine's answer to a
//! read-only query, kept only to be drawn; it is never project data.

use std::collections::BTreeSet;

use studio_core::{
    CompileError, DagNode, EndpointDescriptor, Estimate, ExecutionDag, NodeGraph, NodeId, Owner,
    Reuse, Usd,
};

/// The compile query's answer for one Shot or Cue.
#[derive(Debug, Clone)]
pub(crate) struct Compiled {
    owner: Owner,
    outcome: Outcome,
}

#[derive(Debug, Clone)]
enum Outcome {
    Routed { dag: ExecutionDag, reuse: Reuse },
    Invalid(Vec<CompileError>),
}

/// Where the engine has a Node's result.
enum Standing {
    Cached,
    InFlight,
    Missing,
}

/// What a Run would add for a Node's Job to what is already paid for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum NewCost {
    /// Nothing: its result is cached.
    Cached,
    /// Nothing: a Run under way is making its result.
    InFlight,
    Costs(Estimate),
}

impl Compiled {
    /// A Node Graph that compiled to `dag`, of which `reuse` is made already.
    pub(crate) fn routed(dag: ExecutionDag, reuse: Reuse) -> Compiled {
        Compiled {
            owner: dag.owner,
            outcome: Outcome::Routed { dag, reuse },
        }
    }

    /// A Node Graph of `owner` that doesn't compile, for every one of `errors`.
    pub(crate) fn invalid(owner: Owner, errors: Vec<CompileError>) -> Compiled {
        Compiled {
            owner,
            outcome: Outcome::Invalid(errors),
        }
    }

    /// This answer, if it is about `owner`.
    pub(crate) fn of(&self, owner: Owner) -> Option<&Compiled> {
        (self.owner == owner).then_some(self)
    }

    /// The Endpoint Routing chose for `node`, if it asks for a Capability.
    pub(crate) fn endpoint_of(&self, node: NodeId) -> Option<&EndpointDescriptor> {
        self.node(node)?.endpoint.as_ref()
    }

    /// What a Run would add for the Job of `node`, if it has one.
    pub(crate) fn new_cost_of(&self, node: NodeId) -> Option<NewCost> {
        let cost = self.node(node)?.cost?;
        Some(match self.standing(node)? {
            Standing::Cached => NewCost::Cached,
            Standing::InFlight => NewCost::InFlight,
            Standing::Missing => NewCost::Costs(cost),
        })
    }

    /// Why there is no result of `node` to keep, unless there is.
    pub(crate) fn why_no_result(&self, node: NodeId) -> Option<&'static str> {
        match self.standing(node) {
            None => Some("The Node Graph has problems to solve first"),
            Some(Standing::Cached) => None,
            Some(Standing::InFlight) => Some("It is being made"),
            Some(Standing::Missing) => Some("Run the Node first: it has no result as it is now"),
        }
    }

    /// Where the result of `node` is, if the graph compiles.
    fn standing(&self, node: NodeId) -> Option<Standing> {
        let Outcome::Routed { reuse, .. } = &self.outcome else {
            return None;
        };
        Some(if reuse.cached.contains(&node) {
            Standing::Cached
        } else if reuse.in_flight.contains(&node) {
            Standing::InFlight
        } else {
            Standing::Missing
        })
    }

    /// The names of the output ports already cached for a multi-pass Node,
    /// in port declaration order.
    pub(crate) fn cached_outputs(&self, node: NodeId) -> &[String] {
        match &self.outcome {
            Outcome::Routed { reuse, .. } => {
                reuse.cached_outputs.get(&node).map_or(&[], Vec::as_slice)
            }
            Outcome::Invalid(_) => &[],
        }
    }

    /// What `node` compiled to, if the graph compiles.
    pub(crate) fn node(&self, node: NodeId) -> Option<&DagNode> {
        match &self.outcome {
            Outcome::Routed { dag, .. } => dag.nodes.iter().find(|n| n.id == node),
            Outcome::Invalid(_) => None,
        }
    }

    /// What a Run of the whole graph would cost if nothing were cached.
    /// Unknown while the graph doesn't compile.
    pub(crate) fn full_cost(&self) -> Option<Estimate> {
        match &self.outcome {
            Outcome::Routed { dag, .. } => Some(dag.cost),
            Outcome::Invalid(_) => None,
        }
    }

    /// What a Run of the whole graph would add to what is already paid for.
    /// Unknown while the graph doesn't compile.
    pub(crate) fn new_cost(&self) -> Option<Estimate> {
        match &self.outcome {
            Outcome::Routed { reuse, .. } => Some(reuse.new_cost),
            Outcome::Invalid(_) => None,
        }
    }

    /// The problems that are about `node`.
    pub(crate) fn errors_of(&self, node: NodeId) -> Vec<&CompileError> {
        self.errors()
            .iter()
            .filter(|error| error.nodes().contains(&node))
            .collect()
    }

    /// The problems that are about no Node `graph` has, and so belong to the
    /// graph as a whole.
    pub(crate) fn errors_of_graph(&self, graph: &NodeGraph) -> Vec<&CompileError> {
        let drawn: BTreeSet<NodeId> = graph.nodes.iter().map(|node| node.id).collect();
        self.errors()
            .iter()
            .filter(|error| !error.nodes().iter().any(|node| drawn.contains(node)))
            .collect()
    }

    fn errors(&self) -> &[CompileError] {
        match &self.outcome {
            Outcome::Routed { .. } => &[],
            Outcome::Invalid(errors) => errors,
        }
    }
}

/// An amount of money as the panels show it: to the nearest cent, but never
/// as nothing if it is something.
pub(crate) fn dollars(usd: Usd) -> String {
    const CENT: u64 = Usd::from_cents(1).as_nanos();
    // Halves up, without passing the largest amount.
    let cents = usd.as_nanos() / CENT + u64::from(usd.as_nanos() % CENT >= CENT / 2);
    if cents == 0 && usd > Usd::ZERO {
        return "<$0.01".to_owned();
    }
    format!("${}.{:02}", cents / 100, cents % 100)
}

/// An estimate as the panels show it.
pub(crate) fn estimated(cost: Estimate) -> String {
    let usd = dollars(cost.usd);
    if cost.minimum {
        format!("at least {usd}")
    } else {
        usd
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use studio_core::{
        BlobHash, CacheKey, Capability, CompileWarning, CueId, Node, NodeEditor, NodeTypeId,
        NodeVersion, Revision, ShotId,
    };

    /// Shot 1, whose Node 1 goes to `test/one` for $0.10 with `warnings`, and
    /// is cached or not.
    pub(crate) fn one_node(warnings: Vec<CompileWarning>, cached: bool) -> Compiled {
        let node = NodeId(1);
        let video = &[Capability::TextToVideo];
        let cost = Estimate::exactly(Usd::from_cents(10));
        let routed = DagNode {
            voice: None,
            characters: Vec::new(),
            camera: None,
            sound_length: None,
            id: node,
            node_type: NodeTypeId::new("text_to_video"),
            version: NodeVersion::Native(1),
            params: Default::default(),
            assets: Default::default(),
            set: None,
            seed: 0,
            endpoint: Some(EndpointDescriptor::new(
                "test/one", "test", "film", "1", video,
            )),
            cost: Some(cost),
            takes_user_media: false,
            makes_user_media: false,
            made_from: Vec::new(),
            warnings,
            rejected: Vec::new(),
            inputs: Vec::new(),
            output: true,
            key: CacheKey(BlobHash::of(b"one")),
        };
        let dag = ExecutionDag {
            owner: ShotId(1).into(),
            revision: Revision(1),
            nodes: vec![routed],
            cost,
            est_cost_usd: 0.1,
        };
        let reuse = Reuse {
            cached: cached.then_some(node).into_iter().collect(),
            in_flight: Vec::new(),
            new_cost: cost,
            cached_outputs: Default::default(),
        };
        Compiled::routed(dag, reuse)
    }

    pub(crate) fn graph_of(nodes: &[u64]) -> NodeGraph {
        let mut graph = NodeGraph::default();
        graph.nodes = nodes
            .iter()
            .map(|id| Node {
                id: NodeId(*id),
                node_type: NodeTypeId::new("prompt"),
                params: Default::default(),
                output: false,
                pin: None,
                allow_other_models: false,
                seed: 0,
                editor: NodeEditor::default(),
            })
            .collect();
        graph
    }

    fn unconnected(node: u64) -> CompileError {
        CompileError::UnconnectedInput {
            node: NodeId(node),
            port: "prompt".to_owned(),
        }
    }

    #[test]
    fn each_problem_is_attached_to_every_node_it_names() {
        let compiled = Compiled::invalid(
            ShotId(1).into(),
            vec![
                unconnected(2),
                CompileError::Cycle {
                    nodes: vec![NodeId(1), NodeId(2)],
                },
            ],
        );

        assert_eq!(compiled.errors_of(NodeId(1)).len(), 1);
        assert_eq!(compiled.errors_of(NodeId(2)).len(), 2);
        assert!(compiled.errors_of(NodeId(3)).is_empty());
    }

    #[test]
    fn a_problem_naming_no_node_of_the_graph_belongs_to_the_graph() {
        let compiled = Compiled::invalid(
            ShotId(1).into(),
            vec![
                unconnected(1),
                CompileError::Cycle { nodes: vec![] },
                unconnected(9),
            ],
        );

        let graph = compiled.errors_of_graph(&graph_of(&[1, 2]));

        assert_eq!(graph.len(), 2, "{graph:?}");
        assert!(!graph.contains(&&unconnected(1)));
    }

    #[test]
    fn an_answer_is_only_about_its_own_shot() {
        let compiled = Compiled::invalid(ShotId(1).into(), vec![]);

        assert!(compiled.of(ShotId(1).into()).is_some());
        assert!(compiled.of(ShotId(2).into()).is_none());
        assert!(compiled.of(CueId(1).into()).is_none());
    }

    #[test]
    fn money_is_shown_in_dollars_and_cents() {
        let shown = |usd: &str| dollars(usd.parse().unwrap());

        assert_eq!(shown("0.01"), "$0.01");
        assert_eq!(shown("0"), "$0.00");
        assert_eq!(shown("12.345"), "$12.35");
        assert_eq!(shown("0.0049"), "<$0.01", "not free");
    }

    #[test]
    fn a_minimum_says_so() {
        let cost = |minimum| Estimate {
            usd: Usd::from_cents(50),
            minimum,
        };

        assert_eq!(estimated(cost(false)), "$0.50");
        assert_eq!(estimated(cost(true)), "at least $0.50");
    }
}
