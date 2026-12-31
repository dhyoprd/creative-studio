//! M2's real-time playback target (ADR-0015), measured from decoding to the
//! composited display texture: 1 × 4K Track or 3 × 1080p Tracks at 24 fps on
//! reference hardware. Playback shows only the topmost Clip as yet, so the
//! Tracks below it cost no decoding here. It is not a CI gate, which has only
//! software adapters.
//!
//! Run in release on the machine to measure:
//! `cargo test --release -p studio-app --test playback_benchmark -- --ignored --nocapture`

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use studio_app::AppConfig;
use studio_core::{
    BlobHash, ColorMeta, ColorRange, Format, Frame, FrameStreamId, MediaWriter, PixelFormat,
    PlaybackClip, PlaybackObserver, PlaybackPlan, PlaybackSound, PlaybackStopReason, Rational,
    SoundLevel, VideoCodec, VideoEncoding, YuvMatrix,
};
use studio_media::{SystemClock, Writer};
use studio_render::TextureRegistry;

const FPS: i64 = 24;
/// How long each Clip is, in frames, and how many there are end to end.
const CLIP: i64 = 24;
const CLIPS: i64 = 8;

fn frame(index: i64) -> Rational {
    Rational::new(index, FPS as u32).unwrap()
}

/// Writes `CLIP` frames of moving detail as VP9, what Providers mostly send.
fn source(dir: &Path, name: &str, (width, height): (u32, u32)) -> PathBuf {
    let path = dir.join(name);
    let color = ColorMeta {
        matrix: YuvMatrix::Bt709,
        range: ColorRange::Limited,
    };
    let encoding = VideoEncoding {
        codec: VideoCodec::Vp9,
        width,
        height,
        frame_rate: Rational::whole(FPS),
        format: PixelFormat::Nv12,
        color,
    };
    let mut sink = Writer::new().create(&path, &encoding).unwrap();
    let still: Vec<u8> = (0..PixelFormat::Nv12.frame_len(width, height) as u32)
        .map(|at| 16 + ((at % width / 9 + at / width / 7) % 200) as u8)
        .collect();
    for index in 0..CLIP {
        let mut data = still.clone();
        data.rotate_left(index as usize * 6);
        sink.write_frame(&Frame {
            pts: frame(index),
            width,
            height,
            format: PixelFormat::Nv12,
            color,
            data,
        })
        .unwrap();
    }
    sink.finish().unwrap();
    path
}

struct Ended(Mutex<Sender<(PlaybackStopReason, u64)>>);

impl PlaybackObserver for Ended {
    fn position(&self, _: FrameStreamId, _: Rational, _: Option<[SoundLevel; 2]>) {}

    fn sound(&self, _: FrameStreamId, _: PlaybackSound) {}

    fn stopped(&self, _: FrameStreamId, reason: PlaybackStopReason, dropped_frames: u64) {
        let _ = self.0.lock().unwrap().send((reason, dropped_frames));
    }
}

/// Plays `CLIPS` Clips end to end, each on the next of `tracks` Tracks, and
/// says how many frames were dropped, the first time and when played again.
fn measure(label: &str, tracks: i64, size: (u32, u32)) {
    let dir = tempfile::tempdir().unwrap();
    let previews = Arc::new(TextureRegistry::new());
    let services = studio_app::build_services_to_play(
        &AppConfig::new(dir.path().join("cache")),
        previews,
        Arc::new(SystemClock::new()),
        None,
    )
    .unwrap();
    // A higher Track is later in the plan. The Clips under the one showing
    // run on beneath it.
    let clips: Vec<_> = (0..CLIPS)
        .map(|index| {
            let name = format!("{index}.webm");
            PlaybackClip {
                file: source(dir.path(), &name, size),
                blob: BlobHash::of(name.as_bytes()),
                start: frame(index * CLIP),
                end: frame((index + tracks).min(CLIPS) * CLIP),
                in_point: Rational::ZERO,
            }
        })
        .collect();
    let plan = PlaybackPlan {
        frame_rate: Rational::whole(FPS),
        format: Format::new(size.0, size.1).unwrap(),
        clips,
        sounds: Vec::new(),
        start: Rational::ZERO,
        range: None,
        looping: false,
        paused: true,
        source_end: frame(CLIPS * CLIP),
    };
    for pass in ["first", "again"] {
        let (ended, end) = mpsc::channel();
        let session = services
            .session_host
            .start_playback(plan.clone(), Arc::new(Ended(Mutex::new(ended))))
            .unwrap();
        session.resume().unwrap();
        let (reason, dropped) = end.recv_timeout(Duration::from_secs(120)).unwrap();
        assert_eq!(reason, PlaybackStopReason::Ended);
        println!(
            "{label}, {pass}: {dropped} of {} frames dropped",
            CLIPS * CLIP
        );
    }
}

#[test]
#[ignore = "benchmark; run with cargo test --release -p studio-app --test playback_benchmark -- --ignored --nocapture"]
fn playback_benchmark() {
    measure("3 x 1080p Tracks", 3, (1920, 1080));
    measure("1 x 4K Track", 1, (3840, 2160));
}
