//! The Node Graph: the editable graph of Nodes, owned by one Shot or Cue,
//! that describes how its media is produced.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A Shot's or Cue's Node Graph. It is stored as one JSON document per owner,
/// in exactly this serde form (ADR-0007). Nodes and their connections join
/// it with Node Graph authoring; until then every graph is empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NodeGraph {}
