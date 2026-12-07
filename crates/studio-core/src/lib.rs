//! Kernel: ids, rational time, project model, Node Graph, Execution DAG, Command/Event API and the core traits. Depends on no workspace crate (ADR-0001).

pub mod api;
mod bundle;
mod engine;
mod error;
mod events;
mod model;
mod services;
mod writer;

pub use engine::Engine;
pub use error::Error;
pub use model::{EditRate, Format, Project, ProjectId, Revision};
pub use services::Services;
