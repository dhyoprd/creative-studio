//! Feature: Masks, masked edits and Motion Transfer.

use std::sync::Arc;

use studio_core::{Executor, NodeTypeDescriptor};

mod draw_skeleton;
mod skeleton;

pub use draw_skeleton::DRAW_SKELETON;

/// This crate's Node types, for `studio-app` to register.
pub fn node_types() -> Vec<(NodeTypeDescriptor, Arc<dyn Executor>)> {
    vec![draw_skeleton::node_type()]
}
