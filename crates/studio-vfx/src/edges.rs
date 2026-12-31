//! The Edges Node: the outlines of a still or a video, white on black, as a
//! Control Map of edges is drawn.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use studio_core::{
    CostClass, ExecCtx, ExecError, Executor, Frame, FrameRequest, Millionths, NodeTypeDescriptor,
    NodeTypeId, NodeVersion, ParamValue, PixelFormat, PortDecl, PortType, Value, Values,
};

use crate::canny::{Picture, outlines};

/// The outlines of the image or video on its `media` input, as large and in
/// the same time, on its `edges` output.
pub const EDGES: &str = "edges";

/// How steep a change must be to continue an outline, and to begin one. They
/// are what the Models that take edges were mostly trained with, and suit a
/// photo. The steepest change there is, from black to white, is 1020 straight
/// across and up to 1530 at a slant.
const LOW: (&str, i64) = ("low_threshold", 100);
const HIGH: (&str, i64) = ("high_threshold", 200);

pub(crate) fn node_type() -> (NodeTypeDescriptor, Arc<dyn Executor>) {
    let [low, high] = [LOW, HIGH].map(|(name, value)| {
        let value = Millionths::from_millionths(value * Millionths::ONE.millionths());
        let value = value.expect("a threshold is no larger than a number can be");
        (name.to_owned(), ParamValue::Number(value))
    });
    let descriptor = NodeTypeDescriptor {
        id: NodeTypeId::new(EDGES),
        version: NodeVersion::Native(1),
        inputs: vec![PortDecl::new("media", PortType::Frames)],
        // Compile types it as the image or the video its input is.
        outputs: vec![PortDecl::new("edges", PortType::Frames)],
        ordered_params: vec![[low.0.clone(), high.0.clone()]],
        ranges: BTreeMap::new(),
        params: BTreeMap::from([low, high]),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Cheap,
        capability: None,
    };
    (descriptor, Arc::new(Edges))
}

/// Finds the outlines of each Frame by itself.
struct Edges;

impl Executor for Edges {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let input = inputs
            .get("media")
            .and_then(Value::as_media)
            .ok_or_else(|| ExecError::failed("Edges has no media"))?;
        let threshold = |(name, _): (&str, i64)| match ctx.param(name) {
            Some(ParamValue::Number(threshold)) => Ok(*threshold),
            _ => Err(ExecError::failed(format!("Edges has no {name}"))),
        };
        let (low, high) = (threshold(LOW)?, threshold(HIGH)?);
        let rgb = FrameRequest::new(PixelFormat::Rgb8);
        let edges = ctx.map_frames(input, rgb, |frame| {
            let picture = Picture {
                width: frame.width as usize,
                height: frame.height as usize,
                rgb: &frame.data,
            };
            let data = outlines(&picture, low, high);
            Ok(Frame { data, ..frame })
        })?;
        Ok(Values::from([("edges".to_owned(), Value::Media(edges))]))
    }
}
