//! What is heard of a playback: each sample of it once and in order, whatever
//! is done to it meanwhile. A manual device takes the samples when a test says
//! so and keeps them, and no sample of the media is like another, so a test
//! sees which ones were played.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use studio_core::{
    BlobHash, Format, Frame, FrameStreamId, ListeningVolume, MediaWriter, PlaybackClip,
    PlaybackError, PlaybackObserver, PlaybackPlan, PlaybackSession, PlaybackSink, PlaybackSound,
    PlaybackStopReason, Rational, SilentReason, SoundFormat, SoundLevel, TimeRange,
};
use studio_media::{Decoding, ManualClock, ManualDevice, PlaybackClock, Player, Reader, Writer};
use tempfile::TempDir;

const RATE: u32 = 48_000;
const TIMEOUT: Duration = Duration::from_secs(30);

/// When the `index`th sample starts.
fn at(index: i64) -> Rational {
    Rational::new(index, RATE).unwrap()
}

/// The `index`th sample of a [`Bench`]'s media: left, then right.
fn sample(index: usize) -> [f32; 2] {
    // Each is exact, and none is silent.
    let value = (index + 1) as f32 / 65_536.0;
    [value, -value]
}

/// The samples from one up to another.
fn samples(range: std::ops::Range<usize>) -> Vec<f32> {
    range.flat_map(sample).collect()
}

#[derive(Debug, Clone, PartialEq)]
enum Told {
    Position(Rational, Option<[SoundLevel; 2]>),
    Sound(PlaybackSound),
    Stopped(PlaybackStopReason),
}

struct Teller(Mutex<Sender<Told>>);

impl Teller {
    fn tell(&self, told: Told) {
        // A test may have heard enough.
        let _ = self.0.lock().unwrap().send(told);
    }
}

impl PlaybackObserver for Teller {
    fn position(&self, _: FrameStreamId, pts: Rational, levels: Option<[SoundLevel; 2]>) {
        self.tell(Told::Position(pts, levels));
    }

    fn sound(&self, _: FrameStreamId, sound: PlaybackSound) {
        self.tell(Told::Sound(sound));
    }

    fn stopped(&self, _: FrameStreamId, reason: PlaybackStopReason, _: u64) {
        self.tell(Told::Stopped(reason));
    }
}

/// Keeps when the frame on screen starts.
#[derive(Default)]
struct Screen(Mutex<Option<Rational>>);

impl PlaybackSink for Screen {
    fn open_playback_stream(&self) -> FrameStreamId {
        FrameStreamId(1)
    }

    fn present_layer(
        &self,
        _: FrameStreamId,
        _: Format,
        pts: Rational,
        _: Option<&Frame>,
    ) -> Result<(), PlaybackError> {
        *self.0.lock().unwrap() = Some(pts);
        Ok(())
    }
}

/// A player with one second of sound to play.
struct Bench {
    player: Player,
    device: ManualDevice,
    clock: Arc<ManualClock>,
    screen: Arc<Screen>,
    file: PathBuf,
    _dir: TempDir,
}

impl Bench {
    fn new() -> Bench {
        Bench::on(ManualDevice::new())
    }

    fn on(device: ManualDevice) -> Bench {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sound.wav");
        write(&file, &samples(0..RATE as usize));
        let (clock, screen) = (Arc::new(ManualClock::new()), Arc::new(Screen::default()));
        let reader = Arc::new(Reader::new(Decoding::Software));
        let heard_on = Arc::new(device.clone());
        Bench {
            player: Player::new(reader, screen.clone(), clock.clone(), Some(heard_on)),
            device,
            clock,
            screen,
            file,
            _dir: dir,
        }
    }

    fn clip(&self, start: Rational, end: Rational, in_point: Rational) -> PlaybackClip {
        PlaybackClip {
            blob: BlobHash::of(b"sound"),
            file: self.file.clone(),
            start,
            end,
            in_point,
        }
    }

    /// All of the sound, and no picture.
    fn plan(&self) -> PlaybackPlan {
        let end = Rational::whole(1);
        PlaybackPlan {
            frame_rate: Rational::whole(24),
            format: Format::new(64, 48).unwrap(),
            clips: Vec::new(),
            sounds: vec![self.clip(Rational::ZERO, end, Rational::ZERO)],
            start: Rational::ZERO,
            range: None,
            looping: false,
            paused: true,
            source_end: end,
        }
    }

    fn play(&self, plan: PlaybackPlan) -> (Arc<dyn PlaybackSession>, Receiver<Told>) {
        let (teller, told) = mpsc::channel();
        let teller = Arc::new(Teller(Mutex::new(teller)));
        let session = self.player.start(plan, teller).unwrap();
        session.resume().unwrap();
        (session, told)
    }

    /// Plays the next `count` samples, and gives them back.
    fn hear(&self, count: usize) -> Vec<f32> {
        self.device.play(count);
        self.device.take_played()
    }

    /// Waits until the frame that starts at the `index`th sample shows.
    fn wait_frame(&self, index: i64) {
        wait("the frame", || {
            *self.screen.0.lock().unwrap() == Some(at(index))
        });
    }
}

fn write(file: &Path, samples: &[f32]) {
    let mut sink = Writer::new()
        .create_sound(file, SoundFormat::PROJECT)
        .unwrap();
    sink.write(samples).unwrap();
    sink.finish().unwrap();
}

fn wait(what: &str, mut is_done: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !is_done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The next thing that is told and isn't a position.
fn next(told: &Receiver<Told>) -> Told {
    loop {
        match told.recv_timeout(TIMEOUT).expect("something is told") {
            Told::Position(..) => {}
            told => return told,
        }
    }
}

/// So that a wrong sample is told by its number, not by all of them.
fn assert_heard(heard: &[f32], expected: &[f32]) {
    assert_eq!(heard.len(), expected.len());
    let wrong = heard.iter().zip(expected).position(|(a, b)| a != b);
    let wrong = wrong.map(|index| (index / 2, heard[index], expected[index]));
    assert_eq!(wrong, None, "sample, heard, expected");
}

#[test]
fn every_sample_is_heard_once_and_the_picture_follows() {
    let bench = Bench::new();
    let (_session, told) = bench.play(bench.plan());

    let mut heard = Vec::new();
    for frame in 1..24 {
        heard.extend(bench.hear(1999));
        // It isn't due before its first sample.
        assert_ne!(*bench.screen.0.lock().unwrap(), Some(at(frame * 2000)));
        heard.extend(bench.hear(1));
        bench.wait_frame(frame * 2000);
    }
    heard.extend(bench.hear(2000));

    assert_heard(&heard, &samples(0..48_000));
    assert_eq!(next(&told), Told::Sound(PlaybackSound::Heard));
    assert_eq!(next(&told), Told::Stopped(PlaybackStopReason::Ended));
    assert!(!bench.device.is_open());
}

#[test]
fn a_pause_neither_repeats_nor_drops_a_sample() {
    let bench = Bench::new();
    let (session, _told) = bench.play(bench.plan());
    let mut heard = Vec::new();

    for part in [1, 999, 2345, 7] {
        heard.extend(bench.hear(part));
        let paused = session.pause().unwrap();
        let exact = at(heard.len() as i64 / 2);
        let off = exact.checked_sub(paused).unwrap();
        assert!(Rational::ZERO <= off && off < Rational::new(1, 1_000_000).unwrap());
        assert_eq!(bench.device.ask(500), 0, "nothing is heard of a pause");
        session.resume().unwrap();
    }
    heard.extend(bench.hear(100));

    assert_heard(&heard, &samples(0..3452));
    assert_eq!(bench.device.opened(), 1);
}

#[test]
fn a_seek_goes_on_from_the_sample_it_names_and_is_silent_while_paused() {
    let bench = Bench::new();
    let (session, _told) = bench.play(bench.plan());

    assert_heard(&bench.hear(1000), &samples(0..1000));
    session.seek(at(24_001)).unwrap();
    assert_heard(&bench.hear(1000), &samples(24_001..25_001));
    session.seek(at(10)).unwrap();
    assert_heard(&bench.hear(10), &samples(10..20));

    session.pause().unwrap();
    for index in [30_000, 5, 40_000] {
        session.seek(at(index)).unwrap();
        assert_eq!(bench.device.ask(500), 0, "scrubbing is silent");
    }
    session.resume().unwrap();
    assert_heard(&bench.hear(1000), &samples(40_000..41_000));
}

/// Its length is no whole number of samples, so that some passes have one more
/// than others, and none is lost over time.
#[test]
fn a_loop_goes_round_without_a_gap() {
    let bench = Bench::new();
    let start = at(4800);
    let length = Rational::new(1, 70).unwrap();
    let range = TimeRange {
        start,
        end: start.checked_add(length).unwrap(),
    };
    let plan = PlaybackPlan {
        range: Some(range),
        looping: true,
        start,
        ..bench.plan()
    };
    let (_session, _told) = bench.play(plan);

    let heard = bench.hear(48_000);

    // 685.71 samples each.
    let ends = (0..=70).map(|pass: usize| (pass * 48_000).div_ceil(70));
    let ends = Vec::from_iter(ends);
    let passes = ends.windows(2).map(|pass| pass[1] - pass[0]);
    let expected = passes.flat_map(|count| samples(4800..4800 + count));
    assert_heard(&heard, &Vec::from_iter(expected));
}

#[test]
fn nothing_after_a_range_is_heard() {
    let bench = Bench::new();
    let plan = PlaybackPlan {
        range: Some(TimeRange {
            start: at(100),
            end: at(4100),
        }),
        start: at(100),
        ..bench.plan()
    };
    let (_session, told) = bench.play(plan);

    let heard = bench.hear(4000);

    assert_heard(&heard, &samples(100..4100));
    assert_eq!(next(&told), Told::Sound(PlaybackSound::Heard));
    assert_eq!(next(&told), Told::Stopped(PlaybackStopReason::Ended));
}

#[test]
fn playback_goes_on_when_the_device_goes_away_and_comes_back() {
    let bench = Bench::new();
    let (_session, told) = bench.play(bench.plan());
    assert_heard(&bench.hear(4000), &samples(0..4000));
    bench.wait_frame(4000);
    assert_eq!(next(&told), Told::Sound(PlaybackSound::Heard));

    bench.device.unplug();

    let is_silent = |told: Told| match told {
        Told::Sound(PlaybackSound::Silent { reason }) => {
            matches!(reason, SilentReason::NoOutput { .. })
        }
        _ => false,
    };
    assert!(is_silent(next(&told)));
    // By the other clock now, from where the sound was.
    bench.clock.advance(Duration::from_millis(42));
    bench.wait_frame(6000);

    bench.device.plug_in();

    wait("the sound to come back", || {
        // A real clock goes on, and with it playback looks around.
        bench.clock.wake();
        told.try_iter()
            .any(|told| told == Told::Sound(PlaybackSound::Heard))
    });
    // 4000 samples, and 42 ms of silence.
    assert_heard(&bench.hear(1000), &samples(6016..7016));
}

#[test]
fn sounds_that_overlap_add_up_and_what_is_over_full_scale_is_told() {
    let bench = Bench::new();
    let mut plan = bench.plan();
    // The second is 40,000 samples ahead of the first.
    let second = bench.clip(at(3000), at(6000), at(43_000));
    plan.sounds.push(second);
    let (_session, told) = bench.play(plan);

    bench.player.set_volume(ListeningVolume::new(50).unwrap());
    let heard = bench.hear(24_000);

    let expected = (0..24_000).flat_map(|index| {
        let own = sample(index);
        let other = match index {
            3000..6000 => sample(index + 40_000),
            _ => [0.0; 2],
        };
        // The cube of a half.
        [0, 1].map(|channel| (own[channel] + other[channel]) * 0.125)
    });
    assert_heard(&heard, &Vec::from_iter(expected));

    // The first position is at the start, and the next a quarter of a second
    // later at least.
    let levels = std::iter::from_fn(|| told.recv_timeout(TIMEOUT).ok())
        .filter_map(|told| match told {
            Told::Position(_, levels) => levels,
            _ => None,
        })
        .find(|levels| levels[0].peak > 0.0);
    let levels = levels.expect("the levels of what is heard");
    let sum = sample(5999)[0] + sample(45_999)[0];
    assert!(sum < 1.0);
    let peak = sample(23_999)[0].max(sum);
    for level in levels {
        assert_eq!((level.peak, level.is_over), (peak, false));
    }
}

#[test]
fn a_level_over_full_scale_says_so() {
    let bench = Bench::new();
    write(&bench.file, &[1.5, -0.5].repeat(48_000));
    let (_session, told) = bench.play(bench.plan());

    let heard = bench.hear(24_000);

    assert_heard(&heard, &[1.5, -0.5].repeat(24_000));
    let is_loud = |told: Told| match told {
        Told::Position(_, Some(levels)) if levels[0].peak > 0.0 => Some(levels),
        _ => None,
    };
    let levels = std::iter::from_fn(|| told.recv_timeout(TIMEOUT).ok()).find_map(is_loud);
    assert_eq!(levels, Some([SoundLevel::of(1.5), SoundLevel::of(0.5)]));
    assert!(levels.is_some_and(|[left, right]| left.is_over && !right.is_over));
}

#[test]
fn a_new_plan_is_heard_from_the_next_sample_on() {
    let bench = Bench::new();
    let (session, _told) = bench.play(bench.plan());
    let mut heard = bench.hear(1000);

    // Only what is seen changes.
    let mut plan = bench.plan();
    plan.format = Format::new(48, 64).unwrap();
    session.update_plan(plan).unwrap();
    heard.extend(bench.hear(1000));
    assert_heard(&heard, &samples(0..2000));

    // It starts 5000 samples into the media now.
    let mut plan = bench.plan();
    plan.sounds = vec![bench.clip(Rational::ZERO, Rational::whole(1), at(5000))];
    session.update_plan(plan).unwrap();
    assert_heard(&bench.hear(1000), &samples(7000..8000));

    // Without a sound there is no use for the device.
    let mut plan = bench.plan();
    plan.sounds.clear();
    session.update_plan(plan).unwrap();
    assert!(!bench.device.is_open());
    bench.clock.advance(Duration::from_millis(100));
    bench.wait_frame(6000);
}

/// A device at another rate takes as long for a second as any.
#[test]
fn a_device_at_its_own_rate_plays_at_the_same_speed() {
    let bench = Bench::on(ManualDevice::at(44_100));
    let (_session, told) = bench.play(bench.plan());

    let heard = bench.hear(22_050);
    bench.wait_frame(24_000);

    // Away from the start, where the sound sets in at once, it goes up as
    // evenly as before.
    for index in 100..22_050 {
        let expected = (index as f32 * 48_000.0 / 44_100.0 + 1.0) / 65_536.0;
        let off = (heard[2 * index] - expected).abs();
        assert!(off < 1e-4, "{off} off at {index}");
    }
    bench.hear(22_050);
    assert_eq!(next(&told), Told::Sound(PlaybackSound::Heard));
    assert_eq!(next(&told), Told::Stopped(PlaybackStopReason::Ended));
}

#[test]
fn media_that_cannot_be_read_ends_playback() {
    let bench = Bench::new();
    std::fs::remove_file(&bench.file).unwrap();
    let (_session, told) = bench.play(bench.plan());

    assert_eq!(next(&told), Told::Sound(PlaybackSound::Heard));
    let Told::Stopped(PlaybackStopReason::Failed { reason }) = next(&told) else {
        panic!("expected it to fail");
    };
    assert!(!reason.is_empty());
}
