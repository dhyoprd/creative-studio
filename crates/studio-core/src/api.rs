//! The Command/Event API (ADR-0002, ADR-0008). These serde types are its only
//! schema: they travel unserialized over channels in process and as JSON-RPC
//! 2.0 over WebSocket, and [`json_schema`] generates the checked-in wire schema.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::AssetId;
use crate::compile::ExecutionDag;
use crate::error::Error;
use crate::graph::{NodeId, ParamValue, PortRef};
use crate::model::{EditRate, Format, Project, ProjectId, Revision};
use crate::node_types::NodeTypeId;
use crate::providers::EndpointId;
use crate::storyboard::{SceneId, ShotId};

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
    /// Creates an empty Scene at `index` among the Scenes, or after the last.
    CreateScene {
        project: ProjectId,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Renames a Scene; a name must not be blank.
    RenameScene {
        project: ProjectId,
        scene: SceneId,
        name: String,
    },
    /// Moves a Scene to `index` among the Scenes, its Shots with it.
    ReorderScene {
        project: ProjectId,
        scene: SceneId,
        index: u32,
    },
    /// Deletes a Scene together with its Shots.
    DeleteScene {
        project: ProjectId,
        scene: SceneId,
    },
    /// Creates a Shot owning one empty Node Graph, in `scene` or, without
    /// one, as an unplaced Shot; at `index` there, or after the last Shot.
    CreateShot {
        project: ProjectId,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scene: Option<SceneId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Renames a Shot; a name must not be blank.
    RenameShot {
        project: ProjectId,
        shot: ShotId,
        name: String,
    },
    /// Reorders a Shot within its Scene, or moves it to another Scene or, without `scene`,
    /// to the unplaced Shots. `index` is its position once moved; without
    /// one it goes after the last Shot there.
    MoveShot {
        project: ProjectId,
        shot: ShotId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scene: Option<SceneId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Deletes a Shot together with its Node Graph.
    DeleteShot {
        project: ProjectId,
        shot: ShotId,
    },
    /// Adds a Node of `node_type` to a Shot's Node Graph, with `params` set.
    /// Whether the type exists, and the params fit it, is for `compile` to say.
    AddNode {
        project: ProjectId,
        shot: ShotId,
        node_type: NodeTypeId,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        params: BTreeMap<String, ParamValue>,
    },
    /// Removes a Node together with its connections.
    RemoveNode {
        project: ProjectId,
        shot: ShotId,
        node: NodeId,
    },
    /// Feeds the input `to` from the output `from`. An input takes one
    /// connection; whether the ports exist and fit is for `compile` to say.
    Connect {
        project: ProjectId,
        shot: ShotId,
        from: PortRef,
        to: PortRef,
    },
    /// Removes the connection from `from` to `to`.
    Disconnect {
        project: ProjectId,
        shot: ShotId,
        from: PortRef,
        to: PortRef,
    },
    /// Sets a Node's param or, without a `value`, returns it to its default.
    SetParam {
        project: ProjectId,
        shot: ShotId,
        node: NodeId,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<ParamValue>,
    },
    /// Marks a Node as an Output Node, or with `output: false` unmarks it.
    SetOutputNode {
        project: ProjectId,
        shot: ShotId,
        node: NodeId,
        output: bool,
    },
    /// Pins a Node to an Endpoint, which Routing then always chooses, or
    /// without an `endpoint` unpins it.
    PinEndpoint {
        project: ProjectId,
        shot: ShotId,
        node: NodeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        endpoint: Option<EndpointId>,
    },
    /// Imports the image or video file at `path`, a path on the engine's
    /// machine, as an Asset. Its bytes are copied byte-exact into the
    /// bundle, and an Asset holding the same bytes as another shares its
    /// blob (ADR-0007, ADR-0015).
    ImportMedia {
        project: ProjectId,
        path: PathBuf,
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
    /// Compiles a Shot's Node Graph into the Execution DAG a Run would
    /// execute: each Node's routed Endpoint and the Run's estimated cost.
    /// Runs nothing.
    Compile {
        project: ProjectId,
        shot: ShotId,
    },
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
    /// `create_scene` was applied; the project is now at `revision`.
    SceneCreated {
        revision: Revision,
        scene: SceneId,
    },
    /// `create_shot` was applied; the project is now at `revision`.
    ShotCreated {
        revision: Revision,
        shot: ShotId,
    },
    /// `add_node` was applied; the project is now at `revision`.
    NodeAdded {
        revision: Revision,
        node: NodeId,
    },
    /// `import_media` was applied; the project is now at `revision`.
    AssetImported {
        revision: Revision,
        asset: AssetId,
    },
    Snapshot {
        snapshot: Snapshot,
    },
    /// The Shot's Node Graph compiled.
    Compiled {
        dag: ExecutionDag,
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
    /// A mutation was applied and the project is now at `revision`.
    Changed {
        project: ProjectId,
        revision: Revision,
        what: Mutation,
    },
}

/// The project mutation behind a `changed` event, named as its command's method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mutation {
    SetScript,
    CreateScene,
    RenameScene,
    ReorderScene,
    DeleteScene,
    CreateShot,
    RenameShot,
    MoveShot,
    DeleteShot,
    // Node Graph mutations, each on one Shot's Node Graph.
    AddNode,
    RemoveNode,
    Connect,
    Disconnect,
    SetParam,
    SetOutputNode,
    PinEndpoint,
    ImportMedia,
    Undo,
    Redo,
}

/// The version of the wire protocol. Within a major version every change is
/// additive (ADR-0008), so a client and an engine of the same major version
/// can talk whatever their minor versions are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProtocolVersion {
    pub major: u32,
    pub minor: u32,
}

impl ProtocolVersion {
    /// The protocol this engine speaks.
    pub const CURRENT: ProtocolVersion = ProtocolVersion { major: 1, minor: 0 };

    /// Accepts a client that speaks `client`, or refuses it with
    /// [`Error::IncompatibleProtocol`] if its major version differs.
    pub fn admit(self, client: ProtocolVersion) -> Result<(), Error> {
        if client.major == self.major {
            Ok(())
        } else {
            Err(Error::IncompatibleProtocol {
                client,
                engine: self,
            })
        }
    }
}

impl fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// What a client admitted to an engine may do (ADR-0034). M1 has only the
/// local token, whose Role is `full`; the `worker` Role comes with Pairing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Projects, Jobs and content exchange.
    Full,
}

/// The methods of one connection to a headless engine, as opposed to the
/// engine's own [`Command`]s: they set the connection up and choose which
/// events it is sent. In process there is no handshake, and
/// [`Engine::subscribe`](crate::Engine::subscribe) takes events directly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum ConnectionCommand {
    /// The first request on every connection. Anything else before it is
    /// refused with [`Error::HandshakeRequired`].
    Handshake { protocol: ProtocolVersion },
    /// Sends the project's events after the replied revision to this
    /// connection, as [`EVENT_NOTIFICATION`] notifications.
    Subscribe { project: ProjectId },
    /// Stops sending the project's events to this connection.
    Unsubscribe { project: ProjectId },
}

impl ConnectionCommand {
    /// Every connection method's name. Any other method is a [`Command`].
    pub const METHODS: [&str; 3] = ["handshake", "subscribe", "unsubscribe"];
}

/// A connection method's result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum ConnectionReply {
    /// The handshake succeeded: the engine's protocol and the client's Role.
    Welcome {
        protocol: ProtocolVersion,
        role: Role,
    },
    /// Every event of `project` after `revision` follows as a notification.
    Subscribed {
        project: ProjectId,
        revision: Revision,
    },
    Unsubscribed {
        project: ProjectId,
    },
}

/// The JSON-RPC method of the notifications that carry an [`Event`].
pub const EVENT_NOTIFICATION: &str = "event";

/// The JSON Schema of the whole API: every request, reply, event and error
/// under `$defs`, with the connection methods of the WebSocket transport.
pub fn json_schema() -> serde_json::Value {
    let mut generator = schemars::generate::SchemaSettings::draft2020_12().into_generator();
    generator.subschema_for::<Request>();
    generator.subschema_for::<Reply>();
    generator.subschema_for::<ConnectionCommand>();
    generator.subschema_for::<ConnectionReply>();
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

    #[test]
    fn a_handshake_admits_any_minor_of_the_same_major_and_refuses_another_major() {
        let engine = ProtocolVersion { major: 1, minor: 2 };

        assert_eq!(engine.admit(ProtocolVersion { major: 1, minor: 0 }), Ok(()));
        assert_eq!(engine.admit(ProtocolVersion { major: 1, minor: 9 }), Ok(()));
        let refused = engine.admit(ProtocolVersion { major: 2, minor: 0 });
        assert_eq!(
            refused,
            Err(Error::IncompatibleProtocol {
                client: ProtocolVersion { major: 2, minor: 0 },
                engine,
            })
        );
        assert_eq!(
            refused.unwrap_err().to_string(),
            "incompatible protocol: the client speaks 2.0, this engine speaks 1.2"
        );
    }

    #[test]
    fn connection_methods_are_json_rpc_methods_too() {
        let handshake = ConnectionCommand::Handshake {
            protocol: ProtocolVersion { major: 1, minor: 0 },
        };

        assert_eq!(
            serde_json::to_value(&handshake).unwrap(),
            serde_json::json!({
                "method": "handshake",
                "params": { "protocol": { "major": 1, "minor": 0 } }
            })
        );
        assert_eq!(
            serde_json::to_value(ConnectionReply::Welcome {
                protocol: ProtocolVersion { major: 1, minor: 0 },
                role: Role::Full,
            })
            .unwrap(),
            serde_json::json!({
                "reply": "welcome",
                "protocol": { "major": 1, "minor": 0 },
                "role": "full"
            })
        );
    }

    #[test]
    fn connection_methods_lists_every_connection_method() {
        let project = ProjectId(1);
        let every = [
            ConnectionCommand::Handshake {
                protocol: ProtocolVersion::CURRENT,
            },
            ConnectionCommand::Subscribe { project },
            ConnectionCommand::Unsubscribe { project },
        ];

        let methods: Vec<_> = every
            .iter()
            .map(|command| serde_json::to_value(command).unwrap()["method"].clone())
            .collect();

        assert_eq!(methods, ConnectionCommand::METHODS);
    }
}
