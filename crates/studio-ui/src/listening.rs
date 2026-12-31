//! How loud the user listens. It is theirs and kept with the layout, never in
//! a project, and the engine is told of it at launch.

use serde::{Deserialize, Serialize};
use studio_core::ListeningVolume;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Listening {
    /// How loud it is unless it is muted.
    pub(crate) volume: ListeningVolume,
    pub(crate) is_muted: bool,
}

impl Default for Listening {
    fn default() -> Listening {
        Listening {
            volume: ListeningVolume::FULL,
            is_muted: false,
        }
    }
}

impl Listening {
    /// What the engine is to play at.
    pub(crate) fn heard_at(self) -> ListeningVolume {
        match self.is_muted {
            true => ListeningVolume::SILENT,
            false => self.volume,
        }
    }
}
