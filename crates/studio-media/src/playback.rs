//! Real-time playback (ADR-0011, ADR-0015): a worker thread decodes the
//! Clips of a [`PlaybackPlan`] and presents frames to a [`PlaybackSink`] as a
//! [`PlaybackClock`] says they are due. While its sound is heard, that clock is
//! how much of it the output has played.

mod deadlines;
mod line;
mod open_media;
mod sound;

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use studio_core::{
    FrameStreamId, ListeningVolume, MediaReader, PlaybackError, PlaybackObserver, PlaybackPlan,
    PlaybackSession, PlaybackSink, PlaybackSound, PlaybackStopReason, Rational, SilentReason,
    TimeRange,
};

use self::deadlines::Deadlines;
use self::line::{Line, Loudness};
use self::open_media::{Cut, OpenMedia};
use self::sound::{Sound, Trouble};
use crate::device::SoundDevice;

const NANOS_PER_SECOND: u32 = 1_000_000_000;
const POSITION_INTERVAL: Duration = Duration::from_millis(250);
const ACK_POLL: Duration = Duration::from_millis(5);
/// How many seconds ahead of the playhead media is made ready.
const LOOK_AHEAD: i64 = 1;
/// How long after there was no output it is tried again.
const RETRY: Duration = Duration::from_secs(1);
/// How long after a pause the output is let go of.
const REST: Duration = Duration::from_secs(10);

/// The time source playback follows and waits on.
pub trait PlaybackClock: Send + Sync {
    /// How long since the clock began.
    fn now(&self) -> Duration;

    /// Blocks until `deadline` has been reached or [`PlaybackClock::wake`]
    /// interrupts the wait.
    fn wait_until(&self, deadline: Duration);

    /// Interrupts every waiter in [`PlaybackClock::wait_until`].
    fn wake(&self);
}

/// The monotonic system clock.
pub struct SystemClock {
    origin: Instant,
    wakes: Mutex<WakeState>,
    signal: Condvar,
}

struct WakeState {
    generation: u64,
    pending: bool,
}

impl SystemClock {
    /// A clock that starts now.
    pub fn new() -> SystemClock {
        SystemClock {
            origin: Instant::now(),
            wakes: Mutex::new(WakeState {
                generation: 0,
                pending: false,
            }),
            signal: Condvar::new(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> SystemClock {
        SystemClock::new()
    }
}

impl PlaybackClock for SystemClock {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }

    fn wait_until(&self, deadline: Duration) {
        let mut state = lock(&self.wakes);
        if state.pending {
            state.pending = false;
            return;
        }
        let seen = state.generation;
        loop {
            let now = self.origin.elapsed();
            if now >= deadline {
                break;
            }
            let remaining = deadline - now;
            let (guard, _) = self
                .signal
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = guard;
            if state.generation != seen {
                break;
            }
        }
    }

    fn wake(&self) {
        let mut state = lock(&self.wakes);
        state.generation = state.generation.wrapping_add(1);
        state.pending = true;
        drop(state);
        self.signal.notify_all();
    }
}

/// A clock that only moves when a test advances or sets it.
pub struct ManualClock {
    state: Mutex<ManualState>,
    signal: Condvar,
}

struct ManualState {
    now: Duration,
    wake_generation: u64,
    woken: bool,
}

impl ManualClock {
    /// A clock at zero.
    pub fn new() -> ManualClock {
        ManualClock::new_at(Duration::ZERO)
    }

    /// A clock at `now`.
    pub fn new_at(now: Duration) -> ManualClock {
        ManualClock {
            state: Mutex::new(ManualState {
                now,
                wake_generation: 0,
                woken: false,
            }),
            signal: Condvar::new(),
        }
    }

    /// Moves the clock to `now`, waking waiters to re-check their deadlines.
    pub fn set(&self, now: Duration) {
        let mut state = lock(&self.state);
        state.now = now;
        drop(state);
        self.signal.notify_all();
    }

    /// Moves the clock forward by `by`, waking waiters.
    pub fn advance(&self, by: Duration) {
        let mut state = lock(&self.state);
        state.now = state.now.checked_add(by).unwrap_or(Duration::MAX);
        drop(state);
        self.signal.notify_all();
    }
}

impl Default for ManualClock {
    fn default() -> ManualClock {
        ManualClock::new()
    }
}

impl PlaybackClock for ManualClock {
    fn now(&self) -> Duration {
        lock(&self.state).now
    }

    fn wait_until(&self, deadline: Duration) {
        let mut state = lock(&self.state);
        if state.woken {
            state.woken = false;
            return;
        }
        let seen = state.wake_generation;
        while state.now < deadline && state.wake_generation == seen {
            let remaining = deadline - state.now;
            let (guard, _) = self
                .signal
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = guard;
        }
    }

    fn wake(&self) {
        let mut state = lock(&self.state);
        state.wake_generation = state.wake_generation.wrapping_add(1);
        state.woken = true;
        drop(state);
        self.signal.notify_all();
    }
}

/// Plays plans: their frames go to one sink, and their sound to one device.
pub struct Player {
    reader: Arc<dyn MediaReader>,
    sink: Arc<dyn PlaybackSink>,
    clock: Arc<dyn PlaybackClock>,
    device: Option<Arc<dyn SoundDevice>>,
    loudness: Arc<Loudness>,
}

impl Player {
    /// One that follows `clock` while nothing is heard. Without a `device`,
    /// nothing ever is.
    pub fn new(
        reader: Arc<dyn MediaReader>,
        sink: Arc<dyn PlaybackSink>,
        clock: Arc<dyn PlaybackClock>,
        device: Option<Arc<dyn SoundDevice>>,
    ) -> Player {
        Player {
            reader,
            sink,
            clock,
            device,
            loudness: Arc::new(Loudness::new()),
        }
    }

    /// Listens to all that plays at `volume`.
    pub fn set_volume(&self, volume: ListeningVolume) {
        self.loudness.set(volume);
    }

    /// Starts presenting `plan` on a new frame stream, starting paused.
    ///
    /// The caller drives the session through the returned [`PlaybackSession`]:
    /// resume it to play, or seek it while paused to show an exact frame.
    pub fn start(
        &self,
        plan: PlaybackPlan,
        observer: Arc<dyn PlaybackObserver>,
    ) -> Result<Arc<dyn PlaybackSession>, PlaybackError> {
        let grid = Grid::new(&plan)?;
        let playhead = grid.normalize(plan.looping, plan.start)?;
        let stream = self.sink.open_playback_stream();
        let (commands, controls) = mpsc::channel();
        let shared = Arc::new(Shared {
            terminated: AtomicBool::new(false),
            clock: self.clock.clone(),
            line: Mutex::new(None),
        });
        let worker = Worker {
            plan,
            grid,
            stream,
            media: OpenMedia::new(self.reader.clone()),
            reader: self.reader.clone(),
            deadlines: Deadlines::default(),
            sink: self.sink.clone(),
            observer,
            shared: shared.clone(),
            controls,
            audible: Audible {
                device: self.device.clone(),
                loudness: self.loudness.clone(),
                sound: None,
                opened: Instant::now(),
                cued: None,
                told: None,
                retry: None,
                opening: None,
            },
            paused: true,
            playhead,
            anchor_playhead: playhead,
            anchor_clock: Duration::ZERO,
            pass: 0,
            next_k: 0,
            dropped: 0,
            presented: None,
            last_position: None,
            terminated: false,
        };
        let thread = std::thread::Builder::new()
            .name("studio-playback".to_owned())
            .spawn(move || worker.run())
            .map_err(|error| failed(format!("cannot start the playback thread: {error}")))?;
        Ok(Arc::new(Driver {
            stream,
            controls: Mutex::new(commands),
            shared,
            thread: Mutex::new(Some(thread)),
        }))
    }
}

enum Control {
    Pause(Sender<Result<Rational, PlaybackError>>),
    Resume(Sender<Result<(), PlaybackError>>),
    Seek {
        time: Rational,
        ack: Sender<Result<(), PlaybackError>>,
    },
    Stop {
        reason: PlaybackStopReason,
        ack: Sender<Result<(), PlaybackError>>,
    },
    UpdatePlan {
        plan: PlaybackPlan,
        ack: Sender<Result<(), PlaybackError>>,
    },
}

struct Shared {
    terminated: AtomicBool,
    /// What time goes by while nothing is heard.
    clock: Arc<dyn PlaybackClock>,
    /// What it goes by while something is.
    line: Mutex<Option<Arc<Line>>>,
}

impl Shared {
    /// Interrupts the worker, whichever clock it waits on.
    fn wake(&self) {
        self.clock.wake();
        if let Some(line) = &*lock(&self.line) {
            line.wake();
        }
    }
}

/// The session handed to the engine: forwards control commands to its worker.
struct Driver {
    stream: FrameStreamId,
    controls: Mutex<Sender<Control>>,
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Driver {
    fn request<T>(
        &self,
        command: impl FnOnce(Sender<Result<T, PlaybackError>>) -> Control,
    ) -> Result<T, PlaybackError> {
        if self.shared.terminated.load(Ordering::SeqCst) {
            return Err(PlaybackError::NotRunning);
        }
        let (ack, result) = mpsc::channel();
        {
            let controls = lock(&self.controls);
            controls
                .send(command(ack))
                .map_err(|_| PlaybackError::NotRunning)?;
        }
        self.shared.wake();
        loop {
            match result.recv_timeout(ACK_POLL) {
                Ok(reply) => return reply,
                Err(RecvTimeoutError::Timeout) => self.shared.wake(),
                Err(RecvTimeoutError::Disconnected) => return Err(PlaybackError::NotRunning),
            }
        }
    }
}

impl PlaybackSession for Driver {
    fn stream(&self) -> FrameStreamId {
        self.stream
    }

    fn pause(&self) -> Result<Rational, PlaybackError> {
        self.request(Control::Pause)
    }

    fn resume(&self) -> Result<(), PlaybackError> {
        self.request(Control::Resume)
    }

    fn seek(&self, time: Rational) -> Result<(), PlaybackError> {
        if self.shared.terminated.load(Ordering::SeqCst) {
            return Err(PlaybackError::NotRunning);
        }
        if time < Rational::ZERO {
            return Err(failed(format!("a seek to {time} s is before the start")));
        }
        self.request(|ack| Control::Seek { time, ack })
    }

    fn stop(&self, reason: PlaybackStopReason) -> Result<(), PlaybackError> {
        self.request(|ack| Control::Stop { reason, ack })
    }

    fn update_plan(&self, plan: PlaybackPlan) -> Result<(), PlaybackError> {
        self.request(|ack| Control::UpdatePlan { plan, ack })
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        let mut ack_guard = None;
        if !self.shared.terminated.load(Ordering::SeqCst) {
            let (ack, rx) = mpsc::channel();
            let sent = {
                let controls = lock(&self.controls);
                controls
                    .send(Control::Stop {
                        reason: PlaybackStopReason::Stopped,
                        ack,
                    })
                    .is_ok()
            };
            if sent {
                self.shared.wake();
                ack_guard = Some(rx);
            }
        }
        let mut handle = lock(&self.thread).take();
        let finished = handle.as_ref().is_some_and(|thread| {
            let start = Instant::now();
            while !thread.is_finished() && start.elapsed() < Duration::from_millis(200) {
                self.shared.wake();
                std::thread::sleep(Duration::from_millis(1));
            }
            thread.is_finished()
        });
        if finished && let Some(thread) = handle.take() {
            let _ = thread.join();
        }
        drop(handle);
        drop(ack_guard);
    }
}

enum Advance {
    Continue,
    Ended,
}

enum UpdateOutcome {
    Continue,
    Ended,
}

/// The frame grid of a plan: when its frames are due in each pass over
/// [`PlaybackPlan::window`], and how many whole frames fit in a pass.
struct Grid {
    window: TimeRange,
    length: Rational,
    interval: Rational,
    frame_rate: Rational,
    last_index: u64,
}

impl Grid {
    fn new(plan: &PlaybackPlan) -> Result<Grid, PlaybackError> {
        if plan.start < Rational::ZERO {
            return Err(failed(format!(
                "playback can't start before 0, got {}",
                plan.start
            )));
        }
        if plan.frame_rate <= Rational::ZERO {
            return Err(failed(format!(
                "a frame rate of {} is not positive",
                plan.frame_rate
            )));
        }
        let interval = plan.frame_rate.recip().ok_or_else(overflow)?;
        let window = plan.window();
        if window.end <= window.start {
            return Err(failed(format!(
                "a playback window must end after it starts, got {} to {}",
                window.start, window.end
            )));
        }
        let length = rat_sub(window.end, window.start)?;
        let total = rat_mul(length, plan.frame_rate)?;
        let last_index = ceil_rational(total)?.checked_sub(1).ok_or_else(overflow)?;
        Ok(Grid {
            window,
            length,
            interval,
            frame_rate: plan.frame_rate,
            last_index,
        })
    }

    /// The frame showing at source time `time` when `rel` is its offset from
    /// the window's start, with `rel > 0`.
    fn due_index(&self, rel: Rational) -> Result<u64, PlaybackError> {
        let scaled = rat_mul(rel, self.frame_rate)?;
        Ok(ceil_rational(scaled)?
            .saturating_sub(1)
            .min(self.last_index))
    }

    /// The first grid index strictly after `time`.
    fn next_index_after(&self, time: Rational) -> Result<u64, PlaybackError> {
        let rel = rat_sub(time, self.window.start)?;
        let rel = if rel < Rational::ZERO {
            Rational::ZERO
        } else {
            rel
        };
        let scaled = rat_mul(rel, self.frame_rate)?;
        floor_rational(scaled)?.checked_add(1).ok_or_else(overflow)
    }

    /// The first grid index at or after `time`, or 0 before the window.
    fn first_index_from(&self, time: Rational) -> Result<u64, PlaybackError> {
        let rel = rat_sub(time, self.window.start)?;
        ceil_rational(rat_mul(rel, self.frame_rate)?)
    }

    /// When frame `index` starts showing, in source time.
    fn time_of(&self, index: u64) -> Result<Rational, PlaybackError> {
        rat_add(self.window.start, rat_mul_count(self.interval, index)?)
    }

    /// When frame `index` of pass `pass` falls on an extended timeline that
    /// keeps counting past the window's end.
    fn ext_time_of(&self, pass: u64, index: u64) -> Result<Rational, PlaybackError> {
        let pass_base = rat_mul_count(self.length, pass)?;
        let rel = rat_mul_count(self.interval, index)?;
        rat_add(self.window.start, rat_add(pass_base, rel)?)
    }

    fn ext_pass_end(&self, pass: u64) -> Result<Rational, PlaybackError> {
        let next = pass.checked_add(1).ok_or_else(overflow)?;
        rat_add(self.window.start, rat_mul_count(self.length, next)?)
    }

    fn next_event_ext(&self, pass: u64, next_index: u64) -> Result<Rational, PlaybackError> {
        if next_index <= self.last_index {
            self.ext_time_of(pass, next_index)
        } else {
            self.ext_pass_end(pass)
        }
    }

    /// Folds or clamps `time` into the playback window.
    fn normalize(&self, looping: bool, time: Rational) -> Result<Rational, PlaybackError> {
        if looping {
            let rel = rat_sub(time, self.window.start)?;
            let rem = rational_mod(rel, self.length)?;
            rat_add(self.window.start, rem)
        } else if time < self.window.start {
            Ok(self.window.start)
        } else if time > self.window.end {
            Ok(self.window.end)
        } else {
            Ok(time)
        }
    }
}

/// Whether a playback is heard, and what lets it be.
struct Audible {
    device: Option<Arc<dyn SoundDevice>>,
    loudness: Arc<Loudness>,
    /// The open output, while there is one.
    sound: Option<Sound>,
    /// When it was opened.
    opened: Instant,
    /// The time in the source that is heard next, if what waits to be played
    /// starts there.
    cued: Option<Rational>,
    /// What the observer was told last.
    told: Option<PlaybackSound>,
    /// When to try again to open one.
    retry: Option<Instant>,
    /// One that is being opened, on a thread of its own.
    opening: Option<Receiver<Result<Sound, String>>>,
}

struct Worker {
    plan: PlaybackPlan,
    grid: Grid,
    stream: FrameStreamId,
    reader: Arc<dyn MediaReader>,
    media: OpenMedia,
    deadlines: Deadlines,
    sink: Arc<dyn PlaybackSink>,
    observer: Arc<dyn PlaybackObserver>,
    shared: Arc<Shared>,
    controls: Receiver<Control>,
    audible: Audible,
    paused: bool,
    playhead: Rational,
    anchor_playhead: Rational,
    anchor_clock: Duration,
    pass: u64,
    next_k: u64,
    dropped: u64,
    /// The pts of the frame on screen, once there is one.
    presented: Option<Rational>,
    /// The last position reported, and when.
    last_position: Option<(Rational, Duration)>,
    terminated: bool,
}

impl Worker {
    fn run(mut self) {
        loop {
            while let Ok(command) = self.controls.try_recv() {
                if !self.handle_control(command) {
                    return;
                }
            }
            if self.paused {
                let command = match &self.audible.sound {
                    Some(_) => self.controls.recv_timeout(REST),
                    None => (self.controls.recv()).map_err(|_| RecvTimeoutError::Disconnected),
                };
                match command {
                    Ok(command) => {
                        if !self.handle_control(command) {
                            return;
                        }
                    }
                    // Another opens as soon as playback goes on.
                    Err(RecvTimeoutError::Timeout) => self.let_go_of_sound(),
                    Err(RecvTimeoutError::Disconnected) => {
                        self.finish(PlaybackStopReason::Stopped);
                        return;
                    }
                }
                continue;
            }
            if let Err(error) = self.look_after_sound() {
                self.finish_failed(&error);
                return;
            }
            self.look_ahead();
            let next_ext = match self.grid.next_event_ext(self.pass, self.next_k) {
                Ok(ext) => ext,
                Err(error) => {
                    self.finish_failed(&error);
                    return;
                }
            };
            let deadline = match self.deadline_for(next_ext) {
                Ok(deadline) => deadline,
                Err(error) => {
                    self.finish_failed(&error);
                    return;
                }
            };
            let now = self.now();
            if now < deadline {
                self.wait_until(deadline);
                continue;
            }
            match self.advance(now) {
                Ok(Advance::Continue) => {}
                Ok(Advance::Ended) => {
                    self.finish(PlaybackStopReason::Ended);
                    return;
                }
                Err(error) => {
                    self.finish_failed(&error);
                    return;
                }
            }
        }
    }

    fn handle_control(&mut self, command: Control) -> bool {
        match command {
            Control::Pause(ack) => match self.pause_inner() {
                Ok(pts) => {
                    let _ = ack.send(Ok(pts));
                    true
                }
                Err(error) => {
                    self.finish_failed(&error);
                    let _ = ack.send(Err(error));
                    false
                }
            },
            Control::Resume(ack) => match self.resume_inner() {
                Ok(()) => {
                    let _ = ack.send(Ok(()));
                    true
                }
                Err(error) => {
                    self.finish_failed(&error);
                    let _ = ack.send(Err(error));
                    false
                }
            },
            Control::Seek { time, ack } => match self.seek_inner(time) {
                Ok(()) => {
                    let _ = ack.send(Ok(()));
                    true
                }
                Err(error) => {
                    self.finish_failed(&error);
                    let _ = ack.send(Err(error));
                    false
                }
            },
            Control::Stop { reason, ack } => {
                self.finish(reason);
                let _ = ack.send(Ok(()));
                false
            }
            Control::UpdatePlan { plan, ack } => match self.update_plan_inner(plan) {
                Ok(UpdateOutcome::Continue) => {
                    let _ = ack.send(Ok(()));
                    true
                }
                Ok(UpdateOutcome::Ended) => {
                    self.finish(PlaybackStopReason::Ended);
                    let _ = ack.send(Ok(()));
                    false
                }
                Err(error) => {
                    self.finish_failed(&error);
                    let _ = ack.send(Err(error));
                    false
                }
            },
        }
    }

    fn finish(&mut self, reason: PlaybackStopReason) {
        if self.terminated {
            return;
        }
        self.terminated = true;
        self.shared.terminated.store(true, Ordering::SeqCst);
        // Positions are throttled, so say where it really ended.
        if reason == PlaybackStopReason::Ended
            && let Some(pts) = self.presented
            && self.last_position.is_none_or(|(last, _)| last != pts)
        {
            self.report_position(pts, self.now());
        }
        self.let_go_of_sound();
        self.observer.stopped(self.stream, reason, self.dropped);
    }

    fn finish_failed(&mut self, error: &PlaybackError) {
        let reason = match error {
            PlaybackError::Failed { reason } => reason.clone(),
            PlaybackError::NotRunning => error.to_string(),
        };
        self.finish(PlaybackStopReason::Failed { reason });
    }

    fn pause_inner(&mut self) -> Result<Rational, PlaybackError> {
        if self.paused {
            return Ok(self.playhead);
        }
        let playhead = self.hold()?;
        // What the output has taken is heard a moment later than the picture
        // was shown, so there may be another one by then.
        if self.audible.sound.is_some() {
            let now = self.now();
            self.advance(now)?;
        }
        self.paused = true;
        self.anchor(playhead)?;
        self.audible.cued = Some(playhead);
        Ok(playhead)
    }

    fn resume_inner(&mut self) -> Result<(), PlaybackError> {
        if !self.paused {
            return Ok(());
        }
        let target = self.grid.normalize(self.plan.looping, self.playhead)?;
        if self.presented.is_none() {
            self.present_at(target, target)?;
        }
        self.paused = false;
        self.play_sound(target);
        self.anchor(target)
    }

    fn seek_inner(&mut self, time: Rational) -> Result<(), PlaybackError> {
        if time < Rational::ZERO {
            return Err(failed(format!("a seek to {time} s is before the start")));
        }
        let target = self.grid.normalize(self.plan.looping, time)?;
        self.hold()?;
        self.present_at(target, target)?;
        self.audible.cued = None;
        if !self.paused {
            self.play_sound(target);
        }
        self.anchor(target)
    }

    fn update_plan_inner(&mut self, plan: PlaybackPlan) -> Result<UpdateOutcome, PlaybackError> {
        let grid = Grid::new(&plan)?;
        let sounds_alike = plan.sounds == self.plan.sounds
            && plan.window() == self.plan.window()
            && plan.looping == self.plan.looping;
        let current = if self.paused {
            self.playhead
        } else if sounds_alike {
            // An edit of the picture alone is not to be heard.
            self.playhead_at(self.now())?
        } else {
            self.hold()?
        };
        if !plan.looping && current >= grid.window.end {
            self.plan = plan;
            self.grid = grid;
            self.playhead = self.grid.window.end;
            return Ok(UpdateOutcome::Ended);
        }
        let target = grid.normalize(plan.looping, current)?;
        self.plan = plan;
        self.grid = grid;
        if !sounds_alike {
            self.audible.cued = None;
        }
        if self.paused {
            self.present_at(target, target)?;
        } else if !sounds_alike {
            self.play_sound(target);
        }
        self.anchor(target)?;
        Ok(UpdateOutcome::Continue)
    }

    /// Goes on from `playhead` as of now.
    fn anchor(&mut self, playhead: Rational) -> Result<(), PlaybackError> {
        self.next_k = self.grid.next_index_after(playhead)?;
        self.playhead = playhead;
        self.anchor_playhead = playhead;
        self.anchor_clock = self.now();
        self.pass = 0;
        Ok(())
    }

    /// Lets no more be heard, and returns the time in the source that would be
    /// heard next.
    fn hold(&mut self) -> Result<Rational, PlaybackError> {
        if self.paused {
            return Ok(self.playhead);
        }
        if let Some(sound) = &self.audible.sound {
            sound.line().set_playing(false);
        }
        self.playhead_at(self.now())
    }

    /// Lets the plan be heard from `from` on, if it has sound. Opens an output
    /// if there is none, or says why nothing is heard.
    fn play_sound(&mut self, from: Rational) {
        if self.plan.sounds.is_empty() {
            self.let_go_of_sound();
            return;
        }
        let Some(device) = self.audible.device.clone() else {
            self.tell_silent(SilentReason::Headless);
            return;
        };
        if self.audible.sound.is_none() && self.audible.retry.is_none() {
            let loudness = self.audible.loudness.clone();
            match Sound::open(&*device, self.reader.clone(), loudness) {
                Ok(sound) => self.take_sound(sound),
                Err(reason) => self.miss_sound(reason),
            }
        }
        let audible = &mut self.audible;
        let Some(sound) = &audible.sound else {
            return;
        };
        if audible.cued.take() != Some(from) {
            sound.cue(&self.plan, from);
        }
        sound.line().set_playing(true);
        self.tell(PlaybackSound::Heard);
    }

    /// Goes on without the output if it is gone, and with another once there
    /// is one.
    fn look_after_sound(&mut self) -> Result<(), PlaybackError> {
        match self.audible.sound.as_ref().and_then(Sound::trouble) {
            None => {}
            Some(Trouble::Media(error)) => return Err(failed(error.to_string())),
            Some(Trouble::Output(reason)) => {
                let playhead = self.hold()?;
                let lasted = self.audible.opened.elapsed();
                self.let_go_of_sound();
                // One that fails at once would only do it again.
                if lasted < RETRY {
                    self.miss_sound(reason);
                }
                self.play_sound(playhead);
                self.anchor(playhead)?;
            }
        }
        if self
            .audible
            .retry
            .is_some_and(|retry| retry <= Instant::now())
        {
            self.audible.retry = None;
            self.open_sound();
        }
        let opening = self.audible.opening.as_ref();
        match opening.and_then(|opening| opening.try_recv().ok()) {
            None => {}
            Some(Err(reason)) => {
                self.audible.opening = None;
                self.miss_sound(reason);
            }
            Some(Ok(sound)) => {
                self.audible.opening = None;
                let playhead = self.hold()?;
                self.take_sound(sound);
                self.play_sound(playhead);
                self.anchor(playhead)?;
            }
        }
        Ok(())
    }

    /// Opens an output on a thread of its own, as that can take longer than a
    /// frame shows.
    fn open_sound(&mut self) {
        let Some(device) = self.audible.device.clone() else {
            return;
        };
        let (reader, loudness) = (self.reader.clone(), self.audible.loudness.clone());
        let (opened, opening) = mpsc::channel();
        let open = move || {
            let _ = opened.send(Sound::open(&*device, reader, loudness));
        };
        let thread = std::thread::Builder::new().name("studio-playback-output".to_owned());
        match thread.spawn(open) {
            Ok(_) => self.audible.opening = Some(opening),
            Err(error) => self.miss_sound(error.to_string()),
        }
    }

    /// Follows `sound` from now on.
    fn take_sound(&mut self, sound: Sound) {
        *lock(&self.shared.line) = Some(sound.line().clone());
        self.audible.sound = Some(sound);
        self.audible.opened = Instant::now();
        self.audible.cued = None;
    }

    /// Notes that there is no output, for `reason`, and to try again.
    fn miss_sound(&mut self, reason: String) {
        self.audible.retry = Some(Instant::now() + RETRY);
        self.tell_silent(SilentReason::NoOutput { reason });
    }

    /// Closes the output. Time goes by the system's clock from here, so the
    /// caller anchors the playhead anew if it plays on.
    fn let_go_of_sound(&mut self) {
        *lock(&self.shared.line) = None;
        self.audible.sound = None;
        self.audible.cued = None;
        self.audible.retry = None;
        self.audible.opening = None;
    }

    fn tell_silent(&mut self, reason: SilentReason) {
        self.tell(PlaybackSound::Silent { reason });
    }

    /// Tells the observer whether it is heard, if that is news.
    fn tell(&mut self, sound: PlaybackSound) {
        if self.audible.told.as_ref() != Some(&sound) {
            self.audible.told = Some(sound.clone());
            self.observer.sound(self.stream, sound);
        }
    }

    /// What time it is: how much the output has played, or the system's clock
    /// if there is none.
    fn now(&self) -> Duration {
        match &self.audible.sound {
            Some(sound) => sound.line().now(),
            None => self.shared.clock.now(),
        }
    }

    fn wait_until(&self, deadline: Duration) {
        match &self.audible.sound {
            Some(sound) => sound.line().wait_until(deadline),
            None => self.shared.clock.wait_until(deadline),
        }
    }

    fn playhead_at(&self, now: Duration) -> Result<Rational, PlaybackError> {
        let elapsed = elapsed_rational(now.saturating_sub(self.anchor_clock))?;
        let pos = rat_add(self.anchor_playhead, elapsed)?;
        self.grid.normalize(self.plan.looping, pos)
    }

    fn deadline_for(&self, ext: Rational) -> Result<Duration, PlaybackError> {
        let offset = rat_sub(ext, self.anchor_playhead)?;
        let duration = rational_to_duration(offset);
        Ok(self
            .anchor_clock
            .checked_add(duration)
            .unwrap_or(Duration::MAX))
    }

    /// The extended time strictly before which every frame is due at `now`.
    /// Deadlines truncate to whole nanoseconds, and so may each step of working
    /// out what is due, so a few nanoseconds past the clock reading keep what
    /// is due by its deadline due.
    fn due_boundary(&self, now: Duration) -> Result<Rational, PlaybackError> {
        let elapsed = now.saturating_sub(self.anchor_clock);
        let nanos = elapsed.as_nanos().saturating_add(4);
        let num = i64::try_from(nanos).unwrap_or(i64::MAX);
        let extra = Rational::new(num, NANOS_PER_SECOND).map_err(|_| overflow())?;
        rat_add(self.anchor_playhead, extra)
    }

    fn advance(&mut self, now: Duration) -> Result<Advance, PlaybackError> {
        let boundary = self.due_boundary(now)?;
        let window = self.grid.window;
        if !self.plan.looping {
            if boundary > window.end {
                let k = self.grid.last_index;
                let pts = self.grid.time_of(k)?;
                if self.next_k <= k {
                    let skipped = k.saturating_sub(self.next_k);
                    self.add_dropped(skipped);
                    if skipped > 0 {
                        let first_skipped = self.grid.time_of(self.next_k)?;
                        self.present_at(pts, pts)?;
                        self.next_k = k.saturating_add(1);
                        self.missed_at(&[first_skipped, pts]);
                    } else {
                        self.present_at(pts, pts)?;
                        self.next_k = k.saturating_add(1);
                        self.note_presentation(pts, pts)?;
                    }
                }
                return Ok(Advance::Ended);
            }
            let rel = rat_sub(boundary, window.start)?;
            let k_due = self.grid.due_index(rel)?;
            if k_due >= self.next_k {
                let skipped = k_due - self.next_k;
                self.add_dropped(skipped);
                let pts = self.grid.time_of(k_due)?;
                if skipped > 0 {
                    let first_skipped = self.grid.time_of(self.next_k)?;
                    self.present_at(pts, pts)?;
                    self.next_k = k_due + 1;
                    self.missed_at(&[first_skipped, pts]);
                } else {
                    self.present_at(pts, pts)?;
                    self.next_k = k_due + 1;
                    self.note_presentation(pts, pts)?;
                }
            }
            return Ok(Advance::Continue);
        }

        let rel_ext = rat_sub(boundary, window.start)?;
        let pass = rat_div_floor(rel_ext, self.grid.length)?;
        let pass_base = rat_mul_count(self.grid.length, pass)?;
        let rem = rat_sub(rel_ext, pass_base)?;
        if pass > self.pass {
            let remaining = if self.next_k <= self.grid.last_index {
                (self.grid.last_index - self.next_k).saturating_add(1)
            } else {
                0
            };
            self.add_dropped(remaining);
            let intermediates = pass - self.pass - 1;
            let per_pass = self.grid.last_index.checked_add(1).ok_or_else(overflow)?;
            let skipped_middle = intermediates.saturating_mul(per_pass);
            self.add_dropped(skipped_middle);
            self.pass = pass;
            let mut skipped_any = remaining > 0 || skipped_middle > 0;
            if rem > Rational::ZERO {
                let k_due = self.grid.due_index(rem)?;
                self.add_dropped(k_due);
                if k_due > 0 {
                    skipped_any = true;
                }
                let pts = self.grid.time_of(k_due)?;
                self.present_at(pts, pts)?;
                self.next_k = k_due.checked_add(1).ok_or_else(overflow)?;
                if skipped_any {
                    let first = self.grid.time_of(0)?;
                    let last = self.grid.time_of(self.grid.last_index)?;
                    self.missed_at(&[first, last, pts]);
                } else {
                    let ext = self.grid.ext_time_of(pass, k_due)?;
                    self.note_presentation(ext, pts)?;
                }
            } else {
                self.next_k = 0;
                if skipped_any {
                    let first = self.grid.time_of(0)?;
                    let last = self.grid.time_of(self.grid.last_index)?;
                    self.missed_at(&[first, last]);
                }
            }
        } else if pass == self.pass && rem > Rational::ZERO {
            let k_due = self.grid.due_index(rem)?;
            if k_due >= self.next_k {
                let skipped = k_due - self.next_k;
                self.add_dropped(skipped);
                let pts = self.grid.time_of(k_due)?;
                if skipped > 0 {
                    let first_skipped = self.grid.time_of(self.next_k)?;
                    self.present_at(pts, pts)?;
                    self.next_k = k_due.checked_add(1).ok_or_else(overflow)?;
                    self.missed_at(&[first_skipped, pts]);
                } else {
                    self.present_at(pts, pts)?;
                    self.next_k = k_due.checked_add(1).ok_or_else(overflow)?;
                    let ext = self.grid.ext_time_of(self.pass, k_due)?;
                    self.note_presentation(ext, pts)?;
                }
            }
        }
        Ok(Advance::Continue)
    }

    /// Makes the media of the coming cuts ready.
    fn look_ahead(&mut self) {
        // Cuts whose times can't be told are met when playback gets there.
        let cuts = self.upcoming_cuts().unwrap_or_default();
        self.media.look_ahead(cuts, self.target());
    }

    /// The next few cuts within [`LOOK_AHEAD`] seconds, soonest first. A loop
    /// starting over is a cut, and one that carries on through the same media
    /// isn't.
    fn upcoming_cuts(&self) -> Result<Vec<Cut>, PlaybackError> {
        let grid = &self.grid;
        let steps = ceil_rational(rat_mul(Rational::whole(LOOK_AHEAD), grid.frame_rate)?)?;
        let until = self.next_k.saturating_add(steps);
        // What shows can change only where a Clip starts or ends.
        let mut edges = BTreeSet::new();
        for clip in &self.plan.clips {
            edges.insert(grid.first_index_from(clip.start)?);
            edges.insert(grid.first_index_from(clip.end)?);
        }
        let this_pass = (edges.iter().copied())
            .filter(|&index| self.next_k <= index && index <= until.min(grid.last_index));
        let next_pass = (self.plan.looping && until > grid.last_index).then(|| {
            let left = until - grid.last_index - 1;
            std::iter::once(0).chain(
                (edges.iter().copied())
                    .filter(move |&index| 0 < index && index <= left.min(grid.last_index)),
            )
        });

        let mut cuts = Vec::new();
        for index in this_pass.chain(next_pass.into_iter().flatten()) {
            if cuts.len() == open_media::AHEAD {
                break;
            }
            let Some((clip, at)) = self.plan.showing(grid.time_of(index)?) else {
                continue;
            };
            if index > 0
                && let Some((before, was_at)) = self.plan.showing(grid.time_of(index - 1)?)
                && self.plan.clips[before].blob == self.plan.clips[clip].blob
                && rat_add(was_at, grid.interval)? == at
            {
                continue;
            }
            let clip = self.plan.clips[clip].clone();
            cuts.push(Cut { clip, at });
        }
        Ok(cuts)
    }

    /// Notes a missed deadline for each media showing at any of `times`, once
    /// each, and tells the reader of any that keeps missing them. A skipped
    /// interval counts against the Clips at both its first skipped frame and
    /// the presented frame; looping times are folded into the window by
    /// [`Worker::clip_at`].
    fn missed_at(&mut self, times: &[Rational]) {
        let clips: BTreeSet<_> = times
            .iter()
            .filter_map(|&time| self.clip_at(time))
            .collect();
        let mut noted = BTreeSet::new();
        for clip in clips.into_iter().map(|index| &self.plan.clips[index]) {
            if noted.insert(clip.blob) && self.deadlines.missed(&clip.blob) {
                self.reader.playback_missed_deadline(&clip.file, &clip.blob);
            }
        }
    }

    /// The Clip showing at `time`, folded into the playback window for
    /// looping.
    fn clip_at(&self, time: Rational) -> Option<usize> {
        let time = self.grid.normalize(self.plan.looping, time).ok()?;
        let (index, _) = self.plan.showing(time)?;
        self.plan.clips.get(index)?;
        Some(index)
    }

    /// Notes whether the Clip at `pts` met its deadline: it missed it when
    /// presenting the frame due at `ext_time` finished more than half a frame
    /// late.
    fn note_presentation(
        &mut self,
        ext_time: Rational,
        pts: Rational,
    ) -> Result<(), PlaybackError> {
        let deadline = self.deadline_for(ext_time)?;
        let grace = rational_to_duration(self.grid.interval) / 2;
        if self.now() > deadline.saturating_add(grace) {
            self.missed_at(&[pts]);
        } else if let Some(index) = self.clip_at(pts) {
            self.deadlines.met(&self.plan.clips[index].blob);
        }
        Ok(())
    }

    /// The size playback shows at, which media larger than needs a Proxy for.
    fn target(&self) -> (u32, u32) {
        (self.plan.format.width(), self.plan.format.height())
    }

    fn add_dropped(&mut self, count: u64) {
        self.dropped = self.dropped.saturating_add(count);
    }

    fn present_at(&mut self, time: Rational, pts: Rational) -> Result<(), PlaybackError> {
        let layer = match self.plan.showing(time) {
            None => None,
            Some((index, media_time)) => {
                let clip = &self.plan.clips[index];
                self.media
                    .frame(clip, media_time, self.target())
                    .map_err(|error| failed(error.to_string()))?
            }
        };
        self.sink
            .present_layer(self.stream, self.plan.format, pts, layer.as_ref())
            .map_err(|error| failed(error.to_string()))?;
        self.presented = Some(pts);
        let now = self.now();
        let report = match self.last_position {
            None => true,
            Some((_, last)) => now.saturating_sub(last) >= POSITION_INTERVAL,
        };
        if report {
            self.report_position(pts, now);
        }
        Ok(())
    }

    fn report_position(&mut self, pts: Rational, now: Duration) {
        self.last_position = Some((pts, now));
        let sound = self.audible.sound.as_ref().filter(|_| !self.paused);
        let levels = sound.map(|sound| sound.line().take_levels());
        self.observer.position(self.stream, pts, levels);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn failed(reason: impl Into<String>) -> PlaybackError {
    PlaybackError::Failed {
        reason: reason.into(),
    }
}

fn overflow() -> PlaybackError {
    failed("a playback time is too large to represent exactly")
}

fn rat_add(a: Rational, b: Rational) -> Result<Rational, PlaybackError> {
    let nearly = || nearly(parts(a).0 * parts(b).1 + parts(b).0 * parts(a).1, a, b);
    a.checked_add(b).or_else(nearly).ok_or_else(overflow)
}

fn rat_sub(a: Rational, b: Rational) -> Result<Rational, PlaybackError> {
    let nearly = || nearly(parts(a).0 * parts(b).1 - parts(b).0 * parts(a).1, a, b);
    a.checked_sub(b).or_else(nearly).ok_or_else(overflow)
}

fn rat_mul(a: Rational, b: Rational) -> Result<Rational, PlaybackError> {
    let nearly = || nearly(parts(a).0 * parts(b).0, a, b);
    a.checked_mul(b).or_else(nearly).ok_or_else(overflow)
}

fn parts(value: Rational) -> (i128, i128) {
    (i128::from(value.num()), i128::from(value.den()))
}

/// `num` over the product of the denominators of `a` and `b`, less up to a
/// billionth. A clock's nanoseconds and the length of a sound at 44,100 Hz, for
/// one, have no common denominator that fits, and a clock tells no more.
fn nearly(num: i128, a: Rational, b: Rational) -> Option<Rational> {
    let billionths = num.checked_mul(i128::from(NANOS_PER_SECOND))?;
    let billionths = billionths.div_euclid(parts(a).1 * parts(b).1);
    Rational::new(i64::try_from(billionths).ok()?, NANOS_PER_SECOND).ok()
}

fn rat_mul_count(value: Rational, count: u64) -> Result<Rational, PlaybackError> {
    let count = i64::try_from(count).map_err(|_| overflow())?;
    rat_mul(value, Rational::whole(count))
}

fn floor_rational(value: Rational) -> Result<u64, PlaybackError> {
    if value < Rational::ZERO {
        return Err(overflow());
    }
    let whole = i128::from(value.num()) / i128::from(value.den());
    u64::try_from(whole).map_err(|_| overflow())
}

fn ceil_rational(value: Rational) -> Result<u64, PlaybackError> {
    if value <= Rational::ZERO {
        return Ok(0);
    }
    let num = i128::from(value.num());
    let den = i128::from(value.den());
    u64::try_from((num + den - 1) / den).map_err(|_| overflow())
}

fn rat_div_floor(value: Rational, divisor: Rational) -> Result<u64, PlaybackError> {
    if value < Rational::ZERO || divisor <= Rational::ZERO {
        return Err(overflow());
    }
    let num = i128::from(value.num()) * i128::from(divisor.den());
    let den = i128::from(value.den()) * i128::from(divisor.num());
    u64::try_from(num / den).map_err(|_| overflow())
}

/// `value` modulo `modulus`, in `[0, modulus)`, for a positive `modulus`.
fn rational_mod(value: Rational, modulus: Rational) -> Result<Rational, PlaybackError> {
    if modulus <= Rational::ZERO {
        return Err(overflow());
    }
    let num = i128::from(value.num()) * i128::from(modulus.den());
    let den = i128::from(value.den()) * i128::from(modulus.num());
    let mut quotient = num / den;
    if num % den != 0 && ((num < 0) != (den < 0)) {
        quotient -= 1;
    }
    let quotient = i64::try_from(quotient).map_err(|_| overflow())?;
    let multiple = rat_mul(modulus, Rational::whole(quotient))?;
    rat_sub(value, multiple)
}

fn elapsed_rational(duration: Duration) -> Result<Rational, PlaybackError> {
    let nanos = duration.as_nanos();
    let num = i64::try_from(nanos).unwrap_or(i64::MAX);
    Rational::new(num, NANOS_PER_SECOND).map_err(|_| overflow())
}

fn rational_to_duration(seconds: Rational) -> Duration {
    if seconds <= Rational::ZERO {
        return Duration::ZERO;
    }
    let nanos =
        i128::from(seconds.num()) * i128::from(NANOS_PER_SECOND) / i128::from(seconds.den());
    let nanos = u64::try_from(nanos).unwrap_or(u64::MAX);
    Duration::from_nanos(nanos)
}
