//! A stand-in for the sound device: it plays when a test tells it to, and
//! keeps what it played.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use studio_core::SoundFormat;

use super::{SoundDevice, SoundFeed, SoundOutput};

/// How long it waits for the samples it is told to play.
const PATIENCE: Duration = Duration::from_secs(30);

/// A sound device that only plays when a test tells it to, and keeps every
/// sample that it plays.
#[derive(Clone)]
pub struct ManualDevice {
    sample_rate: u32,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    /// Set while there is none.
    unplugged: bool,
    /// How many outputs were opened.
    opened: usize,
    /// The feed of the output that is open.
    feed: Option<Arc<dyn SoundFeed>>,
    played: Vec<f32>,
}

impl ManualDevice {
    /// One that takes the project's own rate.
    pub fn new() -> ManualDevice {
        ManualDevice::at(SoundFormat::PROJECT.sample_rate)
    }

    /// One that takes only `sample_rate`.
    pub fn at(sample_rate: u32) -> ManualDevice {
        ManualDevice {
            sample_rate,
            state: Arc::default(),
        }
    }

    /// Plays the next `count` samples of each channel, once it has them.
    ///
    /// # Panics
    ///
    /// If they don't come, as when playback is paused.
    pub fn play(&self, count: usize) {
        let deadline = Instant::now() + PATIENCE;
        let mut left = count;
        while left > 0 {
            left -= self.ask(left);
            assert!(Instant::now() < deadline, "{left} samples never came");
            if left > 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    /// Asks once for `count` samples of each channel, as a device does all the
    /// time, and returns how many it got.
    pub fn ask(&self, count: usize) -> usize {
        let Some(feed) = self.state().feed.clone() else {
            return 0;
        };
        let mut samples = vec![0.0; 2 * count];
        // Not under the lock: a feed may wait for the output to close.
        let got = feed.fill(&mut samples, None);
        self.state().played.extend_from_slice(&samples[..2 * got]);
        got
    }

    /// What it has played since this was last asked, left and right in turn.
    pub fn take_played(&self) -> Vec<f32> {
        std::mem::take(&mut self.state().played)
    }

    /// How many times an output was opened.
    pub fn opened(&self) -> usize {
        self.state().opened
    }

    /// Whether an output is open now.
    pub fn is_open(&self) -> bool {
        self.state().feed.is_some()
    }

    /// Takes the device away, and with it the open output.
    pub fn unplug(&self) {
        let mut state = self.state();
        state.unplugged = true;
        state.feed = None;
    }

    /// Brings it back.
    pub fn plug_in(&self) {
        self.state().unplugged = false;
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // Every update is a single store.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Default for ManualDevice {
    fn default() -> ManualDevice {
        ManualDevice::new()
    }
}

impl SoundDevice for ManualDevice {
    fn open(&self, feed: Arc<dyn SoundFeed>) -> Result<Box<dyn SoundOutput>, String> {
        let mut state = self.state();
        if state.unplugged {
            return Err("it is unplugged".to_owned());
        }
        state.opened += 1;
        state.feed = Some(feed.clone());
        Ok(Box::new(Output {
            device: self.clone(),
            feed,
        }))
    }
}

struct Output {
    device: ManualDevice,
    feed: Arc<dyn SoundFeed>,
}

impl Output {
    /// Whether it is the one that is open.
    fn is_open(&self, state: &State) -> bool {
        let open = state.feed.as_ref();
        open.is_some_and(|open| Arc::ptr_eq(open, &self.feed))
    }
}

impl SoundOutput for Output {
    fn sample_rate(&self) -> u32 {
        self.device.sample_rate
    }

    fn failure(&self) -> Option<String> {
        let is_open = self.is_open(&self.device.state());
        (!is_open).then(|| "it was unplugged".to_owned())
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        let mut state = self.device.state();
        if self.is_open(&state) {
            state.feed = None;
        }
    }
}
