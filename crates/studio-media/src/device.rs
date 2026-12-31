//! The sound device behind a trait, so that tests hear what is played without
//! one: what the system plays on, and a stand-in that a test moves by hand.

mod manual;
mod system;

use std::sync::Arc;
use std::time::Instant;

pub use manual::ManualDevice;
pub use system::SystemDevice;

/// Where playback is heard. Each open output plays one playback.
pub trait SoundDevice: Send + Sync {
    /// Opens the system's default output, which plays what `feed` gives it
    /// until it is dropped.
    fn open(&self, feed: Arc<dyn SoundFeed>) -> Result<Box<dyn SoundOutput>, DeviceError>;
}

/// Why nothing plays on a [`SoundDevice`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DeviceError {
    #[error("there is no sound output")]
    Missing,
    #[error("the sound output can't be opened: {reason}")]
    Refused { reason: String },
    /// It played, and it can be tried again.
    #[error("the sound output failed: {reason}")]
    Failed { reason: String },
    /// It played, and asks for nothing any more.
    #[error("the sound output has stopped")]
    Stopped,
}

/// An open output. When the system's default output changes, it moves there,
/// or else it fails and can be opened again.
pub trait SoundOutput: Send {
    /// How many samples a second it plays in each channel.
    fn sample_rate(&self) -> u32;

    /// Why it plays no longer, once it doesn't.
    fn failure(&self) -> Option<DeviceError>;
}

/// What an output plays. The output's own thread asks it for more, so it never
/// waits for anything slow.
pub trait SoundFeed: Send + Sync {
    /// Puts the next samples into `samples`, left and right in turn, and
    /// returns how many each channel got. The rest is left as it is, silent.
    /// The first of them is heard at `heard_at`, if the output knows when.
    fn fill(&self, samples: &mut [f32], heard_at: Option<Instant>) -> usize;

    /// How many samples of each channel it has at hand.
    fn at_hand(&self) -> usize;
}
