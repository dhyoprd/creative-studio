//! Feature: Sets, 3D Assets, and the Nodes that film Sets and make 3D media.

mod depth_to_mesh;
mod image_to_3d;
mod reader;
mod render_set;
mod shapes;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use studio_core::{
    CostClass, ExecCtx, ExecError, Executor, NodeTypeDescriptor, NodeTypeId, NodeVersion, PortDecl,
    PortType, Value, Values,
};

pub use depth_to_mesh::DEPTH_TO_MESH;
pub use image_to_3d::IMAGE_TO_3D;
pub use reader::Reader;
pub use render_set::{RENDER_SET, RENDER_SET_STILL};
pub use shapes::simple_shape;

/// A source Node: the Set of the Shot whose Node Graph it is in, whole on its
/// `set` output, and only its virtual camera on its `camera` output.
pub const SET_SOURCE: &str = "set_source";

/// This crate's Node types, for `studio-app` to register.
pub fn node_types() -> Vec<(NodeTypeDescriptor, Arc<dyn Executor>)> {
    vec![
        (set_source(), Arc::new(SetSource)),
        render_set::node_type(),
        render_set::still_node_type(),
        depth_to_mesh::node_type(),
        image_to_3d::node_type(),
    ]
}

/// What a `node` without something that it needs says.
fn missing(node: &str, what: &str) -> ExecError {
    ExecError::failed(format!("the {node} Node has no {what}"))
}

fn set_source() -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(SET_SOURCE),
        version: NodeVersion::Native(1),
        inputs: Vec::new(),
        outputs: vec![
            PortDecl::new("camera", PortType::Camera),
            PortDecl::new("set", PortType::Set),
        ],
        params: BTreeMap::new(),
        added_params: BTreeSet::new(),
        reads_set: true,
        cost: CostClass::Cheap,
        capability: None,
    }
}

/// Puts out its Shot's Set, and its virtual camera by itself.
struct SetSource;

impl Executor for SetSource {
    fn execute(&self, ctx: &ExecCtx<'_>, _: &Values) -> Result<Values, ExecError> {
        let set = ctx.set();
        let set = set.ok_or_else(|| ExecError::failed(format!("the {SET_SOURCE} has no Set")))?;
        let outputs = [
            ("camera", Value::Camera(set.camera.clone())),
            ("set", Value::Set(set.clone())),
        ];
        Ok(outputs.map(|(port, value)| (port.to_owned(), value)).into())
    }
}
