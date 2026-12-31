//! Ticket #103: what a playback session keeps open. It opens a Clip's media
//! before the Clip is due, lets go of what it has played, and keeps what is
//! playing open across an edit. Each test plays copies of the counter fixture
//! through a `MediaReader` that notes what is opened and dropped, with a
//! manual clock, so nothing depends on how fast the machine is.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use studio_core::{
    BlobHash, Format, Frame, FrameRequest, FrameStream, FrameStreamId, MediaError, MediaReader,
    MediaSpec, PlaybackClip, PlaybackError, PlaybackObserver, PlaybackPlan, PlaybackSession,
    PlaybackSink, PlaybackSound, PlaybackStopReason, PlaybackStream, Rational, SoundLevel,
};
use studio_media::{Decoding, ManualClock, Player, Reader};

const FPS: u32 = 24;
const TIMEOUT: Duration = Duration::from_secs(10);

fn frame(index: i64) -> Rational {
    Rational::new(index, FPS).unwrap()
}

/// How often each file was opened, and how many of those are still open.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Uses {
    opened: usize,
    open: usize,
}

type Log = Arc<Mutex<BTreeMap<PathBuf, Uses>>>;

struct LoggingReader {
    inner: Reader,
    log: Log,
    /// While set, media opened before takes until it is cleared to open again.
    slow: Arc<AtomicBool>,
}

struct LoggedStream {
    inner: Box<dyn FrameStream>,
    file: PathBuf,
    log: Log,
}

impl Drop for LoggedStream {
    fn drop(&mut self) {
        lock(&self.log).entry(self.file.clone()).or_default().open -= 1;
    }
}

impl FrameStream for LoggedStream {
    fn spec(&self) -> &MediaSpec {
        self.inner.spec()
    }

    fn seek(&mut self, time: Rational) -> Result<(), MediaError> {
        self.inner.seek(time)
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, MediaError> {
        self.inner.next_frame()
    }

    fn frame_at(&mut self, time: Rational) -> Result<Option<Frame>, MediaError> {
        self.inner.frame_at(time)
    }
}

impl MediaReader for LoggingReader {
    fn probe(&self, file: &Path) -> Result<MediaSpec, MediaError> {
        self.inner.probe(file)
    }

    fn open(&self, file: &Path, request: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
        self.inner.open(file, request)
    }

    fn open_for_playback(
        &self,
        file: &Path,
        blob: &BlobHash,
        request: FrameRequest,
        target: (u32, u32),
    ) -> Result<PlaybackStream, MediaError> {
        let opened = self.inner.open_for_playback(file, blob, request, target)?;
        let before = lock(&self.log)
            .get(file)
            .is_some_and(|uses| uses.opened > 0);
        while before && self.slow.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut log = lock(&self.log);
        let uses = log.entry(file.to_owned()).or_default();
        uses.opened += 1;
        uses.open += 1;
        Ok(PlaybackStream {
            stream: Box::new(LoggedStream {
                inner: opened.stream,
                file: file.to_owned(),
                log: self.log.clone(),
            }),
            proxy: opened.proxy,
        })
    }
}

#[derive(Default)]
struct Sink {
    streams: AtomicU64,
    shown: Mutex<Option<Rational>>,
}

impl PlaybackSink for Sink {
    fn open_playback_stream(&self) -> FrameStreamId {
        FrameStreamId(self.streams.fetch_add(1, Ordering::Relaxed))
    }

    fn present_layer(
        &self,
        _: FrameStreamId,
        _: Format,
        pts: Rational,
        layer: Option<&Frame>,
    ) -> Result<(), PlaybackError> {
        assert!(layer.is_some(), "nothing shows at {pts}");
        *lock(&self.shown) = Some(pts);
        Ok(())
    }
}

struct Quiet;

impl PlaybackObserver for Quiet {
    fn position(&self, _: FrameStreamId, _: Rational, _: Option<[SoundLevel; 2]>) {}
    fn sound(&self, _: FrameStreamId, _: PlaybackSound) {}
    fn stopped(&self, _: FrameStreamId, _: PlaybackStopReason, _: u64) {}
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

struct Rig {
    dir: tempfile::TempDir,
    log: Log,
    slow: Arc<AtomicBool>,
    sink: Arc<Sink>,
    clock: Arc<ManualClock>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        // Lets go of any thread still opening media.
        self.slow.store(false, Ordering::SeqCst);
    }
}

impl Rig {
    fn new() -> Rig {
        Rig {
            dir: tempfile::tempdir().unwrap(),
            log: Log::default(),
            slow: Arc::default(),
            sink: Arc::default(),
            clock: Arc::new(ManualClock::new()),
        }
    }

    /// The media called `name`: a copy of the 24-frame counter.
    fn media(&self, name: &str) -> PathBuf {
        let file = self.dir.path().join(name);
        if !file.exists() {
            let counter =
                Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/counter-vp9.webm");
            std::fs::copy(counter, &file).unwrap();
        }
        file
    }

    /// Plays each `(media, length in frames)` from its first frame, end to
    /// end, from the start.
    fn plan(&self, clips: &[(&str, i64)], looping: bool) -> PlaybackPlan {
        let mut start = 0;
        let clips = clips
            .iter()
            .map(|&(name, frames)| {
                let clip = PlaybackClip {
                    blob: BlobHash::of(name.as_bytes()),
                    file: self.media(name),
                    start: frame(start),
                    end: frame(start + frames),
                    in_point: Rational::ZERO,
                };
                start += frames;
                clip
            })
            .collect();
        PlaybackPlan {
            frame_rate: Rational::whole(i64::from(FPS)),
            format: Format::new(64, 48).unwrap(),
            clips,
            sounds: Vec::new(),
            start: Rational::ZERO,
            range: None,
            looping,
            paused: true,
            source_end: frame(start),
        }
    }

    fn play(&self, plan: PlaybackPlan) -> Arc<dyn PlaybackSession> {
        let reader = LoggingReader {
            inner: Reader::new(Decoding::Software),
            log: self.log.clone(),
            slow: self.slow.clone(),
        };
        let (sink, clock) = (self.sink.clone(), self.clock.clone());
        let player = Player::new(Arc::new(reader), sink, clock, None);
        let session = player.start(plan, Arc::new(Quiet)).unwrap();
        session.resume().unwrap();
        session
    }

    /// Moves the clock to when frame `index` is due, and waits until it shows.
    fn play_to(&self, index: i64) {
        self.play_until(index, index);
    }

    /// Moves the clock to when the frame `index` after the start is due, and
    /// waits until frame `shown` of the plan shows.
    fn play_until(&self, index: i64, shown: i64) {
        let nanos = index as u64 * 1_000_000_000 / u64::from(FPS) + 1;
        self.clock.set(Duration::from_nanos(nanos));
        wait_until("a frame to show", || {
            *lock(&self.sink.shown) == Some(frame(shown))
        });
    }

    fn uses(&self, name: &str) -> Uses {
        let log = lock(&self.log);
        log.get(&self.media(name)).copied().unwrap_or_default()
    }
}

#[test]
fn the_next_clip_is_opened_before_its_cut_and_used_at_it() {
    let rig = Rig::new();
    let _session = rig.play(rig.plan(&[("a", 6), ("b", 6)], false));

    // The clock stands still at the first frame.
    wait_until("the next Clip's media to open", || {
        rig.uses("b").opened == 1
    });

    rig.play_to(6);
    rig.play_to(7);
    assert_eq!(rig.uses("b").opened, 1, "the cut opened it again");
}

#[test]
fn a_long_timeline_keeps_only_the_media_near_the_playhead_open() {
    let rig = Rig::new();
    let names: Vec<String> = (0..12).map(|index| format!("clip-{index}")).collect();
    let clips: Vec<(&str, i64)> = names.iter().map(|name| (name.as_str(), 24)).collect();
    let _session = rig.play(rig.plan(&clips, false));

    for index in 0..8 {
        rig.play_to(index * 24 + 12);
    }

    // The eighth Clip shows.
    for past in &names[..4] {
        wait_until("a Clip long past to close", || rig.uses(past).open == 0);
    }
    assert_eq!(rig.uses(&names[7]).open, 1);
    assert_eq!(rig.uses(&names[11]).opened, 0, "it is seconds away");
}

#[test]
fn an_edit_elsewhere_leaves_the_playing_media_open() {
    let rig = Rig::new();
    let session = rig.play(rig.plan(&[("a", 24)], false));
    rig.play_to(3);

    // Another Clip placed after it, far enough on not to be opened yet.
    let mut edited = rig.plan(&[("a", 24)], false);
    edited.clips.push(PlaybackClip {
        blob: BlobHash::of(b"b"),
        file: rig.media("b"),
        start: frame(240),
        end: frame(264),
        in_point: Rational::ZERO,
    });
    edited.source_end = frame(264);
    session.update_plan(edited).unwrap();
    rig.play_to(4);

    assert_eq!(rig.uses("a"), Uses { opened: 1, open: 1 });
}

#[test]
fn a_loop_opens_its_start_again_before_it_gets_there() {
    let rig = Rig::new();
    let _session = rig.play(rig.plan(&[("a", 24)], true));

    rig.play_to(12);

    wait_until("the start to be opened for the next pass", || {
        rig.uses("a").opened == 2
    });
}

#[test]
fn media_that_opens_slowly_never_holds_up_a_loop_that_has_it_open() {
    let rig = Rig::new();
    rig.slow.store(true, Ordering::SeqCst);
    let _session = rig.play(rig.plan(&[("a", 24)], true));

    for index in 1..60 {
        rig.play_until(index, index % 24);
    }
}

/// The second Clip starts at a frame the first one also plays.
#[test]
fn a_clip_does_not_wait_for_what_is_being_opened_for_the_next_of_the_same_media() {
    let rig = Rig::new();
    rig.slow.store(true, Ordering::SeqCst);
    let mut plan = rig.plan(&[("a", 12), ("a", 12)], false);
    plan.clips[1].in_point = frame(6);
    let _session = rig.play(plan);

    for index in 1..24 {
        rig.play_to(index);
    }
}
