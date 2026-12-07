//! Kernel: ids, rational time, project model, Node Graph, Execution DAG, Command/Event API and the core traits. Depends on no workspace crate (ADR-0001).

pub mod api;
mod asset;
mod blobs;
mod bundle;
mod compile;
mod edit;
mod engine;
mod error;
mod events;
mod graph;
mod jobs;
mod media;
mod model;
mod node_types;
mod providers;
mod routing;
mod services;
mod storyboard;
mod time;
mod writer;

pub use asset::{Asset, AssetId};
pub use blobs::BlobHash;
pub use compile::{
    CompileError, DagInput, DagNode, EDIT_RATE_PARAM, ExecutionDag, FRAME_SIZE_PARAM, compile,
};
pub use engine::Engine;
pub use error::Error;
pub use graph::{Connection, Node, NodeGraph, NodeId, ParamKind, ParamValue, PortRef};
pub use jobs::{JobId, JobRequest, JobStatus, JobWorkspace};
pub use media::{
    ColorMeta, ColorRange, Frame, FrameRequest, FrameStream, ImageSpec, MediaError, MediaKind,
    MediaReader, MediaSink, MediaSpec, MediaWriter, PixelFormat, VideoCodec, VideoEncoding,
    VideoSpec, YuvMatrix,
};
pub use model::{EditRate, Format, Project, ProjectId, Revision};
pub use node_types::{
    CostClass, NodeRegistry, NodeTypeDescriptor, NodeTypeId, NodeVersion, PortDecl, PortType,
};
pub use providers::{
    Capability, EndpointDescriptor, EndpointId, ModelId, Provider, ProviderError, ProviderFuture,
    ProviderId, ProviderRegistry,
};
pub use routing::{RoutingError, RoutingPolicy, route};
pub use services::Services;
pub use storyboard::{Scene, SceneId, Shot, ShotId, Storyboard};
pub use time::Rational;
