//! Node types and executors. Crates expose them; studio-app registers them (ADR-0003).
use crate::api::{Event, EventSink};
use crate::camera::CameraPath;
use crate::graph::ParamValue;
use crate::ids::*;
use crate::media::*;
use crate::provider::{Capability, EndpointDescriptor, JobRequest, JobStatus, ProviderRegistry};
use crate::tensor::{Frame, HostStager, TensorHandle};
use crate::{err, Error, Result};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum NodeVersion {
    /// Bumped by the owning crate whenever outputs for the same inputs change.
    Native(u32),
    /// BLAKE3 of the whole Plugin package (ADR-0016).
    Plugin { plugin: PluginId, package: BlobHash },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortType {
    Video,
    Audio,
    Image,
    /// A per-frame port: accepts Video or Image refs; the executor is lifted
    /// over every Frame by `map_frames`.
    Frames,
    Text,
    Camera,
    Tensor,
    Latent { family: String },
}

impl PortType {
    pub fn accepts(&self, produced: &PortType) -> bool {
        self == produced
            || (*self == PortType::Frames
                && matches!(produced, PortType::Video | PortType::Image | PortType::Frames))
    }
    pub fn persistable(&self) -> bool {
        matches!(self, PortType::Video | PortType::Audio | PortType::Image | PortType::Frames)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CostClass {
    /// Recomputed, never persisted to the disk cache.
    Cheap,
    /// Provider Jobs and ML inference; persisted to the per-user cache.
    Expensive,
}

#[derive(Clone, Debug)]
pub struct PortDecl {
    pub name: PortName,
    pub ty: PortType,
}

pub fn port(name: &str, ty: PortType) -> PortDecl {
    PortDecl { name: name.into(), ty }
}

#[derive(Clone, Debug)]
pub struct NodeTypeDescriptor {
    pub id: NodeTypeId,
    pub version: NodeVersion,
    pub inputs: Vec<PortDecl>,
    pub outputs: Vec<PortDecl>,
    pub params: Vec<(String, ParamValue)>, // name + default
    pub cost: CostClass,
    /// Set when the Node submits Jobs; Routing pins an Endpoint at compile.
    pub capability: Option<Capability>,
}

/// A whole value on an Execution DAG edge (ADR-0006). Media by reference (ADR-0015).
#[derive(Clone, Debug)]
pub enum Value {
    Media(MediaRef),
    Text(String),
    Camera(CameraPath),
    Tensor(TensorHandle),
    Latent { family: String, tensor: TensorHandle },
}

impl Value {
    pub fn media(&self) -> Result<&MediaRef> {
        match self {
            Value::Media(m) => Ok(m),
            v => err(format!("expected media, got {v:?}")),
        }
    }
}

pub type Values = BTreeMap<PortName, Value>;

pub trait Executor: Send + Sync {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values>;
}

/// Everything an executor may reach. Built by studio-app from engine impls of
/// core traits, so no executor needs an engine->engine dependency.
pub struct Services {
    pub blobs: Arc<dyn BlobStore>,
    pub media_reader: Arc<dyn MediaReader>,
    pub media_writer: Arc<dyn MediaWriter>,
    pub stagers: Vec<Arc<dyn HostStager>>,
    pub providers: Arc<ProviderRegistry>,
    pub previews: Arc<dyn PreviewSink>,
}

/// studio-render implements this; events carry only the stream handle (ADR-0011).
pub trait PreviewSink: Send + Sync {
    fn stream_for(&self, node: &NodeId) -> FrameStreamId;
    fn push(&self, stream: FrameStreamId, frame: &Frame);
}

pub struct ExecCtx<'a> {
    pub run: RunId,
    pub node: &'a NodeId,
    pub params: &'a BTreeMap<String, ParamValue>,
    pub seed: u64,
    pub endpoint: Option<&'a EndpointDescriptor>,
    pub assets: &'a BTreeMap<AssetId, MediaRef>,
    pub services: &'a Services,
    pub events: &'a dyn EventSink,
    pub cancel: &'a AtomicBool,
}

impl ExecCtx<'_> {
    pub fn param(&self, name: &str) -> Result<&ParamValue> {
        self.params.get(name).ok_or_else(|| Error(format!("missing param {name}")))
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Submit a Job to the Endpoint pinned at compile and poll it to completion
    /// (ADR-0004/0005). Outputs are already ingested into the blob store.
    pub fn submit_job(&self, req: JobRequest) -> Result<Vec<MediaRef>> {
        let ep = self.endpoint.ok_or_else(|| Error("node has no routed Endpoint".into()))?;
        let provider = self.services.providers.get(&ep.provider)?;
        let ticket = provider.submit(ep, &req, self.services)?;
        self.events.emit(Event::JobSubmitted { node: self.node.clone(), endpoint: ep.id.clone(), job: ticket });
        loop {
            match provider.poll(ticket, self.services)? {
                JobStatus::Running { progress } => self.events.emit(Event::NodeProgress {
                    run: self.run,
                    node: self.node.clone(),
                    progress,
                }),
                JobStatus::Succeeded(outs) => return Ok(outs),
                JobStatus::Failed(e) => return err(e),
            }
            // A paid result that arrives after cancel is still cached (ADR-0006):
            // the scheduler decides, not this loop.
        }
    }

    pub fn preview(&self, frame: &Frame) {
        let stream = self.services.previews.stream_for(self.node);
        self.services.previews.push(stream, frame);
        self.events.emit(Event::Preview { node: self.node.clone(), stream, pts: frame.pts });
    }

    /// Bring a Frame to host memory via whichever engine owns its device.
    pub fn to_host(&self, f: &Frame) -> Result<Frame> {
        if f.data.host_bytes().is_some() {
            return Ok(f.clone());
        }
        let stager = self.services.stagers.iter().find(|s| s.stages(&f.data.device));
        let stager = stager.ok_or_else(|| Error(format!("no stager for {:?}", f.data.device)))?;
        Ok(Frame { data: stager.to_host(&f.data)?, ..f.clone() })
    }

    /// Lift a per-frame operation over a Video/Image ref: read, map, write.
    pub fn map_frames(
        &self,
        input: &MediaRef,
        req: FrameRequest,
        mut f: impl FnMut(&Frame) -> Result<Frame>,
    ) -> Result<MediaRef> {
        let spec = self.services.media_reader.probe(input)?;
        let mut reader = self.services.media_reader.open(input, req)?;
        let mut sink = self.services.media_writer.create(spec)?;
        let mut i = 0;
        while let Some(frame) = reader.next_frame()? {
            if self.cancelled() {
                return err("cancelled");
            }
            let out = f(&frame)?;
            if i == 0 {
                self.preview(&out); // may stay on the GPU: render owns the preview ring
            }
            // studio-media only reads host memory, so stage via the owning engine.
            sink.write_frame(&self.to_host(&out)?)?;
            i += 1;
        }
        sink.finish()
    }
}

/// Generic executor for Capability Nodes: build a Provider-neutral request, submit
/// it as a Job, expose the ingested outputs on the named ports.
pub struct JobNode<F>(pub F, pub Vec<PortName>);

impl<F> Executor for JobNode<F>
where
    F: Fn(&ExecCtx<'_>, &Values) -> Result<JobRequest> + Send + Sync,
{
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values> {
        let req = (self.0)(ctx, inputs)?;
        let outs = ctx.submit_job(req)?;
        Ok(self.1.iter().cloned().zip(outs.into_iter().map(Value::Media)).collect())
    }
}

/// core.asset_source: puts an imported Asset onto the graph by reference.
pub struct AssetSource;

impl Executor for AssetSource {
    fn execute(&self, ctx: &ExecCtx<'_>, _: &Values) -> Result<Values> {
        let ParamValue::Asset(a) = ctx.param("asset")? else { return err("asset param") };
        Ok([("out".into(), Value::Media(ctx.assets[a].clone()))].into())
    }
}

pub fn core_node_types() -> Vec<(NodeTypeDescriptor, Arc<dyn Executor>)> {
    vec![(
        NodeTypeDescriptor {
            id: "core.asset_source".into(),
            version: NodeVersion::Native(1),
            inputs: vec![],
            outputs: vec![port("out", PortType::Video)],
            params: vec![("asset".into(), ParamValue::Asset(AssetId(0)))],
            cost: CostClass::Cheap,
            capability: None,
        },
        Arc::new(AssetSource),
    )]
}

#[derive(Default)]
pub struct NodeRegistry {
    types: BTreeMap<NodeTypeId, (NodeTypeDescriptor, Arc<dyn Executor>)>,
}

impl NodeRegistry {
    pub fn register(&mut self, d: NodeTypeDescriptor, e: Arc<dyn Executor>) {
        self.types.insert(d.id.clone(), (d, e));
    }
    pub fn get(&self, id: &NodeTypeId) -> Option<&(NodeTypeDescriptor, Arc<dyn Executor>)> {
        self.types.get(id)
    }
    pub fn ids(&self) -> impl Iterator<Item = &NodeTypeId> {
        self.types.keys()
    }
}
