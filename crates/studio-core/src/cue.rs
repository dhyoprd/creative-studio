//! Cues: units of audio-only generation placed on the Timeline (ADR-0026).

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A Cue's id within its project. Like Shot ids, never reused.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct CueId(pub u64);

impl fmt::Display for CueId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
