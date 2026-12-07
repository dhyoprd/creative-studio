//! The Node types M1 registers. Only the composition root registers Node
//! types (ADR-0003, ADR-0018).

use std::collections::BTreeMap;

use studio_core::{
    Capability, CostClass, NodeRegistry, NodeTypeDescriptor, NodeTypeId, NodeVersion, ParamValue,
    PortDecl, PortType, Rational,
};

/// A text source Node: its `text` param on its `text` output.
pub const PROMPT: &str = "prompt";
/// A generic Job Node for `Capability::TextToVideo`: video from its
/// `prompt` input, `duration` seconds long, at the frame size and Edit Rate
/// compile resolves.
pub const TEXT_TO_VIDEO: &str = "text_to_video";

/// The default length of a Text-to-video Node's video, in seconds.
const DEFAULT_DURATION_SECONDS: i64 = 4;

/// Every Node type M1 registers.
pub fn node_types() -> NodeRegistry {
    let mut registry = NodeRegistry::default();
    for descriptor in [prompt(), text_to_video()] {
        registry
            .register(descriptor)
            .unwrap_or_else(|id| panic!("Node type {id} is registered twice"));
    }
    registry
}

fn prompt() -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        id: NodeTypeId::new(PROMPT),
        version: NodeVersion::Native(1),
        inputs: Vec::new(),
        outputs: vec![PortDecl::new("text", PortType::Text)],
        params: BTreeMap::from([("text".to_owned(), ParamValue::Text(String::new()))]),
        cost: CostClass::Cheap,
        capability: None,
    }
}

fn text_to_video() -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        id: NodeTypeId::new(TEXT_TO_VIDEO),
        version: NodeVersion::Native(1),
        inputs: vec![PortDecl::new("prompt", PortType::Text)],
        outputs: vec![PortDecl::new("video", PortType::Video)],
        params: BTreeMap::from([(
            "duration".to_owned(),
            ParamValue::Rational(Rational::whole(DEFAULT_DURATION_SECONDS)),
        )]),
        cost: CostClass::Expensive,
        capability: Some(Capability::TextToVideo),
    }
}
