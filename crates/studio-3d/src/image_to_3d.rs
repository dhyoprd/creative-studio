//! The Image to 3D Node.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use studio_core::{
    Capability, CostClass, ExecCtx, ExecError, Executor, Extent, FRONT_INPUT, JobNode, JobRequest,
    KIND_PARAM, MediaRef, NodeTypeDescriptor, NodeTypeId, NodeVersion, PBR_MATERIALS_PARAM,
    ParamValue, PortDecl, PortType, SideImage, SideView, ThreeDKind, Value, Values,
};

/// A generic Job Node for `Capability::ImageTo3D`: a mesh or a splat, as its
/// `kind` param says, of the thing on its `front` input. What it looks like from
/// its left, its back and its right may be on the inputs of those names. Its
/// `pbr_materials` param insists on physically based materials.
pub const IMAGE_TO_3D: &str = "image_to_3d";

pub(crate) fn node_type() -> (NodeTypeDescriptor, Arc<dyn Executor>) {
    let sides = SideView::ALL.map(|view| PortDecl::optional(view.input(), PortType::Image));
    let params = [
        (KIND_PARAM, ParamValue::ThreeDKind(ThreeDKind::default())),
        (PBR_MATERIALS_PARAM, ParamValue::Bool(false)),
    ];
    let descriptor = NodeTypeDescriptor {
        id: NodeTypeId::new(IMAGE_TO_3D),
        version: NodeVersion::Native(1),
        inputs: [PortDecl::new(FRONT_INPUT, PortType::Image)]
            .into_iter()
            .chain(sides)
            .collect(),
        outputs: vec![PortDecl::new("media", PortType::ThreeD)],
        params: params.map(|(name, value)| (name.to_owned(), value)).into(),
        ranges: BTreeMap::new(),
        ordered_params: Vec::new(),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::ImageTo3D),
    };
    (descriptor, Arc::new(JobNode::new(request, &["media"])))
}

/// The Node's Job. The size of an image that wasn't known at compile is only
/// now held against those the Endpoint takes.
fn request(ctx: &ExecCtx<'_>, inputs: &Values) -> Result<JobRequest, ExecError> {
    let missing = |what| ExecError::failed(format!("the {IMAGE_TO_3D} Node has no {what}"));
    let image = |port: &str| -> Result<Option<MediaRef>, ExecError> {
        let Some(image) = inputs.get(port).and_then(Value::as_media) else {
            return Ok(None);
        };
        if let Some(size) = Extent::of(&image.spec).frame_size {
            ctx.hold_to_limits(|limits| limits.picture.take(size))?;
        }
        Ok(Some(image.clone()))
    };
    let front = image(FRONT_INPUT)?.ok_or_else(|| missing(FRONT_INPUT))?;
    let mut sides = Vec::new();
    for view in SideView::ALL {
        let image = image(view.input())?;
        sides.extend(image.map(|image| SideImage { view, image }));
    }
    let Some(&ParamValue::ThreeDKind(kind)) = ctx.param(KIND_PARAM) else {
        return Err(missing(KIND_PARAM));
    };
    Ok(JobRequest::ImageTo3D {
        front,
        sides,
        kind,
        pbr_materials: ctx.param(PBR_MATERIALS_PARAM) == Some(&ParamValue::Bool(true)),
        seed: ctx.node.seed,
    })
}
