//! How long the videos are that a Shot's camera feeds.

use studio_core::{
    DURATION_PARAM, NodeId, NodeTypeDescriptor, ParamValue, PortType, Rational, Shot,
};

use crate::compiled::Compiled;

/// The length of the longest video among the Nodes that the camera of `shot`
/// feeds, by itself or with the whole Set: what the Endpoint makes, as compile last said, or else what the Node
/// asks for.
pub(crate) fn longest_fed(
    shot: &Shot,
    types: &[NodeTypeDescriptor],
    compiled: Option<&Compiled>,
) -> Option<Rational> {
    let graph = &shot.graph;
    let type_of = |id: NodeId| {
        let node = graph.node(id)?;
        types.iter().find(|of| of.id == node.node_type)
    };
    let has_camera = |id: NodeId, port: &str| {
        let outputs = type_of(id).map_or(&[][..], |of| &of.outputs);
        outputs
            .iter()
            .any(|o| o.name == port && matches!(o.ty, PortType::Camera | PortType::Set))
    };
    let length = |id: NodeId| {
        let made = compiled.and_then(|compiled| compiled.node(id));
        let asked = || graph.node(id)?.params.get(DURATION_PARAM);
        let default = || type_of(id)?.params.get(DURATION_PARAM);
        let length = (made.and_then(|node| node.params.get(DURATION_PARAM)))
            .or_else(asked)
            .or_else(default);
        match length {
            Some(ParamValue::Rational(length)) if *length > Rational::ZERO => Some(*length),
            _ => None,
        }
    };
    let connections = graph.connections.iter();
    connections
        .filter(|wire| has_camera(wire.from.node, &wire.from.port))
        .filter_map(|wire| length(wire.to.node))
        .max()
}
