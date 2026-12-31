//! Feature: Cues, Voices and audio Nodes.

mod dsp;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use studio_core::{
    Capability, CostClass, DURATION_PARAM, ExecCtx, ExecError, Executor, JobNode, JobRequest,
    NodeTypeDescriptor, NodeTypeId, NodeVersion, ParamValue, PortDecl, PortType, Rational, Value,
    Values,
};

pub use dsp::{FADE, GAIN, LOUDNESS_NORMALIZE, MIX, SILENCE_TRIM, TRIM_PAD_OFFSET};

/// A generic Job Node for `Capability::TextToSoundEffect`: a sound effect
/// from its `prompt` input, on its `audio` output. It is at least `duration`
/// seconds long, or as long as the Model finds right if that is 0.
pub const SOUND_EFFECT: &str = "sound_effect";

/// This crate's Node types, for `studio-app` to register.
pub fn node_types() -> Vec<(NodeTypeDescriptor, Arc<dyn Executor>)> {
    let mut types: Vec<(NodeTypeDescriptor, Arc<dyn Executor>)> = vec![(
        sound_effect(),
        Arc::new(JobNode::new(sound_effect_request, &["audio"])),
    )];
    types.extend(dsp::node_types());
    types
}

fn sound_effect() -> NodeTypeDescriptor {
    let any_length = ParamValue::Rational(Rational::ZERO);
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(SOUND_EFFECT),
        version: NodeVersion::Native(1),
        inputs: vec![PortDecl::new("prompt", PortType::Text)],
        outputs: vec![PortDecl::new("audio", PortType::Audio)],
        params: BTreeMap::from([(DURATION_PARAM.to_owned(), any_length)]),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::TextToSoundEffect),
    }
}

/// The Sound effect Node's Job: its prompt input, the duration compile
/// resolved, if it asks for one, and its seed.
fn sound_effect_request(ctx: &ExecCtx<'_>, inputs: &Values) -> Result<JobRequest, ExecError> {
    let missing = |what| ExecError::failed(format!("the {SOUND_EFFECT} Node has no {what}"));
    let prompt = inputs.get("prompt").and_then(Value::as_text);
    let Some(ParamValue::Rational(duration)) = ctx.param(DURATION_PARAM) else {
        return Err(missing("duration"));
    };
    Ok(JobRequest::TextToSoundEffect {
        prompt: prompt.ok_or_else(|| missing("prompt text"))?.to_owned(),
        duration: Some(*duration).filter(|&duration| duration != Rational::ZERO),
        seed: ctx.node.seed,
    })
}
