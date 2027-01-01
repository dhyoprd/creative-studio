//! Feature: Sets, 3D Assets and the Render Set Node.

mod reader;
mod shapes;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use studio_core::{
    CostClass, ExecCtx, ExecError, Executor, NodeTypeDescriptor, NodeTypeId, NodeVersion, PortDecl,
    PortType, Value, Values,
};

pub use reader::Reader;
pub use shapes::simple_shape;

/// A source Node: the Set of the Shot whose Node Graph it is in, as its
/// virtual camera on its `camera` output.
pub const SET_SOURCE: &str = "set_source";

/// This crate's Node types, for `studio-app` to register.
pub fn node_types() -> Vec<(NodeTypeDescriptor, Arc<dyn Executor>)> {
    vec![(set_source(), Arc::new(SetSource))]
}

fn set_source() -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(SET_SOURCE),
        version: NodeVersion::Native(1),
        inputs: Vec::new(),
        outputs: vec![PortDecl::new("camera", PortType::Camera)],
        params: BTreeMap::new(),
        added_params: BTreeSet::new(),
        reads_set: true,
        cost: CostClass::Cheap,
        capability: None,
    }
}

/// Puts the virtual camera of its Shot's Set on its `camera` output.
struct SetSource;

impl Executor for SetSource {
    fn execute(&self, ctx: &ExecCtx<'_>, _: &Values) -> Result<Values, ExecError> {
        let set = ctx.set();
        let set = set.ok_or_else(|| ExecError::failed(format!("the {SET_SOURCE} has no Set")))?;
        let camera = Value::Camera(set.camera.clone());
        Ok(Values::from([("camera".to_owned(), camera)]))
    }
}
