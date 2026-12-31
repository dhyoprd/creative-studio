//! Feature: Edges, Grade and Trace Nodes, and the upscale and interpolation Capability requests (ADR-0030).

use std::sync::Arc;

use studio_core::{Executor, NodeTypeDescriptor};

mod canny;
mod edges;

pub use edges::EDGES;

/// This crate's Node types, for `studio-app` to register.
pub fn node_types() -> Vec<(NodeTypeDescriptor, Arc<dyn Executor>)> {
    vec![edges::node_type()]
}
