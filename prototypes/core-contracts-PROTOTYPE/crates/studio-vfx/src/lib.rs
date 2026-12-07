//! PROTOTYPE studio-vfx (feature tier). Exposes node types; studio-app registers them.
use std::sync::Arc;
use studio_core::graph::ParamValue;
use studio_core::provider::{Capability, JobRequest};
use studio_core::registry::*;
use studio_core::time::Rational;
use studio_core::{err, Result};

pub fn node_types() -> Vec<(NodeTypeDescriptor, Arc<dyn Executor>)> {
    let build = |ctx: &ExecCtx<'_>, _: &Values| -> Result<JobRequest> {
        let ParamValue::Text(prompt) = ctx.param("prompt")? else { return err("prompt") };
        let camera = match ctx.params.get("camera") { Some(ParamValue::Camera(c)) => Some(c.clone()), _ => None };
        Ok(JobRequest::TextToVideo { prompt: prompt.clone(), duration: Rational::secs(4), camera, seed: ctx.seed })
    };
    vec![(
        NodeTypeDescriptor {
            id: "vfx.generate_shot".into(),
            version: NodeVersion::Native(1),
            inputs: vec![],
            outputs: vec![port("video", PortType::Video)],
            params: vec![("prompt".into(), ParamValue::Text(String::new()))],
            cost: CostClass::Expensive,
            capability: Some(Capability::TextToVideo),
        },
        Arc::new(JobNode(build, vec!["video".into()])),
    )]
}
