//! Takes: the results a Shot's Runs yielded, of which one is selected.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::AssetId;
use crate::compile::CacheKey;
use crate::graph::NodeId;
use crate::model::Revision;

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

/// One generated result of a Shot: the Assets one Run produced, and how.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Take {
    pub id: TakeId,
    /// The project revision whose Node Graph the Run compiled.
    pub compiled_at: Revision,
    /// The media of each Output Node, in the Execution DAG's order.
    pub outputs: Vec<TakeOutput>,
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
}
