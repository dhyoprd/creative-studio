//! PROTOTYPE stub (feature tier): no node types in this spike.
use std::sync::Arc;
use studio_core::registry::{Executor, NodeTypeDescriptor};

pub fn node_types() -> Vec<(NodeTypeDescriptor, Arc<dyn Executor>)> {
    vec![]
}
