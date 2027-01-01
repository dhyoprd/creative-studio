//! Takes: the results the Runs of a Shot or a Cue yielded, of which one is selected.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::AssetId;
use crate::character_lock::TakeCharacter;
use crate::compile::CacheKey;
use crate::fallback::TakeFallback;
use crate::graph::NodeId;
use crate::model::Revision;
use crate::words::WordTimings;

/// A Take's id within its project. Like Asset ids, never reused.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct TakeId(pub u64);

impl fmt::Display for TakeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// One generated result of a Shot or a Cue: the Assets one Run produced, and how.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Take {
    pub id: TakeId,
    /// The project revision whose Node Graph the Run compiled.
    pub compiled_at: Revision,
    /// The media of each Output Node, in the Execution DAG's order.
    pub outputs: Vec<TakeOutput>,
    /// The Nodes behind its media whose Jobs ran on another Endpoint than the
    /// one compiled, not only the Output Nodes, in the Execution DAG's order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallbacks: Vec<TakeFallback>,
    /// The Characters its media was made with, over every Node behind it, in
    /// the Execution DAG's order. A Take from before Characters has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub characters: Vec<TakeCharacter>,
}

/// One Output Node's media in a Take.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TakeOutput {
    /// The Output Node that produced it.
    pub node: NodeId,
    /// The Node's cache key in that Run, which says how it was produced.
    pub key: CacheKey,
    /// The Asset holding the media.
    pub asset: AssetId,
    /// When each word is said in it, if the Node put that out beside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<WordTimings>,
}
