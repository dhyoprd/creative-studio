//! Takes: the results the Runs of a Shot or a Cue yielded, of which one is selected.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::AssetId;
use crate::character_lock::TakeCharacter;
use crate::compile::{CacheKey, ExecutionDag};
use crate::fallback::{Fallbacks, TakeFallback};
use crate::graph::NodeId;
use crate::model::Revision;
use crate::providers::{EndpointDescriptor, EndpointId, OutputRights, UsageTerms};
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
    /// The Endpoints its media was made with, one for each Node behind it that
    /// has a Job, in the Execution DAG's order. A Take from before they were
    /// kept has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<TakeEndpoint>,
}

/// An Endpoint that a Take was made with, and what it allowed of the output
/// when the Take was kept. What it allows later changes nothing here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TakeEndpoint {
    pub node: NodeId,
    /// The one the Node's Job ran on, which after a fallback isn't the one
    /// compiled.
    pub endpoint: EndpointId,
    /// What its Model's licence allowed. `None` if nobody had checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_rights: Option<OutputRights>,
    /// What its Provider's terms allowed. `None` if nobody had checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_terms: Option<UsageTerms>,
}

/// The Endpoints behind the media of the Output Nodes of `dag`, in its order.
/// One that is only in `fallbacks` is looked up in the `catalogue`.
pub(crate) fn endpoints_behind(
    dag: &ExecutionDag,
    fallbacks: &Fallbacks,
    catalogue: &[EndpointDescriptor],
) -> Vec<TakeEndpoint> {
    let made_with = dag.behind_outputs().filter_map(|node| {
        let compiled = node.endpoint.as_ref()?;
        let ran_on = match fallbacks.get(&node.key) {
            Some(fallback) => &fallback.ran_on,
            None => &compiled.id,
        };
        let known = [compiled].into_iter().chain(catalogue);
        let known = known.into_iter().find(|known| known.id == *ran_on);
        Some(TakeEndpoint {
            node: node.id,
            endpoint: ran_on.clone(),
            output_rights: known.and_then(|known| known.output_rights),
            usage_terms: known.and_then(|known| known.usage_terms.clone()),
        })
    });
    made_with.collect()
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
