//! A stand-in for the sound device: it plays when a test tells it to, and
//! keeps what it played.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use studio_core::SoundFormat;

use super::{DeviceError, SoundDevice, SoundFeed, SoundOutput};
use crate::lock;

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

    /// Plays the next `count` samples of each channel, once it has them: up to
    /// a fifth of a second of them all at once.
    ///
    /// # Panics
    ///
    /// If they don't come, as when playback is paused.
    pub fn play(&self, count: usize) {
        let deadline = Instant::now() + PATIENCE;
        let mut left = count;
        while left > 0 {
            let part = left.min(self.sample_rate as usize / 5);
            let feed = lock(&self.state).feed.clone();
            if feed.is_some_and(|feed| feed.at_hand() >= part) {
                left -= self.ask(part);
            }
            assert!(Instant::now() < deadline, "{left} samples never came");
            if left > 0 {
                std::thread::sleep(Duration::from_micros(100));
            }
        }
    }

    /// How many samples of each channel are ready for it.
    pub fn at_hand(&self) -> usize {
        let feed = lock(&self.state).feed.clone();
        feed.map_or(0, |feed| feed.at_hand())
    }

    /// Asks once for `count` samples of each channel, as a device does all the
    /// time, and returns how many it got.
    pub fn ask(&self, count: usize) -> usize {
        let Some(feed) = lock(&self.state).feed.clone() else {
            return 0;
        };
        let mut samples = vec![0.0; 2 * count];
        // Not under the lock: a feed may wait for the output to close.
        let got = feed.fill(&mut samples, None);
        let mut state = lock(&self.state);
        state.played.extend_from_slice(&samples[..2 * got]);
        got
    }

    /// What it has played since this was last asked, left and right in turn.
    pub fn take_played(&self) -> Vec<f32> {
        std::mem::take(&mut lock(&self.state).played)
    }

    /// How many times an output was opened.
    pub fn opened(&self) -> usize {
        lock(&self.state).opened
    }

    /// Whether an output is open now.
    pub fn is_open(&self) -> bool {
        lock(&self.state).feed.is_some()
    }

    /// Takes the device away, and with it the open output.
    pub fn unplug(&self) {
        let mut state = lock(&self.state);
        state.unplugged = true;
        state.feed = None;
    }

    /// Brings it back.
    pub fn plug_in(&self) {
        lock(&self.state).unplugged = false;
    }
}

impl Default for ManualDevice {
    fn default() -> ManualDevice {
        ManualDevice::new()
    }
}

impl SoundDevice for ManualDevice {
    fn open(&self, feed: Arc<dyn SoundFeed>) -> Result<Box<dyn SoundOutput>, DeviceError> {
        let mut state = lock(&self.state);
        if state.unplugged {
            return Err(DeviceError::Missing);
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

    fn failure(&self) -> Option<DeviceError> {
        let is_open = self.is_open(&lock(&self.device.state));
        (!is_open).then(|| DeviceError::Failed {
            reason: "it was unplugged".to_owned(),
        })
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        let mut state = lock(&self.device.state);
        if self.is_open(&state) {
            state.feed = None;
        }
    }
}
