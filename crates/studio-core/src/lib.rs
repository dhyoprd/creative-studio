//! Kernel: ids, rational time, project model, Node Graph, Execution DAG, Command/Event API and the core traits. Depends on no workspace crate (ADR-0001).

pub mod api;
mod asset;
mod blobs;
mod bundle;
mod edit;
mod engine;
mod error;
mod events;
mod graph;
mod media;
mod model;
mod services;
mod storyboard;
mod time;
mod writer;

pub use asset::{Asset, AssetId};
pub use blobs::BlobHash;
pub use engine::Engine;
pub use error::Error;
pub use graph::NodeGraph;
pub use media::{
    ColorMeta, ColorRange, Frame, FrameRequest, FrameStream, ImageSpec, MediaError, MediaKind,
    MediaReader, MediaSpec, PixelFormat, VideoSpec, YuvMatrix,
};
pub use model::{EditRate, Format, Project, ProjectId, Revision};
pub use services::Services;
pub use storyboard::{Scene, SceneId, Shot, ShotId, Storyboard};
pub use time::Rational;
