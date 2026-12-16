//! The `MediaReader` contract suite (ADR-0015): what every reader must do,
//! checked through the core trait alone. Each check is a function over any
//! `&dyn MediaReader`; `contract_suite!` runs them all against one reader.
//! M2 and later readers (hardware decode, Proxies) add a line at the bottom.
//!
//! The fixtures come from `tests/fixtures/make.sh`. Every video frame is flat
//! grey with luma `16 + 7 * index`, so a check can tell which frame a reader
//! returned, even through lossy compression.

use std::path::{Path, PathBuf};

use studio_core::{
    ColorMeta, ColorRange, Frame, FrameRequest, MediaError, MediaKind, MediaReader, MediaSpec,
    PixelFormat, Rational, YuvMatrix,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn r(num: i64, den: u32) -> Rational {
    Rational::new(num, den).unwrap()
}

/// A video fixture: its file and exact timing.
#[derive(Clone, Copy)]
struct Counter {
    file: &'static str,
    codec: &'static str,
    /// Frames per second, as (num, den).
    rate: (i64, u32),
    frames: u64,
}

/// H.264 in MP4 at 30000/1001, B-frames, a keyframe every 12 frames.
const H264: Counter = Counter {
    file: "counter-h264.mp4",
    codec: "h264",
    rate: (30000, 1001),
    frames: 30,
};

/// VP9 in WebM at 24 fps, a keyframe every 8 frames, millisecond timestamps.
const VP9: Counter = Counter {
    file: "counter-vp9.webm",
    codec: "vp9",
    rate: (24, 1),
    frames: 24,
};

const COUNTERS: [Counter; 2] = [H264, VP9];

impl Counter {
    fn frame_rate(&self) -> Rational {
        r(self.rate.0, self.rate.1)
    }

    /// When frame `index` starts: exact for MP4's 1/30000 time base, and to
    /// the millisecond WebM stores.
    fn start(&self, index: u64) -> Rational {
        let exact = self
            .frame_rate()
            .recip()
            .unwrap()
            .checked_mul(Rational::whole(index as i64))
            .unwrap();
        if self.file.ends_with(".webm") {
            let ms = (exact.num() * 1000 + i64::from(exact.den()) / 2) / i64::from(exact.den());
            r(ms, 1000)
        } else {
            exact
        }
    }

    /// Exactly when frame `index` starts, from the frame rate alone.
    fn nominal(&self, index: u64) -> Rational {
        self.frame_rate()
            .recip()
            .unwrap()
            .checked_mul(Rational::whole(index as i64))
            .unwrap()
    }

    /// Halfway through frame `index`, well clear of any timestamp rounding.
    fn middle(&self, index: u64) -> Rational {
        let half_frame = self
            .frame_rate()
            .recip()
            .unwrap()
            .checked_mul(r(1, 2))
            .unwrap();
        self.nominal(index).checked_add(half_frame).unwrap()
    }
}

/// The frame index a decoded NV12 frame shows, read from its luma.
fn index_of(frame: &Frame) -> u64 {
    assert_eq!(frame.format, PixelFormat::Nv12);
    let luma = &frame.data[..(frame.width * frame.height) as usize];
    let mean = luma.iter().map(|&y| u64::from(y)).sum::<u64>() / luma.len() as u64;
    (mean.saturating_sub(16) + 3) / 7
}

fn nv12() -> FrameRequest {
    FrameRequest::new(PixelFormat::Nv12)
}

fn every_frame(reader: &dyn MediaReader, file: &Path) -> Vec<Frame> {
    let mut stream = reader.open(file, nv12()).unwrap();
    std::iter::from_fn(|| stream.next_frame().unwrap()).collect()
}

// ----- The contract -----

pub fn probes_a_video_with_exact_rational_timing(reader: &dyn MediaReader) {
    for counter in COUNTERS {
        let spec = reader.probe(&fixture(counter.file)).unwrap();

        let MediaSpec::Video(video) = &spec else {
            panic!("{}: expected a video, got {spec:?}", counter.file);
        };
        assert_eq!(spec.kind(), MediaKind::Video);
        assert_eq!((video.width, video.height), (64, 48), "{}", counter.file);
        assert_eq!(video.codec, counter.codec);
        assert_eq!(video.frame_rate, counter.frame_rate(), "{}", counter.file);
        assert_eq!(video.frames, counter.frames, "{}", counter.file);
        assert_eq!(
            video.duration,
            counter.nominal(counter.frames),
            "{}: the last frame stops at frames / rate",
            counter.file
        );
    }
}

pub fn probes_stills_as_images(reader: &dyn MediaReader) {
    for (file, codec) in [("quadrants.png", "png"), ("quadrants.jpg", "jpeg")] {
        let spec = reader.probe(&fixture(file)).unwrap();

        let MediaSpec::Image(image) = &spec else {
            panic!("{file}: expected an image, got {spec:?}");
        };
        assert_eq!(
            (image.width, image.height, image.codec.as_str()),
            (64, 48, codec)
        );
    }
}

pub fn probes_by_content_not_by_file_name(reader: &dyn MediaReader) {
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("no-extension");
    let still = dir.path().join("photo.mp4");
    std::fs::copy(fixture(VP9.file), &video).unwrap();
    std::fs::copy(fixture("quadrants.png"), &still).unwrap();

    assert_eq!(reader.probe(&video).unwrap().kind(), MediaKind::Video);
    assert_eq!(reader.probe(&still).unwrap().kind(), MediaKind::Image);
}

pub fn refuses_what_is_not_an_image_or_a_video(reader: &dyn MediaReader) {
    let dir = tempfile::tempdir().unwrap();
    let text = dir.path().join("notes.mp4");
    std::fs::write(&text, "not media at all").unwrap();
    let truncated = dir.path().join("truncated.mp4");
    let bytes = std::fs::read(fixture(H264.file)).unwrap();
    std::fs::write(&truncated, &bytes[..200]).unwrap();

    for file in [text, truncated, fixture("tone.wav")] {
        let probed = reader.probe(&file);
        assert!(
            matches!(probed, Err(MediaError::Unsupported { .. })),
            "{}: {probed:?}",
            file.display()
        );
    }
}

pub fn a_missing_file_is_unreadable(reader: &dyn MediaReader) {
    let dir = tempfile::tempdir().unwrap();

    let probed = reader.probe(&dir.path().join("missing.mp4"));

    assert!(
        matches!(probed, Err(MediaError::Unreadable { .. })),
        "{probed:?}"
    );
}

pub fn decodes_every_frame_in_order_with_exact_times(reader: &dyn MediaReader) {
    for counter in COUNTERS {
        let frames = every_frame(reader, &fixture(counter.file));

        let indices: Vec<u64> = frames.iter().map(index_of).collect();
        let expected: Vec<u64> = (0..counter.frames).collect();
        assert_eq!(indices, expected, "{}", counter.file);
        for (index, frame) in frames.iter().enumerate() {
            assert_eq!(frame.pts, counter.start(index as u64), "{}", counter.file);
            assert_eq!((frame.width, frame.height), (64, 48));
            assert_eq!(frame.data.len(), PixelFormat::Nv12.frame_len(64, 48));
        }
    }
}

pub fn seeks_to_the_exact_frame_showing_at_a_time(reader: &dyn MediaReader) {
    for counter in COUNTERS {
        let mut stream = reader.open(&fixture(counter.file), nv12()).unwrap();
        // Backwards and forwards, across keyframes, onto and between frames.
        for target in [17, 3, counter.frames - 1, 0, 12, 11, 8, 7, 1] {
            for time in [counter.nominal(target), counter.middle(target)] {
                stream.seek(time).unwrap();
                let frame = stream.next_frame().unwrap().expect("a frame");

                assert_eq!(index_of(&frame), target, "{} at {time}", counter.file);
                assert_eq!(
                    frame.pts,
                    counter.start(target),
                    "{} at {time}",
                    counter.file
                );
            }
        }
        // Decoding carries on from the frame sought.
        stream.seek(counter.nominal(5)).unwrap();
        let next: Vec<u64> = (0..3)
            .map(|_| index_of(&stream.next_frame().unwrap().unwrap()))
            .collect();
        assert_eq!(next, [5, 6, 7], "{}", counter.file);
    }
}

/// What `frame_at` shows at each time must be what seeking there shows, in
/// whatever order the times come, and past the end it holds the last frame.
pub fn frame_at_shows_the_frame_showing_at_a_time_and_holds_the_last(reader: &dyn MediaReader) {
    for counter in COUNTERS {
        let mut stream = reader.open(&fixture(counter.file), nv12()).unwrap();
        let mut shown = |time| index_of(&stream.frame_at(time).unwrap().expect("a frame"));
        // Forwards over keyframes, the same frame again, then backwards.
        for index in [0, 1, 1, 2, 5, 13, counter.frames - 1, 3, 3, 0] {
            assert_eq!(shown(counter.nominal(index)), index, "{}", counter.file);
            assert_eq!(shown(counter.middle(index)), index, "{}", counter.file);
        }
        assert_eq!(shown(counter.nominal(counter.frames)), counter.frames - 1);
        assert_eq!(shown(r(90, 1)), counter.frames - 1);
        assert_eq!(shown(counter.nominal(4)), 4);
        // The stream carries on from the frame given, even one it has moved
        // past since giving it.
        assert_eq!(index_of(&stream.next_frame().unwrap().unwrap()), 5);
        assert_eq!(
            index_of(&stream.frame_at(counter.nominal(4)).unwrap().unwrap()),
            4
        );
        assert_eq!(index_of(&stream.next_frame().unwrap().unwrap()), 5);
        assert!(matches!(
            stream.frame_at(r(-1, 24)),
            Err(MediaError::InvalidRequest { .. })
        ));
    }
}

/// Frame-rate conform (ADR-0015): at each time of another rate the latest
/// source frame at or before it shows, frames repeating or dropping, never
/// blending.
pub fn frame_at_conforms_a_source_to_another_frame_rate(reader: &dyn MediaReader) {
    // Slower, faster and NTSC rates, each way round.
    for counter in COUNTERS {
        for rate in [r(12, 1), r(24, 1), r(25, 1), r(30000, 1001), r(60, 1)] {
            let mut stream = reader.open(&fixture(counter.file), nv12()).unwrap();
            for tick in 0.. {
                let time = rate
                    .recip()
                    .unwrap()
                    .checked_mul(Rational::whole(tick))
                    .unwrap();
                if time >= counter.nominal(counter.frames) {
                    break;
                }
                let at = time.checked_mul(counter.frame_rate()).unwrap();
                let latest = at.num().div_euclid(i64::from(at.den())) as u64;

                let frame = stream.frame_at(time).unwrap().expect("a frame");

                assert_eq!(
                    index_of(&frame),
                    latest,
                    "{} at {time}, conformed to {rate} fps",
                    counter.file
                );
            }
        }
    }
}

pub fn seeking_past_the_end_ends_the_stream_and_before_zero_is_refused(reader: &dyn MediaReader) {
    for counter in COUNTERS {
        let mut stream = reader.open(&fixture(counter.file), nv12()).unwrap();

        stream.seek(counter.nominal(counter.frames)).unwrap();
        assert_eq!(stream.next_frame().unwrap(), None, "{}", counter.file);
        let refused = stream.seek(r(-1, 24));
        assert!(
            matches!(refused, Err(MediaError::InvalidRequest { .. })),
            "{refused:?}"
        );
        stream.seek(Rational::ZERO).unwrap();
        assert_eq!(index_of(&stream.next_frame().unwrap().unwrap()), 0);
    }
}

pub fn a_still_is_one_frame_shown_at_every_time(reader: &dyn MediaReader) {
    let mut stream = reader
        .open(
            &fixture("quadrants.png"),
            FrameRequest::new(PixelFormat::Rgba8),
        )
        .unwrap();

    let first = stream.next_frame().unwrap().expect("one frame");
    assert_eq!(stream.next_frame().unwrap(), None);
    stream.seek(r(90, 1)).unwrap();
    let later = stream.next_frame().unwrap().expect("the same frame");

    assert_eq!(first.pts, Rational::ZERO);
    assert_eq!(later, first);
}

/// The quadrants still: red, green on top; blue, white below.
const QUADRANTS: [[u8; 3]; 4] = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]];

/// The colour at the centre of each quadrant of an RGB or RGBA frame.
fn quadrant_colours(frame: &Frame) -> [[u8; 3]; 4] {
    let channels = match frame.format {
        PixelFormat::Rgba8 => 4,
        PixelFormat::Rgb8 => 3,
        PixelFormat::Nv12 | PixelFormat::P010 => panic!("not RGB"),
    };
    let (w, h) = (frame.width as usize, frame.height as usize);
    [
        (w / 4, h / 4),
        (3 * w / 4, h / 4),
        (w / 4, 3 * h / 4),
        (3 * w / 4, 3 * h / 4),
    ]
    .map(|(x, y)| {
        let at = (y * w + x) * channels;
        [frame.data[at], frame.data[at + 1], frame.data[at + 2]]
    })
}

fn close(a: [[u8; 3]; 4], b: [[u8; 3]; 4], tolerance: u8) -> bool {
    a.iter()
        .flatten()
        .zip(b.iter().flatten())
        .all(|(x, y)| x.abs_diff(*y) <= tolerance)
}

pub fn gives_each_consumer_the_format_and_size_it_asks_for(reader: &dyn MediaReader) {
    let png = fixture("quadrants.png");
    let open = |request| {
        reader
            .open(&png, request)
            .unwrap()
            .next_frame()
            .unwrap()
            .unwrap()
    };

    let rgba = open(FrameRequest::new(PixelFormat::Rgba8));
    let rgb = open(FrameRequest::new(PixelFormat::Rgb8));
    let nv12 = open(FrameRequest::new(PixelFormat::Nv12));
    let small = open(FrameRequest {
        format: PixelFormat::Rgb8,
        max_size: Some((32, 32)),
    });

    for frame in [&rgba, &rgb, &nv12] {
        assert_eq!((frame.width, frame.height), (64, 48));
        assert_eq!(frame.data.len(), frame.format.frame_len(64, 48));
    }
    assert_eq!(quadrant_colours(&rgba), QUADRANTS, "a PNG decodes exactly");
    assert_eq!(quadrant_colours(&rgb), QUADRANTS);
    assert!(rgba.data.chunks(4).all(|px| px[3] == 255), "opaque alpha");
    // Red, green, blue and white in limited-range luma.
    let luma_at = |x: usize, y: usize| nv12.data[y * 64 + x];
    let luma = [
        luma_at(16, 12),
        luma_at(48, 12),
        luma_at(16, 36),
        luma_at(48, 36),
    ];
    assert!(
        luma[1] > luma[0] && luma[0] > luma[2],
        "green > red > blue: {luma:?}"
    );
    assert!(luma[3].abs_diff(235) <= 2, "white is luma 235: {luma:?}");
    // Scaled to fit 32x32, keeping 4:3.
    assert_eq!((small.width, small.height), (32, 24));
    assert_eq!(small.data.len(), PixelFormat::Rgb8.frame_len(32, 24));
    assert!(close(quadrant_colours(&small), QUADRANTS, 8));

    // Video too: RGB of a grey frame is grey, at the requested size.
    let mut video = reader
        .open(
            &fixture(VP9.file),
            FrameRequest {
                format: PixelFormat::Rgba8,
                max_size: Some((16, 16)),
            },
        )
        .unwrap();
    video.seek(VP9.nominal(10)).unwrap();
    let grey = video.next_frame().unwrap().unwrap();
    assert_eq!((grey.width, grey.height), (16, 12));
    // Luma 16 + 7 * 10 = 86 is (86 - 16) * 255 / 219 = 82 in full range.
    for px in grey.data.chunks(4) {
        assert!(px[..3].iter().all(|c| c.abs_diff(82) <= 2), "{px:?}");
    }
}

pub fn a_jpeg_decodes_close_to_its_source(reader: &dyn MediaReader) {
    let frame = reader
        .open(
            &fixture("quadrants.jpg"),
            FrameRequest::new(PixelFormat::Rgb8),
        )
        .unwrap()
        .next_frame()
        .unwrap()
        .unwrap();

    assert!(
        close(quadrant_colours(&frame), QUADRANTS, 12),
        "{:?}",
        quadrant_colours(&frame)
    );
}

pub fn every_frame_says_how_its_colours_are_encoded(reader: &dyn MediaReader) {
    let first = |file: &str, format| {
        reader
            .open(&fixture(file), FrameRequest::new(format))
            .unwrap()
            .next_frame()
            .unwrap()
            .unwrap()
            .color
    };
    let limited = |matrix| ColorMeta {
        matrix,
        range: ColorRange::Limited,
    };

    // NV12 keeps the source's matrix; an untagged source is BT.601.
    assert_eq!(
        first("bt709.webm", PixelFormat::Nv12),
        limited(YuvMatrix::Bt709)
    );
    assert_eq!(
        first(H264.file, PixelFormat::Nv12),
        limited(YuvMatrix::Bt601)
    );
    assert_eq!(
        first("quadrants.png", PixelFormat::Nv12),
        limited(YuvMatrix::Bt601)
    );
    // RGB is always full range.
    assert_eq!(
        first("bt709.webm", PixelFormat::Rgba8),
        ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        }
    );
    assert_eq!(
        first("quadrants.png", PixelFormat::Rgb8).range,
        ColorRange::Full
    );
}

macro_rules! contract_suite {
    ($suite:ident, $reader:expr) => {
        mod $suite {
            use super::*;

            fn reader() -> impl MediaReader {
                $reader
            }

            #[test]
            fn probes_a_video_with_exact_rational_timing() {
                super::probes_a_video_with_exact_rational_timing(&reader());
            }
            #[test]
            fn probes_stills_as_images() {
                super::probes_stills_as_images(&reader());
            }
            #[test]
            fn probes_by_content_not_by_file_name() {
                super::probes_by_content_not_by_file_name(&reader());
            }
            #[test]
            fn refuses_what_is_not_an_image_or_a_video() {
                super::refuses_what_is_not_an_image_or_a_video(&reader());
            }
            #[test]
            fn a_missing_file_is_unreadable() {
                super::a_missing_file_is_unreadable(&reader());
            }
            #[test]
            fn decodes_every_frame_in_order_with_exact_times() {
                super::decodes_every_frame_in_order_with_exact_times(&reader());
            }
            #[test]
            fn seeks_to_the_exact_frame_showing_at_a_time() {
                super::seeks_to_the_exact_frame_showing_at_a_time(&reader());
            }
            #[test]
            fn frame_at_shows_the_frame_showing_at_a_time_and_holds_the_last() {
                super::frame_at_shows_the_frame_showing_at_a_time_and_holds_the_last(&reader());
            }

            #[test]
            fn frame_at_conforms_a_source_to_another_frame_rate() {
                super::frame_at_conforms_a_source_to_another_frame_rate(&reader());
            }
            #[test]
            fn seeking_past_the_end_ends_the_stream_and_before_zero_is_refused() {
                super::seeking_past_the_end_ends_the_stream_and_before_zero_is_refused(&reader());
            }
            #[test]
            fn a_still_is_one_frame_shown_at_every_time() {
                super::a_still_is_one_frame_shown_at_every_time(&reader());
            }
            #[test]
            fn gives_each_consumer_the_format_and_size_it_asks_for() {
                super::gives_each_consumer_the_format_and_size_it_asks_for(&reader());
            }
            #[test]
            fn every_frame_says_how_its_colours_are_encoded() {
                super::every_frame_says_how_its_colours_are_encoded(&reader());
            }
            #[test]
            fn a_jpeg_decodes_close_to_its_source() {
                super::a_jpeg_decodes_close_to_its_source(&reader());
            }
        }
    };
}

// M1 decodes in software only (ADR-0013).
contract_suite!(
    software,
    studio_media::Reader::new(studio_media::Decoding::Software)
);
