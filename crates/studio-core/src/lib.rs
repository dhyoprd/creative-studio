//! Kernel: ids, rational time, project model, Node Graph, Execution DAG, Command/Event API and the core traits. Depends on no workspace crate (ADR-0001).

pub mod api;
mod bundle;
mod edit;
mod engine;
mod error;
mod events;
mod graph;
mod model;
mod services;
mod storyboard;
mod writer;

pub use engine::Engine;
pub use error::Error;
pub use graph::NodeGraph;
pub use model::{EditRate, Format, Project, ProjectId, Revision};
pub use services::Services;
pub use storyboard::{Scene, SceneId, Shot, ShotId, Storyboard};
