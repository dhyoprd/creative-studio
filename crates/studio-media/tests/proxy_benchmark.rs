//! Ticket #84 benchmark (not a CI gate): proxy build and proxy decode
//! throughput for the two playback targets.
//!
//! Run in release on the target machine:
//! `cargo test --release -p studio-media --test proxy_benchmark -- --ignored --nocapture`

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use studio_core::{
    BlobHash, ColorMeta, ColorRange, Frame, FrameRequest, FrameStream, MediaReader, MediaWriter,
    PixelFormat, Rational, VideoCodec, VideoEncoding, YuvMatrix,
};
use studio_media::{Decoding, Reader, Writer};

const FPS: u32 = 24;
const FRAMES: u64 = 24;
const REPEATS: u64 = 5;

fn rate() -> Rational {
    Rational::new(i64::from(FPS), 1).expect("non-zero denominator")
}

fn frame_time(index: u64) -> Rational {
    rate()
        .recip()
        .expect("positive frame rate")
        .checked_mul(Rational::whole(index as i64))
        .expect("frame time in range")
}

fn synthetic_nv12(width: u32, height: u32, index: u64) -> Frame {
    let mut data = Vec::with_capacity(PixelFormat::Nv12.frame_len(width, height));
    for y in 0..height {
        for x in 0..width {
            data.push((16 + ((u64::from(x) * 5 + u64::from(y) * 3 + index * 7) % 219)) as u8);
        }
    }
    for y in 0..height.div_ceil(2) {
        for x in 0..width.div_ceil(2) {
            data.push((64 + ((u64::from(x) * 3 + u64::from(y) + index * 2) % 128)) as u8);
            data.push((64 + ((u64::from(x) + u64::from(y) * 5 + index * 3) % 128)) as u8);
        }
    }
    Frame {
        pts: frame_time(index),
        width,
        height,
        format: PixelFormat::Nv12,
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Limited,
        },
        data,
    }
}

fn write_source(dir: &Path, name: &str, width: u32, height: u32) -> PathBuf {
    let path = dir.join(name);
    let encoding = VideoEncoding {
        codec: VideoCodec::Ffv1,
        width,
        height,
        frame_rate: rate(),
        format: PixelFormat::Nv12,
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Limited,
        },
    };
    let mut sink = Writer::new()
        .create(&path, &encoding)
        .expect("create source");
    for index in 0..FRAMES {
        sink.write_frame(&synthetic_nv12(width, height, index))
            .expect("write source frame");
    }
    sink.finish().expect("finish source");
    path
}

fn blob_of(path: &Path) -> BlobHash {
    BlobHash::of(&std::fs::read(path).expect("read source"))
}

fn wait_proxy(reader: &Reader, blob: &BlobHash) {
    let deadline = Instant::now() + Duration::from_secs(180);
    while !reader.proxy_ready(blob) {
        assert!(Instant::now() < deadline, "proxy never became ready");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn measure(mut streams: Vec<Box<dyn FrameStream>>, width: u32, height: u32, label: &str) {
    for stream in &mut streams {
        stream
            .frame_at(Rational::ZERO)
            .expect("warm up frame")
            .expect("one frame");
    }
    let start = Instant::now();
    let mut decoded = 0u64;
    for _ in 0..REPEATS {
        for index in 0..FRAMES {
            let time = frame_time(index);
            for stream in &mut streams {
                let frame = stream.frame_at(time).expect("decode").expect("frame");
                assert_eq!((frame.width, frame.height), (width, height));
                decoded += 1;
            }
        }
    }
    let elapsed = start.elapsed().as_secs_f64();
    let timeline_frames = (REPEATS * FRAMES) as f64;
    let timeline_fps = timeline_frames / elapsed;
    println!(
        "{label}: {decoded} decodes in {:.1} ms ({:.2} ms/frame, {:.1} timeline fps, {:.1}x of 24 fps)",
        elapsed * 1000.0,
        elapsed * 1000.0 / decoded as f64,
        timeline_fps,
        timeline_fps / f64::from(FPS),
    );
}

fn build_and_time(
    dir: &Path,
    reader: &Reader,
    name: &str,
    width: u32,
    height: u32,
) -> (PathBuf, BlobHash, Duration) {
    let source = write_source(dir, name, width, height);
    let blob = blob_of(&source);
    let start = Instant::now();
    reader.playback_missed_deadline(&source, &blob);
    wait_proxy(reader, &blob);
    let build = start.elapsed();
    println!(
        "{name} {}x{} proxy build: {:.1} ms for {FRAMES} frames ({:.1} ms/frame)",
        width,
        height,
        build.as_secs_f64() * 1000.0,
        build.as_secs_f64() * 1000.0 / FRAMES as f64,
    );
    (source, blob, build)
}

#[test]
#[ignore = "benchmark; run with cargo test --release -p studio-media --test proxy_benchmark -- --ignored --nocapture"]
fn proxy_benchmark() {
    let dir = tempfile::tempdir().expect("temporary benchmark directory");
    let reader = Reader::with_cache(Decoding::Software, dir.path().join("cache"));

    // One 4K Track: 4K source, 1080p proxy.
    let (source, blob, _) = build_and_time(dir.path(), &reader, "source-4k.mkv", 3840, 2160);
    let opened = reader
        .open_for_playback(
            &source,
            &blob,
            FrameRequest::new(PixelFormat::Nv12),
            (3840, 2160),
        )
        .expect("open 4K playback stream");
    assert!(opened.proxy, "expected the ready 1080p proxy");
    measure(
        vec![opened.stream],
        1920,
        1080,
        "1x 4K Track (1080p proxy decode)",
    );

    // Three 1080p Tracks: 1080p sources, 960x540 proxies.
    let (source, blob, _) = build_and_time(dir.path(), &reader, "source-1080.mkv", 1920, 1080);
    let streams = (0..3)
        .map(|_| {
            let opened = reader
                .open_for_playback(
                    &source,
                    &blob,
                    FrameRequest::new(PixelFormat::Nv12),
                    (1920, 1080),
                )
                .expect("open 1080p playback stream");
            assert!(opened.proxy, "expected the ready 960x540 proxy");
            opened.stream
        })
        .collect();
    measure(
        streams,
        960,
        540,
        "3x 1080p Tracks (3x 960x540 proxy decode)",
    );
}
