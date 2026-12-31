//! The `SessionHost::start_playback` contract suite (ADR-0018): a Take or an
//! Asset plays as frames on a stream, exact at a paused seek and following
//! the clock while playing. Each test composes the real host with a shared
//! texture registry, and judges the picture by what the registry reads back.
//! It runs twice: without sound, by a manual clock, and with sound, by a
//! manual device that is the clock.
//!
//! The media is `studio-media`'s VP9 counter fixture: 64x48 at 24 fps, 24
//! frames of flat grey with luma `16 + 7 * index`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use studio_app::AppConfig;
use studio_core::{
    BlobHash, ClipSound, Format, Frame, FrameRequest, FrameStreamId, HeardClip, MediaReader,
    PixelFormat, PlaybackClip, PlaybackError, PlaybackObserver, PlaybackPlan, PlaybackSession,
    PlaybackSound, PlaybackStopReason, PlaybackTrack, PreviewSink, Rational, SessionHost,
    SoundLevels, TimeRange, TrackSound,
};
use studio_media::{Decoding, ManualClock, ManualDevice, Reader, SoundDevice};
use studio_render::TextureRegistry;

const WIDTH: u32 = 64;
const HEIGHT: u32 = 48;

/// How long a poll waits for playback before failing the test.
const TIMEOUT: Duration = Duration::from_secs(30);

fn r(num: i64, den: u32) -> Rational {
    Rational::new(num, den).unwrap()
}

/// When frame `index` of the 24 fps source starts.
fn frame(index: i64) -> Rational {
    r(index, 24)
}

fn counter() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures/counter-vp9.webm")
}

fn format() -> Format {
    Format::new(WIDTH, HEIGHT).unwrap()
}

/// Plays the counter from `start`, over `range` or all of it, optionally
/// looping and paused.
fn plan(
    source_end: Rational,
    start: Rational,
    range: Option<TimeRange>,
    looping: bool,
    paused: bool,
) -> PlaybackPlan {
    let file = counter();
    let blob = BlobHash::of(&std::fs::read(&file).unwrap());
    PlaybackPlan {
        frame_rate: r(24, 1),
        format: format(),
        clips: vec![PlaybackClip {
            blob,
            file,
            start: Rational::ZERO,
            end: source_end,
            in_point: Rational::ZERO,
        }],
        sounds: Vec::new(),
        start,
        range,
        looping,
        paused,
        source_end,
    }
}

/// What a [`TestObserver`] heard from playback.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Heard {
    Position {
        stream: FrameStreamId,
        pts: Rational,
    },
    Stopped {
        stream: FrameStreamId,
        reason: PlaybackStopReason,
        dropped_frames: u64,
    },
}

/// Records what playback reports, and lets a test wait for it to stop.
struct TestObserver {
    events: Mutex<Vec<Heard>>,
    changed: Condvar,
}

impl TestObserver {
    fn new() -> TestObserver {
        TestObserver {
            events: Mutex::new(Vec::new()),
            changed: Condvar::new(),
        }
    }

    fn events(&self) -> Vec<Heard> {
        lock(&self.events).clone()
    }

    /// Every position reported for `stream`, in order.
    fn positions(&self, stream: FrameStreamId) -> Vec<Rational> {
        self.events()
            .into_iter()
            .filter_map(|event| match event {
                Heard::Position { stream: heard, pts } if heard == stream => Some(pts),
                _ => None,
            })
            .collect()
    }

    /// Waits for `stream` to stop and returns why, and how many frames it
    /// dropped.
    fn wait_stopped(&self, stream: FrameStreamId) -> (PlaybackStopReason, u64) {
        let deadline = Instant::now() + TIMEOUT;
        let mut events = lock(&self.events);
        loop {
            if let Some(stopped) = events.iter().find_map(|event| match event {
                Heard::Stopped {
                    stream: heard,
                    reason,
                    dropped_frames,
                } if *heard == stream => Some((reason.clone(), *dropped_frames)),
                _ => None,
            }) {
                return stopped;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for playback to stop");
            let (next, _) = self
                .changed
                .wait_timeout(events, left)
                .unwrap_or_else(|e| e.into_inner());
            events = next;
        }
    }
}

impl PlaybackObserver for TestObserver {
    fn position(&self, stream: FrameStreamId, pts: Rational, _: Option<SoundLevels>) {
        let mut events = lock(&self.events);
        events.push(Heard::Position { stream, pts });
        self.changed.notify_all();
    }

    fn sound(&self, _: FrameStreamId, sound: PlaybackSound) {
        assert_eq!(sound, PlaybackSound::Heard);
    }

    fn stopped(&self, stream: FrameStreamId, reason: PlaybackStopReason, dropped_frames: u64) {
        let mut events = lock(&self.events);
        events.push(Heard::Stopped {
            stream,
            reason,
            dropped_frames,
        });
        self.changed.notify_all();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Polls `check` until it yields a value, failing after [`TIMEOUT`].
fn wait_for<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Waits until `stream` reads back at `pts`.
fn wait_frame(previews: &TextureRegistry, stream: FrameStreamId, pts: Rational) -> Frame {
    let what = format!("frame at {pts}");
    wait_for(&what, || {
        let frame = previews.read_back(stream)?;
        (frame.pts == pts).then_some(frame)
    })
}

/// One Clip of the counter fixture for a manual playback plan.
fn counter_clip(start: Rational, end: Rational, in_point: Rational) -> PlaybackClip {
    let file = counter();
    let blob = BlobHash::of(&std::fs::read(&file).unwrap());
    PlaybackClip {
        blob,
        file,
        start,
        end,
        in_point,
    }
}

/// The counter's frame showing at `at`, decoded with `studio-media`'s reader
/// and shown through the registry's ordinary preview path.
fn reference(previews: &TextureRegistry, at: Rational) -> Frame {
    let reader = Reader::new(Decoding::Software);
    let mut media = reader
        .open(&counter(), FrameRequest::new(PixelFormat::Nv12))
        .unwrap();
    let frame = media.frame_at(at).unwrap().expect("a frame at the seek");
    let stream = previews.open_stream();
    previews.present(stream, &frame).unwrap();
    previews.read_back(stream).expect("the reference frame")
}

fn assert_same_picture(shown: &Frame, reference: &Frame) {
    assert_eq!(shown.format, PixelFormat::Rgba8);
    assert_eq!(reference.format, PixelFormat::Rgba8);
    assert_eq!((shown.width, shown.height), (WIDTH, HEIGHT));
    assert_eq!(
        (reference.width, reference.height),
        (shown.width, shown.height)
    );
    assert_eq!(shown.data.len(), reference.data.len());
    let worst = shown
        .data
        .iter()
        .zip(&reference.data)
        .map(|(shown, reference)| shown.abs_diff(*reference))
        .max()
        .unwrap_or(0);
    assert!(
        worst <= 2,
        "pixels differ from the reference by up to {worst}"
    );
}

/// Checks `shown` is a black frame at `pts`.
fn assert_black(shown: &Frame, pts: Rational) {
    assert_eq!(shown.pts, pts);
    assert_eq!(shown.format, PixelFormat::Rgba8);
    assert_eq!((shown.width, shown.height), (WIDTH, HEIGHT));
    assert_eq!(shown.data.len(), (WIDTH * HEIGHT * 4) as usize);
    assert!(
        shown
            .data
            .chunks_exact(4)
            .all(|pixel| pixel.iter().copied().eq([0, 0, 0, 255])),
        "a gap shows black"
    );
}

/// What playback follows, which the test moves.
enum Pace {
    Clock(Arc<ManualClock>),
    Device(ManualDevice),
}

/// The host `studio-app` injects, built with what playback follows and the
/// registry its frames go to.
struct Rig {
    host: Arc<dyn SessionHost>,
    previews: Arc<TextureRegistry>,
    pace: Pace,
    _cache: tempfile::TempDir,
}

impl Rig {
    /// One that plays without sound, and one that plays with it.
    fn each() -> [Rig; 2] {
        [
            Rig::new(Pace::Clock(Arc::default())),
            Rig::new(Pace::Device(ManualDevice::new())),
        ]
    }

    fn new(pace: Pace) -> Rig {
        let cache = tempfile::tempdir().expect("temporary cache directory");
        let previews = Arc::new(TextureRegistry::new());
        let config = AppConfig::new(cache.path().join("cache"));
        let (clock, device) = match &pace {
            Pace::Clock(clock) => (clock.clone(), None),
            // The clock beside it stands still, so nothing follows that.
            Pace::Device(device) => {
                let device: Arc<dyn SoundDevice> = Arc::new(device.clone());
                (Arc::default(), Some(device))
            }
        };
        let services = studio_app::build_services_to_play(&config, previews.clone(), clock, device);
        Rig {
            host: services.expect("services").session_host,
            previews,
            pace,
            _cache: cache,
        }
    }

    /// Lets this much time go by.
    fn advance(&self, by: Duration) {
        match &self.pace {
            Pace::Clock(clock) => clock.advance(by),
            Pace::Device(device) => device.play(by.as_millis() as usize * 48),
        }
    }

    /// `plan`, with a sound if this rig plays one.
    fn heard(&self, mut plan: PlaybackPlan) -> PlaybackPlan {
        if let Pace::Device(_) = self.pace {
            let file = counter().with_file_name("tone.wav");
            plan.sounds = vec![PlaybackTrack {
                sound: TrackSound::default(),
                clips: vec![HeardClip {
                    clip: PlaybackClip {
                        blob: BlobHash::of(&std::fs::read(&file).unwrap()),
                        file,
                        start: Rational::ZERO,
                        end: plan.source_end,
                        in_point: Rational::ZERO,
                    },
                    sound: ClipSound::default(),
                }],
            }];
        }
        plan
    }

    fn start(&self, plan: PlaybackPlan) -> (Arc<dyn PlaybackSession>, Arc<TestObserver>) {
        let observer = Arc::new(TestObserver::new());
        let session = self
            .host
            .start_playback(self.heard(plan), observer.clone())
            .expect("playback starts");
        (session, observer)
    }
}

/// Stops `session` and checks that playback reported `reason`, returning how
/// many frames it dropped.
fn stop(
    session: &dyn PlaybackSession,
    observer: &TestObserver,
    stream: FrameStreamId,
    reason: PlaybackStopReason,
) -> u64 {
    session.stop(reason.clone()).expect("stop playback");
    let (stopped, dropped) = observer.wait_stopped(stream);
    assert_eq!(stopped, reason);
    dropped
}

// ----- The contract -----

/// A paused seek shows the exact frame sought, pixels and all.
#[test]
fn a_paused_seek_shows_the_exact_frame() {
    for rig in Rig::each() {
        let (session, observer) = rig.start(plan(frame(24), Rational::ZERO, None, false, true));
        let stream = session.stream();

        session.seek(Rational::ZERO).unwrap();
        let shown = wait_frame(&rig.previews, stream, Rational::ZERO);
        assert_eq!(shown.pts, Rational::ZERO);
        assert_same_picture(&shown, &reference(&rig.previews, Rational::ZERO));

        for at in [frame(10), frame(3)] {
            session.seek(at).unwrap();
            let shown = wait_frame(&rig.previews, stream, at);
            assert_eq!(shown.pts, at, "read_back carries the seek time");
            assert_same_picture(&shown, &reference(&rig.previews, at));
        }

        stop(
            session.as_ref(),
            observer.as_ref(),
            stream,
            PlaybackStopReason::Stopped,
        );
    }
}

/// While playing, frames show at the plan's rate, one per clock step.
#[test]
fn playback_conforms_to_the_frame_rate_while_playing() {
    for rig in Rig::each() {
        let (session, observer) = rig.start(plan(frame(24), Rational::ZERO, None, false, true));
        let stream = session.stream();

        session.resume().unwrap();
        wait_frame(&rig.previews, stream, Rational::ZERO);

        for index in 1..=5 {
            rig.advance(Duration::from_millis(42));
            wait_frame(&rig.previews, stream, frame(index));
        }

        let dropped = stop(
            session.as_ref(),
            observer.as_ref(),
            stream,
            PlaybackStopReason::Stopped,
        );
        assert_eq!(dropped, 0, "no frame was dropped");
        let positions = observer.positions(stream);
        assert!(!positions.is_empty(), "playback reported positions");
        assert_eq!(positions[0], Rational::ZERO, "playback started at frame 0");
        let allowed: Vec<Rational> = (0..=5).map(frame).collect();
        assert!(
            positions.iter().all(|pts| allowed.contains(pts)),
            "every reported position was a frame of the clip: {positions:?}"
        );
        assert!(
            positions.windows(2).all(|pair| pair[0] <= pair[1]),
            "reported positions did not go backwards: {positions:?}"
        );
    }
}

/// A looping playback wraps from the end of its range back to its start.
#[test]
fn playback_loops_over_its_range() {
    for rig in Rig::each() {
        let range = TimeRange {
            start: frame(2),
            end: frame(5),
        };
        let (session, observer) = rig.start(plan(frame(24), frame(2), Some(range), true, true));
        let stream = session.stream();

        session.resume().unwrap();
        wait_frame(&rig.previews, stream, frame(2));

        for index in [3, 4] {
            rig.advance(Duration::from_millis(42));
            wait_frame(&rig.previews, stream, frame(index));
        }
        rig.advance(Duration::from_millis(42));
        wait_frame(&rig.previews, stream, frame(2));

        let dropped = stop(
            session.as_ref(),
            observer.as_ref(),
            stream,
            PlaybackStopReason::Stopped,
        );
        assert_eq!(dropped, 0, "looping drops no frames");
        let positions = observer.positions(stream);
        assert!(!positions.is_empty(), "playback reported positions");
        assert_eq!(
            positions[0],
            frame(2),
            "playback started at the range start"
        );
        let allowed = [frame(2), frame(3), frame(4)];
        assert!(
            positions.iter().all(|pts| allowed.contains(pts)),
            "every reported position was within the looped range: {positions:?}"
        );
    }
}

/// A short clock step holds the frame; a long one skips to the frame due and
/// counts what it skipped as dropped.
#[test]
fn playback_holds_and_drops_frames_it_missed() {
    for rig in Rig::each() {
        let (session, observer) = rig.start(plan(frame(24), Rational::ZERO, None, false, true));
        let stream = session.stream();

        session.resume().unwrap();
        wait_frame(&rig.previews, stream, Rational::ZERO);

        rig.advance(Duration::from_millis(20));
        let held = rig.previews.read_back(stream).expect("the shown frame");
        assert_eq!(held.pts, Rational::ZERO, "20 ms is before frame 1 is due");

        rig.advance(Duration::from_millis(190));
        wait_frame(&rig.previews, stream, frame(5));

        let dropped = stop(
            session.as_ref(),
            observer.as_ref(),
            stream,
            PlaybackStopReason::Stopped,
        );
        assert_eq!(dropped, 4, "frames 1 through 4 were dropped");
        let positions = observer.positions(stream);
        assert!(!positions.is_empty(), "playback reported positions");
        assert_eq!(positions[0], Rational::ZERO, "playback started at frame 0");
        let allowed = [Rational::ZERO, frame(5)];
        assert!(
            positions.iter().all(|pts| allowed.contains(pts)),
            "only frame 0 and frame 5 were reported: {positions:?}"
        );
    }
}

/// Playing past the end shows the last frame and stops itself as ended.
#[test]
fn playback_stops_itself_at_the_end_with_reason_ended() {
    for rig in Rig::each() {
        let (session, observer) = rig.start(plan(frame(3), Rational::ZERO, None, false, true));
        let stream = session.stream();

        session.resume().unwrap();
        wait_frame(&rig.previews, stream, Rational::ZERO);

        rig.advance(Duration::from_millis(140));

        let (reason, dropped_frames) = observer.wait_stopped(stream);
        assert_eq!(reason, PlaybackStopReason::Ended);
        assert_eq!(
            dropped_frames, 1,
            "frame 1 was skipped and frame 2 was presented"
        );

        let shown = rig
            .previews
            .read_back(stream)
            .expect("the last shown frame");
        assert_eq!(shown.pts, frame(2), "the last frame before the end");
        assert_same_picture(&shown, &reference(&rig.previews, frame(2)));
    }
}

/// Stopping reports why, and the session refuses further control.
#[test]
fn stopping_as_project_closed_ends_the_session() {
    for rig in Rig::each() {
        let (session, observer) = rig.start(plan(frame(24), Rational::ZERO, None, false, true));
        let stream = session.stream();

        session.seek(Rational::ZERO).unwrap();
        wait_frame(&rig.previews, stream, Rational::ZERO);

        stop(
            session.as_ref(),
            observer.as_ref(),
            stream,
            PlaybackStopReason::ProjectClosed,
        );
        assert_eq!(session.pause(), Err(PlaybackError::NotRunning));
        assert_eq!(session.seek(frame(1)), Err(PlaybackError::NotRunning));
    }
}

/// A Timeline plan shows each Clip's media where it sits, black in the gaps,
/// and the top-most Clip where Clips overlap.
#[test]
fn a_timeline_plan_shows_clip_boundaries_and_gaps() {
    for rig in Rig::each() {
        let mut timeline = plan(frame(10), Rational::ZERO, None, false, true);
        timeline.clips = vec![
            counter_clip(Rational::ZERO, frame(4), Rational::ZERO),
            counter_clip(frame(6), frame(10), frame(8)),
            counter_clip(frame(2), frame(3), frame(12)),
        ];
        let (session, observer) = rig.start(timeline);
        let stream = session.stream();

        // Clip ends are exclusive: 4/24 is the gap after the first Clip, 5/24
        // is still gap, 6/24 opens the second Clip, and the short top Clip
        // hides the first only at 2/24.
        let expected = [
            (frame(0), Some(frame(0))),
            (frame(1), Some(frame(1))),
            (frame(2), Some(frame(12))),
            (frame(3), Some(frame(3))),
            (frame(4), None),
            (frame(5), None),
            (frame(6), Some(frame(8))),
            (frame(7), Some(frame(9))),
            (frame(9), Some(frame(11))),
        ];
        for (at, media) in expected {
            session.seek(at).unwrap();
            let shown = wait_frame(&rig.previews, stream, at);
            assert_eq!(shown.pts, at, "read_back carries the seek time");
            match media {
                Some(media) => assert_same_picture(&shown, &reference(&rig.previews, media)),
                None => assert_black(&shown, at),
            }
        }

        stop(
            session.as_ref(),
            observer.as_ref(),
            stream,
            PlaybackStopReason::Stopped,
        );
    }
}

/// Updating a paused session's plan keeps the playhead and shows what the
/// new plan has at that time.
#[test]
fn update_plan_moves_a_paused_session_to_the_new_timeline() {
    for rig in Rig::each() {
        let (session, observer) = rig.start(plan(frame(10), Rational::ZERO, None, false, true));
        let stream = session.stream();

        session.seek(frame(4)).unwrap();
        let shown = wait_frame(&rig.previews, stream, frame(4));
        assert_same_picture(&shown, &reference(&rig.previews, frame(4)));

        // The Clip now starts two frames into its media: frame 4 of the
        // Timeline shows the counter's frame 6.
        let mut shifted = plan(frame(10), Rational::ZERO, None, false, true);
        shifted.clips = vec![counter_clip(Rational::ZERO, frame(10), frame(2))];
        session.update_plan(rig.heard(shifted)).unwrap();

        let shown = rig.previews.read_back(stream).expect("the updated frame");
        assert_eq!(shown.pts, frame(4), "the playhead stays where it was");
        assert_same_picture(&shown, &reference(&rig.previews, frame(6)));

        // Moving the Clip off the playhead leaves a gap: black at the same time.
        let mut moved = plan(frame(10), Rational::ZERO, None, false, true);
        moved.clips = vec![counter_clip(frame(5), frame(10), Rational::ZERO)];
        session.update_plan(rig.heard(moved)).unwrap();

        let shown = rig.previews.read_back(stream).expect("the gap frame");
        assert_eq!(shown.pts, frame(4), "the playhead stays where it was");
        assert_black(&shown, frame(4));

        stop(
            session.as_ref(),
            observer.as_ref(),
            stream,
            PlaybackStopReason::Stopped,
        );
    }
}
