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
    /// until it is dropped. An error says why there is none.
    fn open(&self, feed: Arc<dyn SoundFeed>) -> Result<Box<dyn SoundOutput>, String>;
}

/// An open output. It follows the system's default output when that changes,
/// or else fails, and can be opened again.
pub trait SoundOutput: Send {
    /// How many samples a second it plays in each channel.
    fn sample_rate(&self) -> u32;

    /// Why it plays no longer, once it doesn't.
    fn failure(&self) -> Option<String>;
}

/// What an output plays. The output's own thread asks it for more, so it never
/// waits for anything slow.
pub trait SoundFeed: Send + Sync {
    /// Puts the next samples into `samples`, left and right in turn, and
    /// returns how many each channel got. The rest is left as it is, silent.
    /// The first of them is heard at `heard_at`, if the output knows when.
    fn fill(&self, samples: &mut [f32], heard_at: Option<Instant>) -> usize;
}
