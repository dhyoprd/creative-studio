//! The Lip-sync Node.

use std::collections::{BTreeMap, BTreeSet};

use studio_core::{
    Capability, CostClass, ExecCtx, ExecError, Extent, JobRequest, NodeTypeDescriptor, NodeTypeId,
    NodeVersion, PortDecl, PortType, Values,
};

use crate::media_on;

/// A generic Job Node for `Capability::LipSync`: its `video` input again, with
/// the lips of whoever is seen in it moving to its `audio` input. What it puts
/// out on `video` is as large and as long and has the same rate. A shorter sound
/// is filled up with silence, and a longer one is an error.
pub const LIP_SYNC: &str = "lip_sync";

pub(crate) fn descriptor() -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(LIP_SYNC),
        version: NodeVersion::Native(1),
        inputs: vec![
            PortDecl::new("video", PortType::Video),
            PortDecl::new("audio", PortType::Audio),
        ],
        outputs: vec![PortDecl::new("video", PortType::Video)],
        params: BTreeMap::new(),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::LipSync),
    }
}

/// The Node's Job: its video, its sound for as long as that is, and its seed.
/// Lengths that weren't known at compile are only now held against each other,
/// and they and the size against those the Endpoint takes.
pub(crate) fn request(ctx: &ExecCtx<'_>, inputs: &Values) -> Result<JobRequest, ExecError> {
    let video = media_on(LIP_SYNC, "video", inputs)?;
    let audio = media_on(LIP_SYNC, "audio", inputs)?;
    let given = Extent::of(&video.spec);
    if let Some(size) = given.frame_size {
        ctx.hold_to_limits(|limits| limits.picture.take(size))?;
    }
    let length = given
        .duration
        .ok_or_else(|| ExecError::failed("what it is given is no video"))?;
    ctx.hold_to_limits(|limits| limits.take_length(length))?;
    Ok(JobRequest::LipSync {
        video: video.clone(),
        audio: ctx.sound_to_go_with(audio, length)?,
        seed: ctx.node.seed,
    })
}
