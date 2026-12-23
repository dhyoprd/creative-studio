//! Tells whoever watches a download or verification how far it is, and hears
//! whether to go on.

use std::time::{Duration, Instant};

use studio_core::{WeightError, WeightProgress, WeightWatch};

/// How often the watch is asked, and so how soon a cancel is heard.
pub(super) const TICK: Duration = Duration::from_millis(50);

pub(super) struct Pulse<'a, 'w> {
    watch: &'a mut WeightWatch<'w>,
    total: u64,
    /// The bytes done with before what is being worked on now.
    before: u64,
    last: Option<Instant>,
}

impl<'a, 'w> Pulse<'a, 'w> {
    pub fn new(watch: &'a mut WeightWatch<'w>, total: u64) -> Pulse<'a, 'w> {
        Pulse {
            watch,
            total,
            before: 0,
            last: None,
        }
    }

    /// From now on, `before` bytes count on top of those told.
    pub fn count_from(&mut self, before: u64) {
        self.before = before;
    }

    /// Tells the watch that `done` bytes are done, if it is time to, and
    /// fails if it breaks.
    pub fn beat(&mut self, done: u64) -> Result<(), WeightError> {
        if self.last.is_some_and(|last| last.elapsed() < TICK) {
            return Ok(());
        }
        self.last = Some(Instant::now());
        let progress = WeightProgress {
            done: (self.before + done).min(self.total),
            total: self.total,
        };
        if (self.watch)(progress).is_break() {
            return Err(WeightError::Cancelled);
        }
        Ok(())
    }
}
