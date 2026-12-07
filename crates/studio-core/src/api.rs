//! The Command/Event API (ADR-0002, ADR-0008). These serde types are its only
//! schema: they travel unserialized over channels in process and as JSON-RPC
//! 2.0 over WebSocket, and [`json_schema`] generates the checked-in wire schema.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::model::{EditRate, Format, Project, ProjectId, Revision};

/// One request: a command plus, optionally, the revision its client expects
/// the target project to be at. A mismatch is refused with
/// [`Error::StaleRevision`] and changes nothing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Request {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_revision: Option<Revision>,
    #[serde(flatten)]
    pub command: Command,
}

impl Request {
    pub fn new(command: Command) -> Self {
        Self {
            expect_revision: None,
            command,
        }
    }

    /// The same request, refused unless the project is at `revision`.
    pub fn expecting(mut self, revision: Revision) -> Self {
        self.expect_revision = Some(revision);
        self
    }
}

/// Every command, query and session command. The variant name is the
/// JSON-RPC method.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Command {
    // Session commands: they target no single project and bump no revision.
    /// Creates `<path>/<name>.studio/` and opens it.
    CreateProject {
        path: PathBuf,
        name: String,
        script: String,
        edit_rate: EditRate,
        primary_format: Format,
    },
    /// Opens a `.studio` bundle, running its migrations forward if needed.
    OpenProject {
        path: PathBuf,
    },
    /// Stops the project's writer once every earlier request is applied.
    CloseProject {
        project: ProjectId,
    },
    ListOpenProjects,

    // Project mutations: each goes through the project's single writer,
    // bumps its revision, emits `changed`, and is undoable.
    /// Sets or replaces the project's Script.
    SetScript {
        project: ProjectId,
        script: String,
    },
    /// Reverts the session's latest mutation that is not already undone.
    Undo {
        project: ProjectId,
    },
    /// Reapplies the latest undone mutation.
    Redo {
        project: ProjectId,
    },

    // Queries: they change nothing.
    /// The project at its current revision.
    Snapshot {
        project: ProjectId,
    },
}

impl Command {
    /// The project this command targets, if any.
    pub fn project(&self) -> Option<ProjectId> {
        match self {
            Command::CreateProject { .. }
            | Command::OpenProject { .. }
            | Command::ListOpenProjects => None,
            Command::CloseProject { project }
            | Command::SetScript { project, .. }
            | Command::Undo { project }
            | Command::Redo { project }
            | Command::Snapshot { project } => Some(*project),
        }
    }
}

/// A successful request's result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum Reply {
    /// The project was created or opened.
    Opened {
        project: ProjectId,
        bundle: PathBuf,
        revision: Revision,
    },
    Closed {
        project: ProjectId,
    },
    OpenProjects {
        projects: Vec<OpenProject>,
    },
    /// A mutation was applied; the project is now at `revision`.
    Applied {
        revision: Revision,
    },
    Snapshot {
        snapshot: Snapshot,
    },
}

/// One entry of `list_open_projects`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OpenProject {
    pub project: ProjectId,
    pub name: String,
    pub bundle: PathBuf,
}

/// A project at one revision. Clients fetch it, then apply `changed` events,
/// and fetch it again if they see a gap in revisions (ADR-0008).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Snapshot {
    pub revision: Revision,
    pub project: Project,
}

/// A notification to subscribers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// A mutation was applied and the project is now at `revision`. `what`
    /// is the method that caused it, such as `set_script` or `undo`.
    Changed {
        project: ProjectId,
        revision: Revision,
        what: String,
    },
}

/// The JSON Schema of the whole API: every request, reply, event and error
/// under `$defs`.
pub fn json_schema() -> serde_json::Value {
    let mut generator = schemars::generate::SchemaSettings::draft2020_12().into_generator();
    generator.subschema_for::<Request>();
    generator.subschema_for::<Reply>();
    generator.subschema_for::<Event>();
    generator.subschema_for::<Error>();
    serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "studio Command/Event API",
        "description": "Generated from studio-core's serde types (ADR-0008). Do not edit by hand.",
        "$defs": generator.take_definitions(true),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_a_json_rpc_method_and_params() {
        let request = Request::new(Command::SetScript {
            project: ProjectId(3),
            script: "Open on a lighthouse.".into(),
        })
        .expecting(Revision(7));

        let json = serde_json::to_value(&request).unwrap();

        assert_eq!(
            json,
            serde_json::json!({
                "expect_revision": 7,
                "method": "set_script",
                "params": { "project": 3, "script": "Open on a lighthouse." }
            })
        );
        assert_eq!(serde_json::from_value::<Request>(json).unwrap(), request);
    }

    #[test]
    fn a_command_without_params_needs_none() {
        let request: Request =
            serde_json::from_value(serde_json::json!({ "method": "list_open_projects" })).unwrap();

        assert_eq!(request, Request::new(Command::ListOpenProjects));
    }
}
