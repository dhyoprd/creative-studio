//! The `MediaWriter` contract suite (ADR-0015): what every writer must do,
//! checked through the core traits alone. Whatever a writer writes, the
//! reader reads back: losslessly for FFV1 and stills, closely for AV1 and VP9.

use std::path::{Path, PathBuf};

use studio_core::{
    ColorMeta, ColorRange, Frame, FrameRequest, ImageSpec, MediaError, MediaReader, MediaSpec,
    MediaWriter, PixelFormat, Rational, VideoCodec, VideoEncoding, YuvMatrix,
};
use studio_media::{Decoding, Reader, Writer};

const WIDTH: u32 = 64;
const HEIGHT: u32 = 48;
const FRAMES: u64 = 10;

fn rate() -> Rational {
    Rational::whole(24)
}

fn color(format: PixelFormat) -> ColorMeta {
    match format {
        PixelFormat::Nv12 | PixelFormat::P010 => ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Limited,
        },
        PixelFormat::Rgba8 | PixelFormat::Rgb8 => ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        },
    }
}

fn encoding(codec: VideoCodec, format: PixelFormat) -> VideoEncoding {
    VideoEncoding {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: rate(),
        format,
        color: color(format),
    }
}

fn start(index: u64) -> Rational {
    rate()
        .recip()
        .unwrap()
        .checked_mul(Rational::whole(index as i64))
        .unwrap()
}

/// Frame `index`: busy, different in every frame and every sample, and
/// within limited range for NV12 so nothing clips.
fn frame(format: PixelFormat, index: u64) -> Frame {
    let len = format.frame_len(WIDTH, HEIGHT);
    let mut state = 0x9e37_79b9_7f4a_7c15_u64 ^ index.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let data = (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let byte = (state >> 32) as u8;
            match format {
                PixelFormat::Nv12 | PixelFormat::P010 => 16 + byte % 220,
                PixelFormat::Rgba8 | PixelFormat::Rgb8 => byte,
            }
        })
        .collect();
    Frame {
        pts: start(index),
        width: WIDTH,
        height: HEIGHT,
        format,
        color: color(format),
        data,
    }
}

/// A smooth frame that lossy codecs keep close: a gradient moving with `index`.
fn smooth(index: u64) -> Frame {
    let mut data = Vec::with_capacity(PixelFormat::Nv12.frame_len(WIDTH, HEIGHT));
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            data.push((32 + (x * 2 + y + index as u32 * 4) % 160) as u8);
        }
    }
    data.resize(PixelFormat::Nv12.frame_len(WIDTH, HEIGHT), 128);
    Frame {
        data,
        ..frame(PixelFormat::Nv12, index)
    }
}

fn write(file: &Path, encoding: &VideoEncoding, frames: impl IntoIterator<Item = Frame>) {
    let mut sink = Writer::new().create(file, encoding).expect("create");
    for frame in frames {
        sink.write_frame(&frame).expect("write frame");
    }
    sink.finish().expect("finish");
}

fn read_all(file: &Path, format: PixelFormat) -> (MediaSpec, Vec<Frame>) {
    let reader = Reader::new(Decoding::Software);
    let mut stream = reader
        .open(file, FrameRequest::new(format))
        .expect("open what the writer wrote");
    let mut frames = Vec::new();
    while let Some(frame) = stream.next_frame().expect("decode") {
        frames.push(frame);
    }
    (stream.spec().clone(), frames)
}

fn temp(name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(name);
    (dir, file)
}

fn video_spec(spec: &MediaSpec) -> &studio_core::VideoSpec {
    match spec {
        MediaSpec::Video(video) => video,
        other => panic!("expected video, got {other:?}"),
    }
}

#[test]
fn ffv1_round_trips_frames_bit_for_bit_in_every_layout() {
    for format in [PixelFormat::Nv12, PixelFormat::Rgb8, PixelFormat::Rgba8] {
        let (_dir, file) = temp("lossless.mkv");
        let written: Vec<Frame> = (0..FRAMES).map(|i| frame(format, i)).collect();

        write(&file, &encoding(VideoCodec::Ffv1, format), written.clone());
        let (spec, read) = read_all(&file, format);

        let video = video_spec(&spec);
        assert_eq!(video.codec, "ffv1");
        assert_eq!((video.width, video.height), (WIDTH, HEIGHT));
        assert_eq!(video.frame_rate, rate());
        assert_eq!(video.frames, FRAMES);
        assert_eq!(video.duration, start(FRAMES));
        assert_eq!(read.len(), written.len(), "{format:?}");
        for (index, (read, written)) in read.iter().zip(&written).enumerate() {
            if format == PixelFormat::Nv12 {
                assert_eq!(read.color, written.color, "frame {index}");
            }
            assert!(
                read.data == written.data,
                "{format:?} frame {index} differs after the round trip"
            );
        }
    }
}

#[test]
fn each_frame_is_found_again_at_its_exact_time() {
    let (_dir, file) = temp("seek.mkv");
    let format = PixelFormat::Nv12;
    write(
        &file,
        &encoding(VideoCodec::Ffv1, format),
        (0..FRAMES).map(|i| frame(format, i)),
    );
    let mut stream = Reader::new(Decoding::Software)
        .open(&file, FrameRequest::new(format))
        .unwrap();

    for index in [7, 2, 9, 0] {
        stream.seek(start(index)).unwrap();
        let found = stream.next_frame().unwrap().expect("a frame");
        assert!(found.data == frame(format, index).data, "frame {index}");
    }
}

#[test]
fn the_same_frames_write_byte_identical_ffv1_files() {
    let (dir, first) = temp("first.mkv");
    let second = dir.path().join("second.mkv");
    let format = PixelFormat::Nv12;
    for file in [&first, &second] {
        write(
            file,
            &encoding(VideoCodec::Ffv1, format),
            (0..FRAMES).map(|i| frame(format, i)),
        );
    }

    assert!(std::fs::read(&first).unwrap() == std::fs::read(&second).unwrap());
}

/// An Export of a range can be any number of frames long, and WebM keeps
/// times only to the millisecond.
#[test]
fn a_webm_lasts_exactly_its_frames_however_many_there_are() {
    for count in 1..=30 {
        let (_dir, file) = temp("length.webm");
        let encoding = encoding(VideoCodec::Vp9, PixelFormat::Nv12);

        write(&file, &encoding, (0..count).map(smooth));

        let spec = Reader::new(Decoding::Software).probe(&file).unwrap();
        assert_eq!(video_spec(&spec).duration, start(count), "{count} frames");
    }
}

#[test]
fn av1_and_vp9_write_webm_that_decodes_close_to_the_frames() {
    for (codec, name) in [(VideoCodec::Av1, "av1"), (VideoCodec::Vp9, "vp9")] {
        let (_dir, file) = temp("lossy.webm");
        let written: Vec<Frame> = (0..FRAMES).map(smooth).collect();

        write(&file, &encoding(codec, PixelFormat::Nv12), written.clone());
        let (spec, read) = read_all(&file, PixelFormat::Nv12);

        let video = video_spec(&spec);
        assert_eq!(video.codec, name);
        assert_eq!((video.width, video.height), (WIDTH, HEIGHT));
        assert_eq!(video.frame_rate, rate());
        assert_eq!(video.frames, FRAMES);
        assert_eq!(read.len(), written.len(), "{name}");
        let luma = (WIDTH * HEIGHT) as usize;
        for (index, (read, written)) in read.iter().zip(&written).enumerate() {
            let error: u64 = read.data[..luma]
                .iter()
                .zip(&written.data[..luma])
                .map(|(a, b)| u64::from(a.abs_diff(*b)))
                .sum();
            let mean = error as f64 / luma as f64;
            assert!(mean < 6.0, "{name} frame {index}: mean luma error {mean}");
        }
    }
}

#[test]
fn rgb_frames_encode_to_av1_and_vp9_too() {
    for codec in [VideoCodec::Av1, VideoCodec::Vp9] {
        let (_dir, file) = temp("rgb.webm");
        let format = PixelFormat::Rgba8;

        write(
            &file,
            &encoding(codec, format),
            (0..3).map(|i| frame(format, i)),
        );

        assert_eq!(read_all(&file, format).1.len(), 3, "{codec:?}");
    }
}

#[test]
fn a_frame_unlike_the_encoding_is_refused() {
    let (_dir, file) = temp("refused.mkv");
    let format = PixelFormat::Nv12;
    let mut sink = Writer::new()
        .create(&file, &encoding(VideoCodec::Ffv1, format))
        .unwrap();
    let wrong_size = Frame {
        width: WIDTH / 2,
        data: vec![16; format.frame_len(WIDTH / 2, HEIGHT)],
        ..frame(format, 0)
    };
    let wrong_layout = frame(PixelFormat::Rgba8, 0);
    let wrong_time = frame(format, 1);
    let short = Frame {
        data: vec![16; 10],
        ..frame(format, 0)
    };

    for refused in [wrong_size, wrong_layout, wrong_time, short] {
        assert!(
            matches!(
                sink.write_frame(&refused),
                Err(MediaError::InvalidRequest { .. })
            ),
            "{refused:?} was accepted"
        );
    }
    sink.write_frame(&frame(format, 0))
        .expect("the right frame");
    sink.finish().unwrap();
}

#[test]
fn an_unfinished_file_is_removed_when_its_sink_is_dropped() {
    let (_dir, file) = temp("dropped.mkv");
    let format = PixelFormat::Nv12;
    let mut sink = Writer::new()
        .create(&file, &encoding(VideoCodec::Ffv1, format))
        .unwrap();
    sink.write_frame(&frame(format, 0)).unwrap();

    drop(sink);

    assert!(!file.exists());
}

#[test]
fn a_zero_size_or_rate_is_refused() {
    let (_dir, file) = temp("bad.mkv");
    let format = PixelFormat::Nv12;
    for bad in [
        VideoEncoding {
            width: 0,
            ..encoding(VideoCodec::Ffv1, format)
        },
        VideoEncoding {
            frame_rate: Rational::ZERO,
            ..encoding(VideoCodec::Ffv1, format)
        },
    ] {
        assert!(matches!(
            Writer::new().create(&file, &bad),
            Err(MediaError::InvalidRequest { .. })
        ));
    }
}

#[test]
fn ten_bit_p010_frames_are_unsupported_until_media_encodes_them() {
    let (_dir, file) = temp("p010.mkv");
    let p010 = encoding(VideoCodec::Ffv1, PixelFormat::P010);
    assert!(matches!(
        Writer::new().create(&file, &p010),
        Err(MediaError::Unsupported { .. })
    ));
}

#[test]
fn a_still_round_trips_bit_for_bit_in_every_rgb_layout() {
    for format in [PixelFormat::Rgb8, PixelFormat::Rgba8] {
        let (_dir, file) = temp("still.png");
        let written = frame(format, 0);

        Writer::new()
            .write_still(&file, &written)
            .expect("write still");
        let (spec, read) = read_all(&file, format);

        assert_eq!(
            spec,
            MediaSpec::Image(ImageSpec {
                width: WIDTH,
                height: HEIGHT,
                codec: "png".to_owned(),
            })
        );
        let [read] = read.try_into().expect("one frame");
        assert!(
            read.data == written.data,
            "{format:?} differs after the round trip"
        );
        assert_eq!(read.pts, Rational::ZERO);
    }
}

/// Assets are kept by their content, so the same still must be one Asset.
#[test]
fn the_same_still_writes_byte_identical_files_whatever_was_there() {
    let (dir, first) = temp("first.png");
    let second = dir.path().join("second.png");
    std::fs::write(&second, vec![7; 100_000]).unwrap();
    // A still has no time, so when its Frame starts changes nothing.
    let later = Frame {
        pts: start(3),
        ..frame(PixelFormat::Rgb8, 0)
    };

    Writer::new()
        .write_still(&first, &frame(PixelFormat::Rgb8, 0))
        .unwrap();
    Writer::new().write_still(&second, &later).unwrap();

    assert!(std::fs::read(&first).unwrap() == std::fs::read(&second).unwrap());
}

#[test]
fn a_still_it_cannot_keep_exactly_is_refused_and_leaves_no_file() {
    let (dir, file) = temp("refused.png");
    let writer = Writer::new();
    for yuv in [PixelFormat::Nv12, PixelFormat::P010] {
        assert!(matches!(
            writer.write_still(&file, &frame(yuv, 0)),
            Err(MediaError::Unsupported { .. })
        ));
    }
    let short = Frame {
        data: vec![0; 10],
        ..frame(PixelFormat::Rgb8, 0)
    };
    let empty = Frame {
        width: 0,
        data: Vec::new(),
        ..frame(PixelFormat::Rgb8, 0)
    };
    for bad in [short, empty] {
        assert!(matches!(
            writer.write_still(&file, &bad),
            Err(MediaError::InvalidRequest { .. })
        ));
    }
    assert!(!file.exists());
    let nowhere = dir.path().join("no such folder").join("still.png");
    assert!(matches!(
        writer.write_still(&nowhere, &frame(PixelFormat::Rgb8, 0)),
        Err(MediaError::Encode { .. })
    ));
}
