//! Takes: the results a Shot's Runs yielded, of which one is selected.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::{Asset, AssetId};
use crate::character_lock::TakeCharacter;
use crate::compile::CacheKey;
use crate::fallback::TakeFallback;
use crate::graph::NodeId;
use crate::model::Revision;
use crate::run::NewTake;
use crate::storyboard::Shot;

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
}

impl Shot {
    /// The Shot's Take with id `take`.
    pub(crate) fn take(&self, take: TakeId) -> Option<&Take> {
        self.takes.iter().find(|t| t.id == take)
    }

    /// The Take that already holds exactly the media `made`, under the same
    /// keys and of the same Characters: the selected Take if it does, else
    /// the newest that does. `assets` are the project's, in id order.
    pub(crate) fn take_holding(&self, made: &NewTake, assets: &[Asset]) -> Option<TakeId> {
        let mut wanted: Vec<_> = made.media.iter().map(|m| (m.key, m.media.blob)).collect();
        wanted.sort_unstable();
        let holds = |take: &&Take| {
            let mut held: Vec<_> = take
                .outputs
                .iter()
                .filter_map(|output| {
                    let at = assets.binary_search_by_key(&output.asset, |a| a.id).ok()?;
                    Some((output.key, assets[at].blob))
                })
                .collect();
            held.sort_unstable();
            held == wanted && take.characters == made.characters
        };
        let selected = self
            .takes
            .iter()
            .filter(|take| Some(take.id) == self.selected_take);
        selected
            .chain(self.takes.iter().rev())
            .find(holds)
            .map(|take| take.id)
    }
}
