//! Where one of several sounds is placed in time.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::time::Rational;

/// When a sound that a Node lays out with others starts. Speech has no known
/// length before it is made, so one can follow another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// This many seconds from the start.
    At(Rational),
    /// This many seconds after the end of the one before it, or from the start
    /// if there is none before it. With less than 0 they overlap.
    After(Rational),
}

impl Place {
    /// From the start.
    pub const START: Place = Place::At(Rational::ZERO);

    /// How many seconds it is from what it counts from.
    pub fn seconds(self) -> Rational {
        match self {
            Place::At(seconds) | Place::After(seconds) => seconds,
        }
    }

    /// Whether it is before the start whatever comes before it.
    pub fn is_before_the_start(self) -> bool {
        matches!(self, Place::At(seconds) if seconds < Rational::ZERO)
    }
}
