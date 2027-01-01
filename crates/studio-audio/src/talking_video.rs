//! The Talking video Node.

use std::collections::{BTreeMap, BTreeSet};

use studio_core::{
    Capability, CostClass, ExecCtx, ExecError, Extent, JobRequest, NodeTypeDescriptor, NodeTypeId,
    NodeVersion, PortDecl, PortType, Value, Values,
};

use crate::words_on;

/// A generic Job Node for `Capability::TalkingVideo`: whoever is seen on its
/// `image` input saying what is heard on its `audio` input. What it puts out on
/// `video` has the shape of the one and is as long as the other. Its `prompt`
/// input says what else is to be seen, if it is there and has any words.
pub const TALKING_VIDEO: &str = "talking_video";

pub(crate) fn descriptor() -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(TALKING_VIDEO),
        version: NodeVersion::Native(1),
        inputs: vec![
            PortDecl::new("image", PortType::Image),
            PortDecl::new("audio", PortType::Audio),
            PortDecl::optional("prompt", PortType::Text),
        ],
        outputs: vec![PortDecl::new("video", PortType::Video)],
        params: BTreeMap::new(),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::TalkingVideo),
    }
}

/// The Node's Job: its image, its sound, its prompt, if it has one, and its
/// seed. A size and a length that weren't known at compile are only now held
/// against those the Endpoint takes.
pub(crate) fn request(ctx: &ExecCtx<'_>, inputs: &Values) -> Result<JobRequest, ExecError> {
    let media = |port: &str| {
        let media = inputs.get(port).and_then(Value::as_media);
        media.ok_or_else(|| ExecError::failed(format!("the {TALKING_VIDEO} Node has no {port}")))
    };
    let (image, audio) = (media("image")?, media("audio")?);
    if let Some(size) = Extent::of(&image.spec).frame_size {
        ctx.hold_to_limits(|limits| limits.take_picture(size))?;
    }
    Ok(JobRequest::TalkingVideo {
        image: image.clone(),
        audio: ctx.sound_to_send(audio)?,
        prompt: words_on("prompt", inputs).map(str::to_owned),
        seed: ctx.node.seed,
    })
}
