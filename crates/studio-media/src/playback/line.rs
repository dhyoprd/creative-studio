//! The line between what mixes the sound of a playback and the output that
//! plays it. How much the output has played is the time that pictures follow.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use studio_core::{ListeningVolume, SoundLevel, SoundLevels};

use super::{NANOS_PER_SECOND, PlaybackClock};
use crate::device::SoundFeed;
use crate::lock;
use crate::mixer::CHANNELS;

/// The longest that a wait goes on before whoever waits looks around.
const LONGEST_WAIT: Duration = Duration::from_millis(20);
const SHORTEST_WAIT: Duration = Duration::from_millis(1);

/// How loud every playback is listened to.
pub(crate) struct Loudness(AtomicU32);

impl Loudness {
    pub(crate) fn new() -> Loudness {
        Loudness(AtomicU32::new(1.0_f32.to_bits()))
    }

    pub(crate) fn set(&self, volume: ListeningVolume) {
        self.0.store(volume.gain().to_bits(), Ordering::Relaxed);
    }

    fn gain(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
}

pub(super) struct Line {
    loudness: Arc<Loudness>,
    state: Mutex<State>,
    moved: Condvar,
}

struct State {
    /// What the output takes in a second. It is told once the output is open,
    /// before which it takes nothing.
    sample_rate: u32,
    /// What is to be played next, left and right in turn.
    waiting: VecDeque<f32>,
    /// Which passage is played. Goes up with each new one, so that none of the
    /// old one is put after it.
    passage: u64,
    /// Whether the output gets anything.
    is_playing: bool,
    is_closed: bool,
    /// How many samples of each channel the output has taken.
    taken: u64,
    /// When the last of them are heard.
    heard: Option<Heard>,
    /// The latest time that was told, which never goes back.
    told: Duration,
    /// The highest level of each channel since it was last asked for.
    peaks: [f32; CHANNELS],
    is_woken: bool,
}

/// When some samples that the output took are heard.
struct Heard {
    first: u64,
    count: u64,
    at: Instant,
}

impl Line {
    pub(super) fn new(loudness: Arc<Loudness>) -> Line {
        Line {
            loudness,
            state: Mutex::new(State {
                sample_rate: 1,
                waiting: VecDeque::new(),
                passage: 0,
                is_playing: false,
                is_closed: false,
                taken: 0,
                heard: None,
                told: Duration::ZERO,
                peaks: [0.0; CHANNELS],
                is_woken: false,
            }),
            moved: Condvar::new(),
        }
    }

    /// Notes how many samples a second the output takes.
    pub(super) fn set_sample_rate(&self, sample_rate: u32) {
        self.state().sample_rate = sample_rate;
    }

    /// Lets the output have what waits.
    pub(super) fn play(&self) {
        self.state().is_playing = true;
    }

    /// Lets the output have no more, and returns how many samples of each
    /// channel it has taken in all. Those count as heard from here on, and
    /// until it plays again no time goes by.
    pub(super) fn hold(&self) -> u64 {
        let mut state = self.state();
        state.is_playing = false;
        state.heard = None;
        state.taken
    }

    /// Throws away what waits to be played, and starts another passage. Returns
    /// which one that is.
    pub(super) fn start_passage(&self) -> u64 {
        let mut state = self.state();
        state.waiting.clear();
        state.passage += 1;
        self.moved.notify_all();
        state.passage
    }

    /// Puts `samples` after those that wait, if they are of the latest
    /// `passage`.
    pub(super) fn put(&self, passage: u64, samples: &[f32]) {
        let mut state = self.state();
        if state.passage == passage {
            state.waiting.extend(samples);
        }
    }

    /// Returns once fewer than `most` samples of each channel wait, or there is
    /// another passage than `passage`. `false` once the line is closed.
    pub(super) fn wait_for_room(&self, passage: u64, most: usize) -> bool {
        let is_full = |state: &mut State| {
            let is_latest = state.passage == passage;
            !state.is_closed && is_latest && state.waiting.len() >= most * CHANNELS
        };
        let state = self.moved.wait_while(self.state(), is_full);
        !state.unwrap_or_else(|e| e.into_inner()).is_closed
    }

    /// Ends every wait.
    pub(super) fn close(&self) {
        self.state().is_closed = true;
        self.moved.notify_all();
    }

    /// The highest level of each channel since this was last asked, before the
    /// listening volume.
    pub(super) fn take_levels(&self) -> SoundLevels {
        let [left, right] = std::mem::take(&mut self.state().peaks).map(SoundLevel::of);
        SoundLevels { left, right }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }
}

impl State {
    fn time_of(&self, sample: u64) -> Duration {
        let nanos =
            u128::from(sample) * u128::from(NANOS_PER_SECOND) / u128::from(self.sample_rate);
        Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
    }

    /// The time of the sample that is heard now.
    fn now(&mut self) -> Duration {
        let now = match &self.heard {
            // The output doesn't say when, so at once.
            None => self.time_of(self.taken),
            Some(Heard { first, count, at }) => {
                let now = Instant::now();
                let since = now.saturating_duration_since(*at);
                let until = at.saturating_duration_since(now);
                let end = self.time_of(first + count);
                (self.time_of(*first) + since)
                    .saturating_sub(until)
                    .min(end)
            }
        };
        self.told = self.told.max(now);
        self.told
    }
}

impl SoundFeed for Line {
    fn fill(&self, samples: &mut [f32], heard_at: Option<Instant>) -> usize {
        let gain = self.loudness.gain();
        let mut state = self.state();
        if !state.is_playing {
            return 0;
        }
        let State { waiting, peaks, .. } = &mut *state;
        let count = (samples.len() / CHANNELS).min(waiting.len() / CHANNELS);
        let taken = waiting.drain(..count * CHANNELS);
        for (index, (out, sample)) in samples.iter_mut().zip(taken).enumerate() {
            let peak = &mut peaks[index % CHANNELS];
            *peak = peak.max(sample.abs());
            // Cut off here, so that it sounds the same at any volume.
            *out = sample.clamp(-1.0, 1.0) * gain;
        }
        if count > 0 {
            let (first, count) = (state.taken, count as u64);
            state.heard = heard_at.map(|at| Heard { first, count, at });
            state.taken += count;
        }
        drop(state);
        self.moved.notify_all();
        count
    }

    fn at_hand(&self) -> usize {
        self.state().waiting.len() / CHANNELS
    }
}

impl PlaybackClock for Line {
    fn now(&self) -> Duration {
        self.state().now()
    }

    /// Returns sooner now and then, so that whoever waits sees whether the
    /// output still plays.
    fn wait_until(&self, deadline: Duration) {
        let mut state = self.state();
        let left = deadline.saturating_sub(state.now());
        if state.is_woken || left.is_zero() {
            state.is_woken = false;
            return;
        }
        let wait = left.clamp(SHORTEST_WAIT, LONGEST_WAIT);
        let (mut state, _) =
            (self.moved.wait_timeout(state, wait)).unwrap_or_else(|poisoned| poisoned.into_inner());
        state.is_woken = false;
    }

    fn wake(&self) {
        self.state().is_woken = true;
        self.moved.notify_all();
    }
}
