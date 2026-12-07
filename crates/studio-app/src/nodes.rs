//! The Node types M1 registers. Only the composition root registers Node
//! types (ADR-0003, ADR-0018).

use std::collections::BTreeMap;
use std::sync::Arc;

use studio_core::{
    Capability, CostClass, EDIT_RATE_PARAM, ExecCtx, ExecError, Executor, FRAME_SIZE_PARAM,
    JobNode, JobRequest, NodeRegistry, NodeTypeDescriptor, NodeTypeId, NodeVersion, ParamValue,
    PortDecl, PortType, Rational, Value, Values,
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
    let types: [(NodeTypeDescriptor, Arc<dyn Executor>); 2] = [
        (prompt(), Arc::new(Prompt)),
        (
            text_to_video(),
            Arc::new(JobNode::new(text_to_video_request, &["video"])),
        ),
    ];
    for (descriptor, executor) in types {
        registry
            .register(descriptor, executor)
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

/// Puts the Prompt Node's `text` param on its `text` output.
struct Prompt;

impl Executor for Prompt {
    fn execute(&self, ctx: &ExecCtx<'_>, _: &Values) -> Result<Values, ExecError> {
        let Some(ParamValue::Text(text)) = ctx.param("text") else {
            return Err(ExecError::failed("the prompt has no text param"));
        };
        Ok(Values::from([(
            "text".to_owned(),
            Value::Text(text.clone()),
        )]))
    }
}

/// The Text-to-video Node's Job: its prompt input, its duration, the frame
/// size and Edit Rate compile resolved, and its seed.
fn text_to_video_request(ctx: &ExecCtx<'_>, inputs: &Values) -> Result<JobRequest, ExecError> {
    let missing = |what: &str| ExecError::failed(format!("the Text-to-video Node has no {what}"));
    let prompt = inputs
        .get("prompt")
        .and_then(Value::as_text)
        .ok_or_else(|| missing("prompt text"))?;
    let Some(ParamValue::Rational(duration)) = ctx.param("duration") else {
        return Err(missing("duration"));
    };
    let Some(ParamValue::FrameSize(frame_size)) = ctx.param(FRAME_SIZE_PARAM) else {
        return Err(missing("frame size"));
    };
    let Some(ParamValue::EditRate(rate)) = ctx.param(EDIT_RATE_PARAM) else {
        return Err(missing("Edit Rate"));
    };
    Ok(JobRequest::TextToVideo {
        prompt: prompt.to_owned(),
        duration: *duration,
        frame_size: *frame_size,
        rate: *rate,
        seed: ctx.node.seed,
    })
}
