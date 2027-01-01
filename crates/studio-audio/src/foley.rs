//! The Video to audio Node.

use std::collections::{BTreeMap, BTreeSet};

use studio_core::{
    Capability, CostClass, ExecCtx, ExecError, Extent, JobRequest, NodeTypeDescriptor, NodeTypeId,
    NodeVersion, PortDecl, PortType, Value, Values,
};

/// A generic Job Node for `Capability::VideoToAudio`: the effects and ambience
/// that go with its `video` input, on its `audio` output, as long as that is.
/// Its `prompt` input says what is to be heard. Without one, or without words
/// on it, the Model goes by the picture alone.
pub const VIDEO_TO_AUDIO: &str = "video_to_audio";

pub(crate) fn descriptor() -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(VIDEO_TO_AUDIO),
        version: NodeVersion::Native(1),
        inputs: vec![
            PortDecl::new("video", PortType::Video),
            PortDecl::optional("prompt", PortType::Text),
        ],
        outputs: vec![PortDecl::new("audio", PortType::Audio)],
        params: BTreeMap::new(),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::VideoToAudio),
    }
}

/// The Node's Job: its video, its prompt, if it has one, and its seed. A video
/// whose length wasn't known at compile is only now held against those the
/// Endpoint takes.
pub(crate) fn request(ctx: &ExecCtx<'_>, inputs: &Values) -> Result<JobRequest, ExecError> {
    let video = inputs.get("video").and_then(Value::as_media);
    let video = video
        .ok_or_else(|| ExecError::failed(format!("the {VIDEO_TO_AUDIO} Node has no video")))?;
    let length = Extent::of(&video.spec).duration;
    if let Some((length, endpoint)) = length.zip(ctx.node.endpoint.as_ref()) {
        let taken = endpoint.limits.take_length(length);
        taken.map_err(|unmet| ExecError::failed(format!("{}: {unmet}", endpoint.id)))?;
    }
    let prompt = inputs.get("prompt").and_then(Value::as_text);
    Ok(JobRequest::VideoToAudio {
        video: video.clone(),
        prompt: prompt
            .filter(|prompt| !prompt.trim().is_empty())
            .map(str::to_owned),
        seed: ctx.node.seed,
    })
}
