//! The Text to music Node.

use std::collections::{BTreeMap, BTreeSet};

use studio_core::{
    Capability, CostClass, DURATION_PARAM, ExecCtx, ExecError, INSTRUMENTAL_PARAM, JobRequest,
    NodeTypeDescriptor, NodeTypeId, NodeVersion, ParamValue, PortDecl, PortType, Rational, Values,
};

use crate::prompt_and_length;

/// A generic Job Node for `Capability::TextToMusic`: music from its `prompt`
/// input, on its `audio` output. It is at least `duration` seconds long, or as
/// long as the Model finds right if that is 0. Nobody sings in it if it is
/// `instrumental`.
pub const TEXT_TO_MUSIC: &str = "text_to_music";

pub(crate) fn descriptor() -> NodeTypeDescriptor {
    let params = [
        (DURATION_PARAM, ParamValue::Rational(Rational::ZERO)),
        (INSTRUMENTAL_PARAM, ParamValue::Bool(false)),
    ];
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(TEXT_TO_MUSIC),
        version: NodeVersion::Native(1),
        inputs: vec![PortDecl::new("prompt", PortType::Text)],
        outputs: vec![PortDecl::new("audio", PortType::Audio)],
        params: params.map(|(name, value)| (name.to_owned(), value)).into(),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::TextToMusic),
    }
}

/// The Node's Job: its prompt input, the duration compile resolved, if it asks
/// for one, whether nobody may sing, and its seed.
pub(crate) fn request(ctx: &ExecCtx<'_>, inputs: &Values) -> Result<JobRequest, ExecError> {
    let (prompt, duration) = prompt_and_length(TEXT_TO_MUSIC, ctx, inputs)?;
    if prompt.trim().is_empty() {
        let why = format!("the {TEXT_TO_MUSIC} Node has no text to make music from");
        return Err(ExecError::failed(why));
    }
    Ok(JobRequest::TextToMusic {
        prompt,
        duration,
        instrumental: ctx.param(INSTRUMENTAL_PARAM) == Some(&ParamValue::Bool(true)),
        seed: ctx.node.seed,
    })
}
