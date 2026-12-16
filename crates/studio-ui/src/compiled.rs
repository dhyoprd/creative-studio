//! What compile says of the selected Shot's Node Graph (ADR-0004): which
//! Endpoint each Node would be routed to and what the Run would cost, or
//! every reason the graph does not compile. It is the engine's answer to a
//! read-only query, kept only to be drawn; it is never project data.

use std::collections::BTreeSet;

use studio_core::{CompileError, EndpointDescriptor, ExecutionDag, NodeGraph, NodeId, ShotId};

/// The compile query's answer for one Shot.
#[derive(Debug, Clone)]
pub(crate) struct Compiled {
    shot: ShotId,
    outcome: Outcome,
}

#[derive(Debug, Clone)]
enum Outcome {
    Routed(ExecutionDag),
    Invalid(Vec<CompileError>),
}

impl Compiled {
    /// A Node Graph that compiled to `dag`.
    pub(crate) fn routed(dag: ExecutionDag) -> Compiled {
        Compiled {
            shot: dag.shot,
            outcome: Outcome::Routed(dag),
        }
    }

    /// A Node Graph of `shot` that doesn't compile, for every one of `errors`.
    pub(crate) fn invalid(shot: ShotId, errors: Vec<CompileError>) -> Compiled {
        Compiled {
            shot,
            outcome: Outcome::Invalid(errors),
        }
    }

    /// This answer, if it is about `shot`.
    pub(crate) fn of(&self, shot: ShotId) -> Option<&Compiled> {
        (self.shot == shot).then_some(self)
    }

    /// The Endpoint Routing chose for `node`, if it asks for a Capability.
    pub(crate) fn endpoint_of(&self, node: NodeId) -> Option<&EndpointDescriptor> {
        match &self.outcome {
            Outcome::Routed(dag) => dag
                .nodes
                .iter()
                .find(|n| n.id == node)
                .and_then(|n| n.endpoint.as_ref()),
            Outcome::Invalid(_) => None,
        }
    }

    /// What a Run of the whole graph would cost, in US dollars, if nothing
    /// were cached. Unknown while the graph doesn't compile.
    pub(crate) fn estimated_cost_usd(&self) -> Option<f32> {
        match &self.outcome {
            Outcome::Routed(dag) => Some(dag.est_cost_usd),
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
            Outcome::Routed(_) => &[],
            Outcome::Invalid(errors) => errors,
        }
    }
}

/// An amount of money as the panels show it.
pub(crate) fn dollars(usd: f32) -> String {
    format!("${usd:.2}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_core::{Node, NodeEditor, NodeTypeId};

    fn graph_of(nodes: &[u64]) -> NodeGraph {
        let mut graph = NodeGraph::default();
        graph.nodes = nodes
            .iter()
            .map(|id| Node {
                id: NodeId(*id),
                node_type: NodeTypeId::new("prompt"),
                params: Default::default(),
                output: false,
                pin: None,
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
            ShotId(1),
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
            ShotId(1),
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
        let compiled = Compiled::invalid(ShotId(1), vec![]);

        assert!(compiled.of(ShotId(1)).is_some());
        assert!(compiled.of(ShotId(2)).is_none());
    }

    #[test]
    fn money_is_shown_in_dollars_and_cents() {
        assert_eq!(dollars(0.01), "$0.01");
        assert_eq!(dollars(0.0), "$0.00");
        assert_eq!(dollars(12.345), "$12.35");
    }
}
