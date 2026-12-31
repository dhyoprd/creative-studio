//! Ticket #84: playback opens media through `MediaReader::open_for_playback`,
//! queues a background proxy when deadlines keep being missed or the source
//! is larger than the plan's format, and switches to the ready proxy without
//! restarting the session.
//!
//! The media is the VP9 counter fixture: 64x48 at 24 fps, 24 frames.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use studio_core::{
    BlobHash, Format, Frame, FrameRequest, FrameStreamId, MediaReader, PixelFormat, PlaybackClip,
    PlaybackError, PlaybackObserver, PlaybackPlan, PlaybackSession, PlaybackSink, PlaybackSound,
    PlaybackStopReason, Rational, SoundLevel,
};
use studio_media::{Decoding, ManualClock, PlaybackClock, Player, Reader};

const WIDTH: u32 = 64;
const HEIGHT: u32 = 48;
const FPS: i64 = 24;

/// How long a bounded wait may take before failing the test.
const TIMEOUT: Duration = Duration::from_secs(30);

fn r(num: i64, den: u32) -> Rational {
    Rational::new(num, den).unwrap()
}

/// When frame `index` of the 24 fps source starts.
fn frame(index: i64) -> Rational {
    r(index, FPS as u32)
}

/// Just past when frame `index` is due, for a session that began playing at
/// 0 on the clock.
fn due(index: i64) -> Duration {
    Duration::from_nanos((index * 1_000_000_000 / FPS + 1) as u64)
}

fn counter() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures/counter-vp9.webm")
}

fn blob_of(file: &Path) -> BlobHash {
    BlobHash::of(&std::fs::read(file).expect("read the counter fixture"))
}

/// The pts the original reader reports for the frame showing at `time`. The
/// VP9 WebM container rounds timestamps, unlike playback's exact grid times.
fn source_pts_at(time: Rational) -> Rational {
    let reader = Reader::new(Decoding::Software);
    let mut stream = reader
        .open(&counter(), FrameRequest::new(PixelFormat::Nv12))
        .expect("open the counter fixture with the original reader");
    stream
        .frame_at(time)
        .expect("decode the original frame")
        .expect("a frame at the requested time")
        .pts
}

/// A paused plan playing the counter at `format` for its whole 1 s length.
fn plan(format: Format) -> PlaybackPlan {
    plan_with_end(format, r(1, 1))
}

/// A paused plan playing the counter up to `source_end` at `format`.
fn plan_with_end(format: Format, source_end: Rational) -> PlaybackPlan {
    let file = counter();
    PlaybackPlan {
        frame_rate: r(FPS, 1),
        format,
        clips: vec![PlaybackClip {
            blob: blob_of(&file),
            file,
            start: Rational::ZERO,
            end: source_end,
            in_point: Rational::ZERO,
        }],
        sounds: Vec::new(),
        start: Rational::ZERO,
        range: None,
        looping: false,
        paused: true,
        source_end,
    }
}

/// One frame playback presented to the sink.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shown {
    stream: FrameStreamId,
    pts: Rational,
    layer_pts: Option<Rational>,
    size: Option<(u32, u32)>,
}

/// Records every layer playback presents.
struct TestSink {
    next_stream: AtomicU64,
    shown: Mutex<Vec<Shown>>,
}

impl TestSink {
    fn new() -> TestSink {
        TestSink {
            next_stream: AtomicU64::new(0),
            shown: Mutex::new(Vec::new()),
        }
    }

    fn wait_for_last_pts(&self, pts: Rational, what: &str) -> Shown {
        wait_until(what, || {
            let shown = lock(&self.shown);
            shown.last().filter(|last| last.pts == pts).cloned()
        })
    }
}

impl PlaybackSink for TestSink {
    fn open_playback_stream(&self) -> FrameStreamId {
        FrameStreamId(self.next_stream.fetch_add(1, Ordering::Relaxed))
    }

    fn present_layer(
        &self,
        stream: FrameStreamId,
        _format: Format,
        pts: Rational,
        layer: Option<&Frame>,
    ) -> Result<(), PlaybackError> {
        let shown = Shown {
            stream,
            pts,
            layer_pts: layer.map(|frame| frame.pts),
            size: layer.map(|frame| (frame.width, frame.height)),
        };
        lock(&self.shown).push(shown);
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Stopped {
    stream: FrameStreamId,
    reason: PlaybackStopReason,
    dropped: u64,
}

/// Records the session's stop reports.
struct TestObserver {
    stops: Mutex<Vec<Stopped>>,
}

impl TestObserver {
    fn new() -> TestObserver {
        TestObserver {
            stops: Mutex::new(Vec::new()),
        }
    }

    fn stops(&self) -> Vec<Stopped> {
        lock(&self.stops).clone()
    }

    fn wait_for_stop(&self, what: &str) -> Stopped {
        wait_until(what, || lock(&self.stops).last().cloned())
    }
}

impl PlaybackObserver for TestObserver {
    fn position(&self, _: FrameStreamId, _: Rational, _: Option<[SoundLevel; 2]>) {}

    fn sound(&self, _: FrameStreamId, _: PlaybackSound) {}

    fn stopped(&self, stream: FrameStreamId, reason: PlaybackStopReason, dropped_frames: u64) {
        lock(&self.stops).push(Stopped {
            stream,
            reason,
            dropped: dropped_frames,
        });
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Polls `check` until it yields a value, failing after [`TIMEOUT`]. No lock
/// is held between polls.
fn wait_until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

struct Rig {
    file: PathBuf,
    blob: BlobHash,
    reader: Arc<Reader>,
    sink: Arc<TestSink>,
    clock: Arc<ManualClock>,
    observer: Arc<TestObserver>,
    _cache: tempfile::TempDir,
}

impl Rig {
    fn new() -> Rig {
        let cache = tempfile::tempdir().expect("temporary cache directory");
        let file = counter();
        let blob = blob_of(&file);
        let reader = Arc::new(Reader::with_cache(
            Decoding::Software,
            cache.path().join("cache"),
        ));
        Rig {
            file,
            blob,
            reader,
            sink: Arc::new(TestSink::new()),
            clock: Arc::new(ManualClock::new()),
            observer: Arc::new(TestObserver::new()),
            _cache: cache,
        }
    }

    fn start(&self, plan: PlaybackPlan) -> Arc<dyn PlaybackSession> {
        let reader: Arc<dyn MediaReader> = self.reader.clone();
        let sink: Arc<dyn PlaybackSink> = self.sink.clone();
        let clock: Arc<dyn PlaybackClock> = self.clock.clone();
        let observer: Arc<dyn PlaybackObserver> = self.observer.clone();
        let player = Player::new(reader, sink, clock, None);
        player.start(plan, observer).expect("start playback")
    }

    fn wait_for_proxy(&self) {
        wait_until("the background proxy to become ready", || {
            self.reader.proxy_ready(&self.blob).then_some(())
        });
    }
}

#[test]
fn deadlines_missed_again_and_again_build_a_proxy_and_playback_switches_to_it() {
    let rig = Rig::new();
    assert_eq!(rig.file, counter());
    let session = rig.start(plan(Format::new(WIDTH, HEIGHT).unwrap()));
    let stream = session.stream();

    session.resume().expect("resume playback");
    let first = rig.sink.wait_for_last_pts(Rational::ZERO, "frame 0");
    assert_eq!(first.stream, stream);
    assert_eq!(first.layer_pts, Some(source_pts_at(Rational::ZERO)));
    assert_eq!(first.size, Some((WIDTH, HEIGHT)));

    // Each step comes to two frames later at once, so one is always skipped.
    for index in [2, 4, 6] {
        rig.clock.set(due(index));
        let shown = rig
            .sink
            .wait_for_last_pts(frame(index), "a frame after a missed deadline");
        assert_eq!(shown.stream, stream);
        assert_eq!(shown.layer_pts, Some(source_pts_at(frame(index))));
        assert_eq!(
            shown.size,
            Some((WIDTH, HEIGHT)),
            "frame {index} still comes from the original source"
        );
    }
    rig.wait_for_proxy();

    rig.clock.set(due(7));
    let proxied = rig
        .sink
        .wait_for_last_pts(frame(7), "frame 7 from the proxy");
    assert_eq!(proxied.stream, stream);
    assert_eq!(proxied.layer_pts, Some(source_pts_at(frame(7))));
    assert_eq!(
        proxied.size,
        Some((WIDTH / 2, HEIGHT / 2)),
        "frame 7 comes from the half-size proxy stream"
    );

    session
        .stop(PlaybackStopReason::Stopped)
        .expect("the session is still running until stopped");
    let stopped = rig.observer.wait_for_stop("the session to report its stop");
    assert_eq!(stopped.stream, stream);
    assert_eq!(stopped.reason, PlaybackStopReason::Stopped);
    assert_eq!(stopped.dropped, 3, "frames 1, 3 and 5 were skipped");
    assert_eq!(
        rig.observer.stops().len(),
        1,
        "the observer should hear exactly one stop"
    );
}

#[test]
fn an_oversize_plan_builds_a_proxy_and_later_seeks_use_it() {
    let rig = Rig::new();
    let session = rig.start(plan(Format::new(WIDTH / 2, HEIGHT / 2).unwrap()));
    let stream = session.stream();

    session.seek(Rational::ZERO).expect("seek to 0");
    let original = rig.sink.wait_for_last_pts(Rational::ZERO, "frame 0");
    assert_eq!(original.stream, stream);
    assert_eq!(original.layer_pts, Some(source_pts_at(Rational::ZERO)));
    assert_eq!(
        original.size,
        Some((WIDTH, HEIGHT)),
        "the first seek shows the original source"
    );

    rig.wait_for_proxy();

    let target = frame(2);
    session.seek(target).expect("seek to frame 2");
    let proxied = rig.sink.wait_for_last_pts(target, "frame 2 from the proxy");
    assert_eq!(proxied.stream, stream);
    assert_eq!(proxied.layer_pts, Some(source_pts_at(target)));
    assert_eq!(
        proxied.size,
        Some((WIDTH / 2, HEIGHT / 2)),
        "the later seek comes from the proxy stream"
    );

    session
        .stop(PlaybackStopReason::Stopped)
        .expect("stop playback");
}

/// A frame can be late without the next being skipped: 30 ms into its 41.7.
#[test]
fn frames_late_again_and_again_queue_a_proxy_and_one_late_frame_does_not() {
    let rig = Rig::new();
    let session = rig.start(plan(Format::new(WIDTH, HEIGHT).unwrap()));
    let late = |index| {
        rig.clock.set(due(index) + Duration::from_millis(30));
        rig.sink.wait_for_last_pts(frame(index), "a late frame");
    };

    session.resume().expect("resume playback");
    rig.sink.wait_for_last_pts(Rational::ZERO, "frame 0");
    late(1);
    // A pause is answered once the late frame has been dealt with. Give a
    // spurious background proxy time to appear before asserting none.
    session.pause().expect("pause after frame 1");
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        rig.reader.proxy_file(&rig.blob).is_none(),
        "one late frame should not queue a proxy"
    );

    // The pause and resume leave the frames due when they were.
    session.resume().expect("resume playback");
    late(2);
    late(3);
    rig.wait_for_proxy();

    session
        .stop(PlaybackStopReason::Stopped)
        .expect("stop playback");
    let stopped = rig.observer.wait_for_stop("the session to report its stop");
    assert_eq!(stopped.dropped, 0, "no frames were skipped");
}

#[test]
fn a_normal_end_does_not_queue_a_proxy() {
    let rig = Rig::new();
    let session = rig.start(plan_with_end(Format::new(WIDTH, HEIGHT).unwrap(), frame(2)));
    let stream = session.stream();

    session.resume().expect("resume playback");
    rig.sink.wait_for_last_pts(Rational::ZERO, "frame 0");
    rig.clock.advance(Duration::from_millis(42));
    rig.sink.wait_for_last_pts(frame(1), "frame 1");

    // Pausing and resuming is a barrier so frame 1's on-time deadline check
    // runs at 42 ms before the clock crosses the plan's end.
    session.pause().expect("pause after frame 1");
    session.resume().expect("resume playback");

    // 42 ms + 50 ms = 92 ms, past the two-frame window's 83.3 ms end.
    rig.clock.advance(Duration::from_millis(50));
    let stopped = rig.observer.wait_for_stop("the session to end");
    assert_eq!(stopped.stream, stream);
    assert_eq!(stopped.reason, PlaybackStopReason::Ended);
    assert_eq!(stopped.dropped, 0, "no frames were skipped");

    // Give a spurious background proxy time to appear before asserting none.
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        rig.reader.proxy_file(&rig.blob).is_none(),
        "reaching the normal end should not queue a proxy"
    );
}
