//! PROTOTYPE studio-editing (feature tier).
use std::sync::Arc;
use studio_core::provider::{Capability, JobRequest};
use studio_core::registry::*;
use studio_core::Result;

pub fn node_types() -> Vec<(NodeTypeDescriptor, Arc<dyn Executor>)> {
    let build = |_: &ExecCtx<'_>, inputs: &Values| -> Result<JobRequest> {
        Ok(JobRequest::DepthEstimation { input: inputs[&"in".into()].media()?.clone() })
    };
    vec![(
        NodeTypeDescriptor {
            id: "editing.depth_pass".into(),
            version: NodeVersion::Native(1),
            inputs: vec![port("in", PortType::Video)],
            outputs: vec![port("depth", PortType::Video)],
            params: vec![],
            cost: CostClass::Expensive,
            capability: Some(Capability::DepthEstimation),
        },
        Arc::new(JobNode(build, vec!["depth".into()])),
    )]
}
