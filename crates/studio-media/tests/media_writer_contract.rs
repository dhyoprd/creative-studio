//! The `MediaWriter` contract suite (ADR-0015): what every writer must do,
//! checked through the core traits alone. Whatever a writer writes, the
//! reader reads back: losslessly for FFV1 and stills, closely for AV1 and VP9.

use std::path::{Path, PathBuf};

use studio_core::{
    ColorMeta, ColorRange, Frame, FrameRequest, ImageSpec, MediaError, MediaReader, MediaSpec,
    MediaWriter, PixelFormat, Rational, SampleDepth, SoundFormat, SoundLayout, VideoCodec,
    VideoEncoding, VideoSound, YuvMatrix,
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
        PixelFormat::Rgba8 | PixelFormat::Rgb8 | PixelFormat::RgbaF32 | PixelFormat::Gray8 => {
            ColorMeta {
                matrix: YuvMatrix::Bt709,
                range: ColorRange::Full,
            }
        }
    }
}

/// The layouts that lossless video keeps exactly.
const KEPT: [PixelFormat; 4] = [
    PixelFormat::Nv12,
    PixelFormat::Rgb8,
    PixelFormat::Rgba8,
    PixelFormat::Gray8,
];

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
    sized(format, index, (WIDTH, HEIGHT))
}

/// Frame `index` of a video of any size.
fn sized(format: PixelFormat, index: u64, (width, height): (u32, u32)) -> Frame {
    let len = format.frame_len(width, height);
    let mut state = 0x9e37_79b9_7f4a_7c15_u64 ^ index.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let data = (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let byte = (state >> 32) as u8;
            match format {
                PixelFormat::Nv12 | PixelFormat::P010 => 16 + byte % 220,
                PixelFormat::Rgba8
                | PixelFormat::Rgb8
                | PixelFormat::RgbaF32
                | PixelFormat::Gray8 => byte,
            }
        })
        .collect();
    Frame {
        pts: start(index),
        width,
        height,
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
    for format in KEPT {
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
    for (codec, name, most) in [
        (VideoCodec::Av1, "av1", 6.0),
        (VideoCodec::Vp9, "vp9", 6.0),
        (VideoCodec::Vp9Fine, "vp9", 1.5),
    ] {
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
            assert!(
                mean < most,
                "{codec:?} frame {index}: mean luma error {mean}"
            );
        }
    }
}

#[test]
fn rgb_frames_encode_to_av1_and_vp9_too() {
    for codec in [VideoCodec::Av1, VideoCodec::Vp9, VideoCodec::Vp9Fine] {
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
fn frames_of_ten_bits_or_in_linear_light_are_not_encoded() {
    let (_dir, file) = temp("refused.mkv");
    for format in [PixelFormat::P010, PixelFormat::RgbaF32] {
        assert!(matches!(
            Writer::new().create(&file, &encoding(VideoCodec::Ffv1, format)),
            Err(MediaError::Unsupported { .. })
        ));
    }
}

#[test]
fn a_still_round_trips_bit_for_bit_in_every_layout_it_takes() {
    for format in [PixelFormat::Rgb8, PixelFormat::Rgba8, PixelFormat::Gray8] {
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
    for other in [PixelFormat::Nv12, PixelFormat::P010, PixelFormat::RgbaF32] {
        assert!(matches!(
            writer.write_still(&file, &frame(other, 0)),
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

/// `frame(index)`, starting at `pts`.
fn frame_at(format: PixelFormat, index: usize, pts: Rational) -> Frame {
    Frame {
        pts,
        ..frame(format, index as u64)
    }
}

/// Writes one frame at each of `times`, the last until `end`, and checks that
/// a reader finds each at the time it was written for and just before the
/// next one.
fn check_times(codec: VideoCodec, times: &[Rational], end: Rational, frame_rate: Rational) {
    let format = PixelFormat::Nv12;
    let (_dir, file) = temp("timed.mkv");
    let encoding = VideoEncoding {
        frame_rate,
        ..encoding(codec, format)
    };
    let mut sink = Writer::new().create_timed(&file, &encoding, end).unwrap();
    for (index, &pts) in times.iter().enumerate() {
        sink.write_frame(&frame_at(format, index, pts)).unwrap();
    }
    sink.finish().unwrap();

    let (spec, read) = read_all(&file, format);
    let video = video_spec(&spec);
    let half = Rational::new(1, 2000).unwrap();
    let near = |a: Rational, b: Rational| {
        let apart = a.checked_sub(b).unwrap();
        apart <= half && Rational::ZERO.checked_sub(half).unwrap() <= apart
    };
    assert_eq!(video.frames, times.len() as u64);
    assert_eq!(read.len(), times.len());
    assert!(near(video.duration, end), "{} for {end}", video.duration);
    for (index, (read, &pts)) in read.iter().zip(times).enumerate() {
        assert!(near(read.pts, pts), "frame {index}: {} for {pts}", read.pts);
    }
    for pair in read.windows(2) {
        assert!(pair[0].pts < pair[1].pts, "two frames at {}", pair[0].pts);
    }

    let mut stream = Reader::new(Decoding::Software)
        .open(&file, FrameRequest::new(format))
        .unwrap();
    for (index, &pts) in times.iter().enumerate().rev() {
        stream.seek(pts).unwrap();
        let found = stream.next_frame().unwrap().expect("a frame");
        assert_eq!(found.pts, read[index].pts, "frame {index} at {pts}");
        assert!(found.data == read[index].data, "frame {index} at {pts}");
        // It shows until the next one starts, give or take the rounding.
        let next = times.get(index + 1).copied().unwrap_or(end);
        let late = next
            .checked_sub(Rational::new(11, 10_000).unwrap())
            .unwrap();
        let shown = stream.frame_at(late).unwrap().expect("a frame");
        assert_eq!(shown.pts, read[index].pts, "frame {index} at {late}");
    }
}

/// Phones and screen recorders write these: 30 a second in 90 000ths, with
/// frames left out and others off the beat.
#[test]
fn a_variable_rate_video_keeps_when_each_frame_starts() {
    let ticks = [
        0, 3000, 6003, 21_000, 23_999, 36_000, 37_111, 90_007, 93_000,
    ];
    let at = |ticks: i64| Rational::new(ticks, 90_000).unwrap();
    let times = ticks.map(at);

    for codec in [VideoCodec::Ffv1, VideoCodec::Vp9, VideoCodec::Av1] {
        check_times(codec, &times, at(120_000), Rational::new(27, 4).unwrap());
    }
}

#[test]
fn fast_videos_keep_when_each_frame_starts() {
    for (num, den) in [(120, 1), (240, 1), (240_000, 1001)] {
        let rate = Rational::new(num, den).unwrap();
        let at = |index: i64| Rational::new(index * i64::from(den), num as u32).unwrap();
        let times: Vec<_> = (0..150).map(at).collect();

        check_times(VideoCodec::Ffv1, &times, at(150), rate);
    }
}

/// The depth map of an ordinary video must say the same of itself as the
/// video does.
#[test]
fn a_constant_rate_reads_the_same_whichever_way_it_was_written() {
    for (num, den) in [(24, 1), (30_000, 1001), (240, 1)] {
        let encoding = VideoEncoding {
            frame_rate: Rational::new(num, den).unwrap(),
            ..encoding(VideoCodec::Ffv1, PixelFormat::Nv12)
        };
        let at = |index: i64| Rational::new(index * i64::from(den), num as u32).unwrap();
        let frames = || (0..50).map(|i| frame_at(encoding.format, i, at(i as i64)));
        let (dir, constant) = temp("constant.mkv");
        let timed = dir.path().join("timed.mkv");
        write(&constant, &encoding, frames());
        let mut sink = Writer::new()
            .create_timed(&timed, &encoding, at(50))
            .unwrap();
        for frame in frames() {
            sink.write_frame(&frame).unwrap();
        }
        sink.finish().unwrap();

        let (constant, timed) = (
            read_all(&constant, encoding.format),
            read_all(&timed, encoding.format),
        );
        assert!(constant.0 == timed.0, "{:?}, {:?}", constant.0, timed.0);
        assert!(constant.1 == timed.1, "the frames at {num}/{den} differ");
    }
}

#[test]
fn frames_less_than_a_millisecond_apart_never_share_a_time() {
    let format = PixelFormat::Nv12;
    let at = |micros: i64| Rational::new(micros, 1_000_000).unwrap();
    let (_dir, file) = temp("close.mkv");
    let encoding = encoding(VideoCodec::Ffv1, format);
    let mut sink = Writer::new()
        .create_timed(&file, &encoding, at(100_000))
        .unwrap();
    // A recorder's glitch, and then the beat goes on.
    let given = [0, 40_000, 40_200, 80_000, 80_000];
    for (index, micros) in given.into_iter().enumerate() {
        sink.write_frame(&frame_at(format, index, at(micros)))
            .unwrap();
    }
    sink.finish().unwrap();

    let starts: Vec<_> = read_all(&file, format).1.iter().map(|f| f.pts).collect();
    assert_eq!(starts, [0, 40_000, 41_000, 80_000, 81_000].map(at));

    // Thousands a second would drift from their times, so they are refused.
    let mut sink = Writer::new()
        .create_timed(&file, &encoding, at(100_000))
        .unwrap();
    let refused = (0..20).find_map(|index| {
        let frame = frame_at(format, index, at(index as i64 * 200));
        sink.write_frame(&frame).err()
    });
    assert!(
        matches!(refused, Some(MediaError::InvalidRequest { .. })),
        "{refused:?}"
    );
}

/// Only the second of them is moved. A third would be two milliseconds late,
/// and a longer run could pass the next frame that has a time of its own.
#[test]
fn a_run_of_frames_at_one_time_is_refused_before_it_drifts() {
    let format = PixelFormat::Nv12;
    let at = |millis: i64| Rational::new(millis, 1000).unwrap();
    let (_dir, file) = temp("run.mkv");
    let mut sink = Writer::new()
        .create_timed(&file, &encoding(VideoCodec::Ffv1, format), at(100))
        .unwrap();
    let mut write = |index, millis| sink.write_frame(&frame_at(format, index, at(millis)));
    write(0, 0).unwrap();
    write(1, 40).unwrap();
    write(2, 40).unwrap();

    for index in 3..10 {
        let refused = write(index, 40);
        assert!(
            matches!(refused, Err(MediaError::InvalidRequest { .. })),
            "frame {index}: {refused:?}"
        );
    }

    // The next one of its own is where it belongs, however close it is.
    write(3, 42).unwrap();
    sink.finish().unwrap();
    let read = read_all(&file, format).1;
    let starts: Vec<_> = read.iter().map(|f| f.pts).collect();
    assert_eq!(starts, [0, 40, 41, 42].map(at));
    assert!(read[3].data == frame(format, 3).data);
}

#[test]
fn a_timed_frame_out_of_order_is_refused() {
    let format = PixelFormat::Nv12;
    let at = |millis: i64| Rational::new(millis, 1000).unwrap();
    let (_dir, file) = temp("order.mkv");
    let mut sink = Writer::new()
        .create_timed(&file, &encoding(VideoCodec::Ffv1, format), at(100))
        .unwrap();
    let mut write = |millis| sink.write_frame(&frame_at(format, 0, at(millis)));
    let refused = |written| matches!(written, Err(MediaError::InvalidRequest { .. }));

    assert!(refused(write(5)), "the first one starts at 0");
    write(0).unwrap();
    write(50).unwrap();
    for millis in [49, 20, 100, 120] {
        assert!(refused(write(millis)), "at {millis} ms");
    }
    write(99).unwrap();
}

/// Issue #151: of the sizes there, the ones that failed and the ones that
/// didn't, and every small one.
#[test]
fn ffv1_round_trips_pictures_of_any_size() {
    let named = [
        (171, 96),
        (175, 96),
        (96, 171),
        (855, 480),
        (480, 855),
        (173, 96),
        (853, 480),
        (1366, 768),
        (1919, 1079),
        (4, 1000),
        (1000, 1),
        (353, 5),
        (5, 289),
    ];
    let small = (1..=9).flat_map(|width| (1..=9).map(move |height| (width, height)));
    let around = (345..=361).map(|width| (width, 291));
    for size in small.chain(around).chain(named) {
        for format in KEPT {
            round_trips(format, size);
        }
    }
}

/// ffv1 cuts a tall picture into at least two columns, and these have no two.
#[test]
fn a_tall_picture_too_narrow_for_ffv1_is_unsupported() {
    let (_dir, file) = temp("narrow.mkv");
    for format in KEPT {
        let encoding = VideoEncoding {
            width: 1,
            height: 1000,
            ..encoding(VideoCodec::Ffv1, format)
        };

        let refused = Writer::new().create(&file, &encoding).err();

        assert!(
            matches!(refused, Some(MediaError::Unsupported { .. })),
            "{format:?}: {refused:?}"
        );
        assert!(!file.exists());
    }
}

/// The largest that failed. It has a test of its own as it takes its time.
#[test]
fn ffv1_round_trips_an_8k_picture() {
    for format in [PixelFormat::Nv12, PixelFormat::Rgb8] {
        round_trips(format, (7680, 4320));
    }
}

fn round_trips(format: PixelFormat, size: (u32, u32)) {
    let (_dir, file) = temp("sized.mkv");
    let encoding = VideoEncoding {
        width: size.0,
        height: size.1,
        ..encoding(VideoCodec::Ffv1, format)
    };
    let written = [0, 1].map(|index| sized(format, index, size));
    let what = format!("{format:?} at {size:?}");

    let mut sink = Writer::new()
        .create(&file, &encoding)
        .unwrap_or_else(|error| panic!("{what}: {error}"));
    for frame in &written {
        sink.write_frame(frame).expect(&what);
    }
    sink.finish().expect(&what);

    let (_, read) = read_all(&file, format);
    assert_eq!(read.len(), 2, "{what}");
    for (read, written) in read.iter().zip(&written) {
        assert_eq!((read.width, read.height), size);
        assert!(read.data == written.data, "{what} differs");
    }
}

fn sound_format(sample_rate: u32, layout: SoundLayout) -> SoundFormat {
    SoundFormat {
        sample_rate,
        layout,
    }
}

/// Writes `samples` in pieces that fit nothing.
fn write_sound(file: &Path, format: SoundFormat, samples: &[f32]) {
    let mut sink = Writer::new()
        .create_sound(file, format, SampleDepth::Float32)
        .unwrap();
    for piece in samples.chunks(777 * format.layout.channels()) {
        sink.write(piece).unwrap();
    }
    sink.finish().unwrap();
}

/// Tiny, huge, negative zero and far over full scale: nothing is rounded or
/// cut off.
#[test]
fn sound_is_read_back_bit_for_bit() {
    let awkward = [
        0.0,
        -0.0,
        1.0,
        -1.0,
        1.5,
        -40.0,
        1e-30,
        f32::MIN_POSITIVE,
        0.1,
    ];
    let samples: Vec<f32> = awkward.into_iter().cycle().take(20_000).collect();
    for (rate, layout) in [
        (48_000, SoundLayout::Stereo),
        (48_000, SoundLayout::Mono),
        (24_000, SoundLayout::Mono),
    ] {
        let (_dir, file) = temp("sound.wav");
        let format = sound_format(rate, layout);

        write_sound(&file, format, &samples);

        let reader = Reader::new(Decoding::Software);
        let MediaSpec::Audio(spec) = reader.probe(&file).unwrap() else {
            panic!("expected audio");
        };
        let count = samples.len() / layout.channels();
        assert_eq!(spec.codec, "pcm_f32le");
        assert_eq!(spec.sample_rate, rate);
        assert_eq!(spec.channels as usize, layout.channels());
        assert_eq!(spec.duration, Rational::new(count as i64, rate).unwrap());
        let mut read = vec![0.0; samples.len() + layout.channels()];
        let mut stream = reader.open_sound(&file, format).unwrap();
        assert_eq!(stream.read(&mut read).unwrap(), count);
        let bits = |samples: &[f32]| samples.iter().map(|s| s.to_bits()).collect::<Vec<_>>();
        assert!(bits(&read[..samples.len()]) == bits(&samples), "{format:?}");
    }
}

/// For whoever reads no float: each sample is the nearest of 65,536, and what
/// is over full scale is cut off there.
#[test]
fn sound_in_16_bits_is_read_back_to_the_nearest_step() {
    const STEP: f32 = 1.0 / 32_768.0;
    let samples = [0.0, 0.25, -0.5, 0.1, -1.0, 1.5, -40.0].repeat(3_000);
    let (_dir, file) = temp("sound.wav");
    let format = sound_format(24_000, SoundLayout::Mono);

    let mut sink = Writer::new()
        .create_sound(&file, format, SampleDepth::Int16)
        .unwrap();
    sink.write(&samples).unwrap();
    sink.finish().unwrap();

    let reader = Reader::new(Decoding::Software);
    let MediaSpec::Audio(spec) = reader.probe(&file).unwrap() else {
        panic!("expected audio");
    };
    assert_eq!(spec.codec, "pcm_s16le");
    assert_eq!((spec.sample_rate, spec.channels), (24_000, 1));
    let mut read = vec![0.0; samples.len() + 1];
    let mut stream = reader.open_sound(&file, format).unwrap();
    assert_eq!(stream.read(&mut read).unwrap(), samples.len());
    for (read, written) in read.iter().zip(&samples) {
        let nearest = written.clamp(-1.0, 1.0);
        assert!((read - nearest).abs() <= STEP, "{read} for {written}");
    }
}

#[test]
fn the_same_sound_gives_the_same_bytes() {
    let (_dir, first) = temp("first.wav");
    let (_other, second) = temp("second.wav");
    let samples: Vec<f32> = (0..9_000).map(|n| (n as f32 * 0.05).sin()).collect();

    write_sound(&first, SoundFormat::PROJECT, &samples);
    write_sound(&second, SoundFormat::PROJECT, &samples);

    assert_eq!(
        std::fs::read(first).unwrap(),
        std::fs::read(second).unwrap()
    );
}

#[test]
fn unfinished_sound_leaves_no_file() {
    let (_dir, file) = temp("sound.wav");
    let mut sink = (Writer::new())
        .create_sound(&file, SoundFormat::PROJECT, SampleDepth::Float32)
        .unwrap();
    sink.write(&[0.5; 20_000]).unwrap();

    drop(sink);

    assert!(!file.exists());
}

#[test]
fn sound_nobody_can_play_is_refused() {
    let (_dir, file) = temp("sound.wav");
    let writer = Writer::new();

    let timeless = writer.create_sound(
        &file,
        sound_format(0, SoundLayout::Mono),
        SampleDepth::Float32,
    );
    assert!(matches!(
        timeless.err(),
        Some(MediaError::InvalidRequest { .. })
    ));
    let mut sink = writer
        .create_sound(&file, SoundFormat::PROJECT, SampleDepth::Float32)
        .unwrap();
    let halved = sink.write(&[0.0; 3]);
    assert!(
        matches!(halved, Err(MediaError::InvalidRequest { .. })),
        "{halved:?}"
    );
}

/// Every step of grey there is, written from and read as one channel.
fn ramp(format: PixelFormat) -> Frame {
    let steps = 0..=u8::MAX;
    Frame {
        width: 256,
        height: 1,
        data: match format {
            PixelFormat::Gray8 => steps.collect(),
            PixelFormat::Rgb8 => steps.flat_map(|step| [step; 3]).collect(),
            // How transparent a pixel is doesn't count.
            PixelFormat::Rgba8 => steps
                .flat_map(|step| [step, step, step, 255 - step])
                .collect(),
            other => panic!("no ramp in {other:?}"),
        },
        ..frame(format, 0)
    }
}

#[test]
fn grey_reads_as_one_channel_step_for_step() {
    for format in [PixelFormat::Gray8, PixelFormat::Rgb8, PixelFormat::Rgba8] {
        let written = ramp(format);
        let (dir, video) = temp("ramp.mkv");
        let still = dir.path().join("ramp.png");
        let encoding = VideoEncoding {
            width: written.width,
            height: written.height,
            ..encoding(VideoCodec::Ffv1, format)
        };
        write(&video, &encoding, [written.clone()]);
        Writer::new().write_still(&still, &written).unwrap();

        for file in [video, still] {
            let (_, read) = read_all(&file, PixelFormat::Gray8);
            assert!(read[0].data == ramp(PixelFormat::Gray8).data, "{format:?}");
            assert_eq!(read[0].color.range, ColorRange::Full);
        }
    }
}

/// What others make of one channel.
#[test]
fn one_channel_reads_as_grey_in_the_other_layouts() {
    let (_dir, file) = temp("ramp.mkv");
    let written = ramp(PixelFormat::Gray8);
    let encoding = VideoEncoding {
        width: written.width,
        height: written.height,
        ..encoding(VideoCodec::Ffv1, PixelFormat::Gray8)
    };
    write(&file, &encoding, [written]);

    let rgb = read_all(&file, PixelFormat::Rgb8).1.remove(0);
    assert!(rgb.data == ramp(PixelFormat::Rgb8).data);
    let nv12 = read_all(&file, PixelFormat::Nv12).1.remove(0);
    let (luma, chroma) = nv12.data.split_at(256);
    assert_eq!(
        (luma[0], luma[255]),
        (16, 235),
        "video's own black and white"
    );
    assert!(chroma.iter().all(|&sample| sample == 128));
}

/// A white that video calls 235 is as white as any other, and a black is black.
#[test]
fn the_levels_of_video_read_as_the_full_range() {
    let (_dir, file) = temp("levels.mkv");
    let mut levels = frame(PixelFormat::Nv12, 0);
    levels.data.fill(128);
    let size = (WIDTH * HEIGHT) as usize;
    levels.data[..size / 2].fill(16);
    levels.data[size / 2..size].fill(235);
    write(
        &file,
        &encoding(VideoCodec::Ffv1, PixelFormat::Nv12),
        [levels],
    );

    let read = read_all(&file, PixelFormat::Gray8).1.remove(0);

    let (black, white) = read.data.split_at(size / 2);
    assert!(black.iter().all(|&light| light == 0));
    assert!(white.iter().all(|&light| light == 255));
}

/// Each sample as it was, whatever the rate and the times of the Frames.
#[test]
fn sound_beside_lossless_video_is_read_back_bit_for_bit() {
    let awkward = [0.0, -0.0, 1.0, 1.5, -40.0, 1e-30, 0.1];
    let at = |millis: i64| Rational::new(millis, 1000).unwrap();
    for (rate, layout) in [
        (48_000, SoundLayout::Stereo),
        (44_100, SoundLayout::Stereo),
        (16_000, SoundLayout::Mono),
    ] {
        let format = sound_format(rate, layout);
        let channels = layout.channels();
        // Two seconds and a bit, and no whole number of blocks.
        let count = 2 * rate as usize + 1234;
        let samples: Vec<f32> = awkward.into_iter().cycle().take(count * channels).collect();
        let encoding = encoding(VideoCodec::Ffv1, PixelFormat::Gray8);
        let (dir, constant) = temp("constant.mkv");
        let timed = dir.path().join("timed.mkv");
        let writer = Writer::new();
        let mut sink = writer
            .create_with_sound(&constant, &encoding, format)
            .unwrap();
        for index in 0..48 {
            sink.write_frame(&frame(encoding.format, index)).unwrap();
        }
        sink.write_sound(&samples).unwrap();
        sink.finish().unwrap();
        let mut sink = writer
            .create_timed_with_sound(&timed, &encoding, at(2000), format)
            .unwrap();
        for (index, millis) in [0, 41, 900, 1999].into_iter().enumerate() {
            let piece = index * samples.len() / 4 / channels * channels;
            let next = (index + 1) * samples.len() / 4 / channels * channels;
            sink.write_sound(&samples[piece..next]).unwrap();
            sink.write_frame(&frame_at(encoding.format, index, at(millis)))
                .unwrap();
        }
        sink.finish().unwrap();

        for (file, frames) in [(constant, 48), (timed, 4)] {
            let reader = Reader::new(Decoding::Software);
            let MediaSpec::Video(video) = reader.probe(&file).unwrap() else {
                panic!("expected a video");
            };
            assert_eq!((video.frames, video.duration), (frames, at(2000)));
            let Some(VideoSound::Heard(sound)) = video.sound else {
                panic!("expected sound, got {:?}", video.sound);
            };
            assert_eq!(
                (sound.sample_rate, sound.codec.as_str()),
                (rate, "pcm_f32le")
            );
            assert_eq!(sound.channels as usize, channels);
            assert_eq!(sound.duration, Rational::new(count as i64, rate).unwrap());
            let bits = |samples: &[f32]| samples.iter().map(|s| s.to_bits()).collect::<Vec<_>>();
            let mut read = vec![0.0; samples.len() + channels];
            let mut stream = reader.open_sound(&file, format).unwrap();
            assert_eq!(stream.read(&mut read).unwrap(), count);
            assert!(bits(&read[..samples.len()]) == bits(&samples), "{format:?}");
            // And from anywhere in it.
            let from = count / 2 + 77;
            stream.seek(from as u64).unwrap();
            assert_eq!(stream.read(&mut read).unwrap(), count - from);
            let rest = (count - from) * channels;
            assert!(bits(&read[..rest]) == bits(&samples[from * channels..]));
        }
    }
}

/// What the sink refuses of a video's sound, and what the writer does.
#[test]
fn sound_beside_a_picture_goes_into_webm_at_48_khz() {
    let writer = Writer::new();
    let vp9 = encoding(VideoCodec::Vp9, PixelFormat::Nv12);
    let (_dir, file) = temp("sound.webm");
    let format = |sample_rate, layout| SoundFormat {
        sample_rate,
        layout,
    };
    let refused = |encoding, sample_rate| {
        let sound = format(sample_rate, SoundLayout::Mono);
        writer.create_with_sound(&file, encoding, sound).err()
    };
    assert!(matches!(
        refused(&vp9, 44_100),
        Some(MediaError::InvalidRequest { .. })
    ));
    assert!(!file.exists());

    let mut without = writer.create(&file, &vp9).unwrap();
    let refused = without.write_sound(&[0.0; 2]);
    assert!(matches!(refused, Err(MediaError::InvalidRequest { .. })));
    drop(without);
    let stereo = format(48_000, SoundLayout::Stereo);
    let mut sink = writer.create_with_sound(&file, &vp9, stereo).unwrap();
    let refused = sink.write_sound(&[0.0; 3]);
    assert!(matches!(refused, Err(MediaError::InvalidRequest { .. })));

    // However the two take turns: here all of the sound comes first.
    let tone = (0..2 * 20_000).map(|index| 0.5 * ((index / 2) as f32 * 0.05).sin());
    sink.write_sound(&Vec::from_iter(tone)).unwrap();
    for index in 0..FRAMES {
        sink.write_frame(&smooth(index)).unwrap();
    }
    sink.finish().unwrap();

    let reader = Reader::new(Decoding::Software);
    let MediaSpec::Video(video) = reader.probe(&file).unwrap() else {
        panic!("expected a video");
    };
    assert_eq!((video.frames, video.duration), (FRAMES, start(FRAMES)));
    let Some(VideoSound::Heard(sound)) = reader.measure_sound(&file, &|| false).unwrap() else {
        panic!("expected sound");
    };
    assert_eq!((sound.codec.as_str(), sound.channels), ("opus", 2));
    assert_eq!(sound.duration, Rational::new(20_000, 48_000).unwrap());
}
