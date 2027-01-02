//! The `MediaReader` contract suite (ADR-0015): what every reader must do,
//! checked through the core trait alone. Each check is a function over any
//! `&dyn MediaReader`; `contract_suite!` runs them all against one reader.
//! M2 and later readers (hardware decode, Proxies) add a line at the bottom.
//!
//! The fixtures come from `tests/fixtures/make.sh`. Every video frame is flat
//! grey with luma `16 + 7 * index`, so a check can tell which frame a reader
//! returned, even through lossy compression. Sound clicks at known places.

use std::path::{Path, PathBuf};

use studio_core::{
    AudioSpec, ColorMeta, ColorRange, Frame, FrameRequest, MediaError, MediaKind, MediaReader,
    MediaSpec, PixelFormat, Rational, SampleStream, SoundFormat, SoundLayout, VideoSound,
    VideoSpec, YuvMatrix,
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

pub fn probes_audio_with_its_exact_length(reader: &dyn MediaReader) {
    // The MP3's encoder padding and the Opus file's pre-skip are no part of
    // what plays, though their containers count them.
    for (file, codec, sample_rate, channels, duration) in [
        ("tone.wav", "pcm_s16le", 44100, 1, r(1, 10)),
        ("tone-cover.mp3", "mp3", 44100, 2, r(1, 4)),
        ("tone.opus", "opus", 48000, 1, r(1, 4)),
    ] {
        let spec = reader.probe(&fixture(file)).unwrap();

        assert_eq!(spec.kind(), MediaKind::Audio, "{file}");
        assert_eq!(spec.size(), None, "{file}: sound has no size");
        assert_eq!(
            spec,
            MediaSpec::Audio(AudioSpec {
                codec: codec.to_owned(),
                sample_rate,
                channels,
                duration,
            }),
            "{file}"
        );
    }
}

/// What makes media a video is its picture, whatever sound comes with it.
pub fn a_video_with_a_sound_track_is_the_video_it_is_without(reader: &dyn MediaReader) {
    let MediaSpec::Video(silent) = reader.probe(&fixture(VP9.file)).unwrap() else {
        panic!("expected a video");
    };

    let with_sound = reader.probe(&fixture("counter-sound.webm")).unwrap();

    assert_eq!(silent.sound, Some(VideoSound::Silent { note: None }));
    let sound = Some(VideoSound::Heard(AudioSpec {
        codec: "opus".to_owned(),
        sample_rate: 48000,
        channels: 1,
        duration: r(3, 2),
    }));
    assert_eq!(with_sound, MediaSpec::Video(VideoSpec { sound, ..silent }));
    assert_eq!(
        every_frame(reader, &fixture("counter-sound.webm")),
        every_frame(reader, &fixture(VP9.file))
    );
}

pub fn audio_has_no_frames_to_open(reader: &dyn MediaReader) {
    for file in ["tone.wav", "tone-cover.mp3", "tone.opus"] {
        let opened = reader.open(&fixture(file), nv12());

        assert!(
            matches!(opened, Err(MediaError::Unsupported { .. })),
            "{file}"
        );
    }
}

pub fn probes_by_content_not_by_file_name(reader: &dyn MediaReader) {
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("no-extension");
    let still = dir.path().join("photo.mp4");
    std::fs::copy(fixture(VP9.file), &video).unwrap();
    std::fs::copy(fixture("quadrants.png"), &still).unwrap();
    let audio = dir.path().join("song.png");
    std::fs::copy(fixture("tone-cover.mp3"), &audio).unwrap();

    assert_eq!(reader.probe(&video).unwrap().kind(), MediaKind::Video);
    assert_eq!(reader.probe(&still).unwrap().kind(), MediaKind::Image);
    assert_eq!(reader.probe(&audio).unwrap().kind(), MediaKind::Audio);
}

pub fn refuses_what_is_not_media(reader: &dyn MediaReader) {
    let dir = tempfile::tempdir().unwrap();
    let text = dir.path().join("notes.mp4");
    std::fs::write(&text, "not media at all").unwrap();
    let truncated = dir.path().join("truncated.mp4");
    let bytes = std::fs::read(fixture(H264.file)).unwrap();
    std::fs::write(&truncated, &bytes[..200]).unwrap();
    // A WAV's header, and no sound after it.
    let silent = dir.path().join("empty.wav");
    let bytes = std::fs::read(fixture("tone.wav")).unwrap();
    std::fs::write(&silent, &bytes[..44]).unwrap();

    for file in [text, truncated, silent] {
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
        PixelFormat::Nv12 | PixelFormat::P010 | PixelFormat::RgbaF32 | PixelFormat::Gray8 => {
            panic!("not 8-bit RGB")
        }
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

/// The colour at the centre of each quadrant of `file` in linear light, and the
/// size it comes in.
fn light(
    reader: &dyn MediaReader,
    file: &Path,
    max_size: Option<(u32, u32)>,
) -> ((u32, u32), [[f32; 4]; 4]) {
    let request = FrameRequest {
        format: PixelFormat::RgbaF32,
        max_size,
    };
    let frame = reader.open(file, request).unwrap().next_frame().unwrap();
    let frame = frame.expect("a picture has one frame");
    assert_eq!(frame.format, PixelFormat::RgbaF32);
    assert_eq!(frame.color.range, ColorRange::Full);
    let (w, h) = (frame.width, frame.height);
    assert_eq!(frame.data.len(), frame.format.frame_len(w, h));
    let number = |at: usize| f32::from_le_bytes(frame.data[at * 4..][..4].try_into().unwrap());
    let places = [(1, 1), (3, 1), (1, 3), (3, 3)];
    let colors = places.map(|(x, y)| {
        let at = (y * h / 4 * w + x * w / 4) as usize * 4;
        [0, 1, 2, 3].map(|channel| number(at + channel))
    });
    ((w, h), colors)
}

/// What `make_bright.py` put into the quadrants of each.
const LIGHTS: [[f32; 4]; 4] = [
    [0.5, 0.0, 0.0, 1.0],
    [0.0, 1.0, 0.0, 1.0],
    [0.0, 0.0, 0.25, 1.0],
    [40.0, 40.0, 40.0, 1.0],
];

/// A lamp that is 40 times as bright as white is so when it is read.
pub fn a_bright_picture_keeps_its_brightness(reader: &dyn MediaReader) {
    for (name, codec) in [("bright.exr", "exr"), ("bright.hdr", "hdr")] {
        // By what is in it, as a name can be wrong.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("picture.png");
        std::fs::copy(fixture(name), &file).unwrap();

        let spec = reader.probe(&file).unwrap();

        let MediaSpec::Image(image) = &spec else {
            panic!("{name}: expected an image, got {spec:?}");
        };
        let (width, height) = (image.width, image.height);
        assert_eq!((width, height, image.codec.as_str()), (64, 48, codec));
        assert_eq!(light(reader, &file, None), ((64, 48), LIGHTS), "{name}");
        let small = light(reader, &file, Some((32, 32)));
        assert_eq!(small, ((32, 24), LIGHTS), "{name}");
        assert!(matches!(
            reader.open_sound(&file, SoundFormat::PROJECT),
            Err(MediaError::NoSound)
        ));
    }
}

/// Whoever asks for 8 bits gets what a screen would show.
pub fn a_bright_picture_is_one_like_any_other(reader: &dyn MediaReader) {
    // Half the light is more than half the way up sRGB's curve.
    let shown = [[188, 0, 0], [0, 255, 0], [0, 0, 137], [255, 255, 255]];
    for name in ["bright.exr", "bright.hdr"] {
        for format in [PixelFormat::Rgb8, PixelFormat::Rgba8] {
            let mut stream = reader
                .open(&fixture(name), FrameRequest::new(format))
                .unwrap();

            let frame = stream.next_frame().unwrap().unwrap();

            assert!(close(quadrant_colours(&frame), shown, 1), "{name}");
            assert_eq!(stream.next_frame(), Ok(None), "{name}");
        }
        let [nv12] = every_frame(reader, &fixture(name)).try_into().unwrap();
        assert!(nv12.data[36 * 64 + 48].abs_diff(235) <= 2, "{name}");
    }
}

/// One with brightness alone is grey, and what is in a picture beside its
/// colours doesn't disturb them. See-through colours are given in full.
pub fn a_picture_with_other_channels_is_read(reader: &dyn MediaReader) {
    let gray = [[0.5; 3], [1.0; 3], [0.25; 3], [40.0; 3]];
    let gray = gray.map(|[r, g, b]| [r, g, b, 1.0]);
    let sheer = LIGHTS.map(|[r, g, b, _]| [r, g, b, 0.5]);

    assert_eq!(light(reader, &fixture("luminance.exr"), None).1, gray);
    assert_eq!(light(reader, &fixture("layers.exr"), None).1, sheer);
    // The whole, not the shadows or the depth that it was made of.
    assert_eq!(light(reader, &fixture("passes.exr"), None).1, LIGHTS);
}

/// An ordinary picture has no more light than a screen.
pub fn any_picture_can_be_read_in_linear_light(reader: &dyn MediaReader) {
    let screen = [
        [1.0, 0.0, 0.0, 1.0],
        [0.0, 1.0, 0.0, 1.0],
        [0.0, 0.0, 1.0, 1.0],
        [1.0, 1.0, 1.0, 1.0],
    ];
    assert_eq!(
        light(reader, &fixture("quadrants.png"), None),
        ((64, 48), screen)
    );
    // Video isn't, and says so.
    let request = FrameRequest::new(PixelFormat::RgbaF32);
    let video = reader.open(&fixture(VP9.file), request);
    let video = video.and_then(|mut video| video.next_frame().map(|_| ()));
    assert!(matches!(video, Err(MediaError::Unsupported { .. })));
}

/// What a picture's numbers stand for is in the file, and differs.
pub fn the_light_of_a_picture_is_in_the_colours_it_says(reader: &dyn MediaReader) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("picture");
    let almost = |name: &str, expected: [[f32; 4]; 4]| {
        let (_, found) = light(reader, &file, None);
        let (found, expected) = (found.as_flattened(), expected.as_flattened());
        let is_close = |(found, expected): (&f32, &f32)| {
            (found - expected).abs() < 1e-3 * expected.abs().max(1.0)
        };
        let all = found.iter().zip(expected);
        assert!(all.clone().all(is_close), "{name}: {found:?}");
    };
    std::fs::copy(fixture("acescg.exr"), &file).unwrap();
    almost("acescg.exr", LIGHTS);

    let radiance = std::fs::read(fixture("bright.hdr")).unwrap();
    let with = |from: &str, to: &str, expected: [[f32; 4]; 4]| {
        let at = (radiance.windows(from.len())).position(|part| part == from.as_bytes());
        let (before, after) = radiance.split_at(at.unwrap());
        let changed = [before, to.as_bytes(), &after[from.len()..]].concat();
        std::fs::write(&file, changed).unwrap();
        almost(to, expected);
    };
    let scaled = |by: [f32; 3]| LIGHTS.map(|[r, g, b, a]| [r * by[0], g * by[1], b * by[2], a]);
    // Brighter numbers than there was light, by each of these.
    let exposed = "EXPOSURE=2\nEXPOSURE= 4.0\n\n";
    with("\n\n", &format!("\n{exposed}"), scaled([0.125; 3]));
    let corrected = "\nCOLORCORR=2 1 0.5\n\n";
    with("\n\n", corrected, scaled([0.5, 1.0, 2.0]));
    // X, Y and Z alone are no colours that a screen has, but all three are white.
    let xyz = [
        [1.5734, -0.4978, 0.0318, 1.0],
        [-1.6665, 1.9558, -0.2146, 1.0],
        [-0.1200, 0.0099, 0.2877, 1.0],
        LIGHTS[3],
    ];
    with("32-bit_rle_rgbe", "32-bit_rle_xyze", xyz);
}

/// A TIFF of numbers is one of light, as all programs write them.
pub fn a_tiff_of_numbers_keeps_its_brightness(reader: &dyn MediaReader) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("picture.tiff");
    let picture = image::Rgb32FImage::from_fn(64, 48, |x, y| {
        let [r, g, b, _] = LIGHTS[(y / 24 * 2 + x / 32) as usize];
        image::Rgb([r, g, b])
    });
    picture.save(&file).unwrap();

    assert_eq!(light(reader, &file, None), ((64, 48), LIGHTS));
}

/// The bytes of an OpenEXR, whose `window` has its first or its last corner
/// at `corner` instead.
fn with_corner(name: &str, window: &str, is_last: bool, corner: [i32; 2]) -> Vec<u8> {
    let mut file = std::fs::read(fixture(name)).unwrap();
    let at = (file.windows(window.len())).position(|part| part == window.as_bytes());
    let corners = at.unwrap() + window.len() + 1 + "box2i".len() + 1 + 4;
    let at = corners + if is_last { 8 } else { 0 };
    let [x, y] = corner.map(i32::to_le_bytes);
    file[at..at + 8].copy_from_slice(&[x, y].concat());
    file
}

/// Nothing is made up for a part that is missing.
pub fn a_bright_picture_that_is_cut_short_is_refused(reader: &dyn MediaReader) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("picture");
    let all = ["bright.exr", "bright.hdr", "luminance.exr", "layers.exr"];
    for name in all {
        let whole = std::fs::read(fixture(name)).unwrap();
        for length in (16..whole.len()).step_by(41) {
            std::fs::write(&file, &whole[..length]).unwrap();

            let refused = reader.probe(&file);

            let Err(MediaError::Unsupported { reason }) = refused else {
                panic!("{name} at {length}: {refused:?}");
            };
            assert!(!reason.is_empty());
        }
    }
}

/// Refused before there is memory for it.
pub fn a_bright_picture_that_is_too_large_is_refused(reader: &dyn MediaReader) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("picture");
    let far = [99_999; 2];
    let openexr = with_corner("bright.exr", "displayWindow", true, far);
    let wide = with_corner("bright.exr", "dataWindow", true, far);
    let radiance = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 100000 +X 100000\n\0\0\0\0";
    for vast in [&openexr[..], radiance] {
        std::fs::write(&file, vast).unwrap();
        let refused = reader.probe(&file).unwrap_err().to_string();
        let expected = "more than 67 million pixels";
        assert!(refused.contains(expected), "{refused}");
    }
    // Also if it is only said of what is stored.
    std::fs::write(&file, &wide).unwrap();
    assert!(matches!(
        reader.probe(&file),
        Err(MediaError::Unsupported { .. })
    ));
}

/// What can't be read as it was meant says so.
pub fn a_bright_picture_of_another_kind_says_why_it_is_refused(reader: &dyn MediaReader) {
    let radiance = |size: &str| {
        let head = "#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n";
        format!("{head}{size}\n\0\0\0\0").into_bytes()
    };
    let moved = with_corner("bright.exr", "displayWindow", false, [8, 0]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("picture");
    for (picture, expected) in [
        (radiance("+Y 1 +X 1"), "from top to bottom"),
        (radiance("-Y 0 +X 1"), "damaged"),
        (radiance("-Y 1 +X 2"), "cut short"),
        (moved, "its display window starts at 8, 0"),
    ] {
        std::fs::write(&file, picture).unwrap();
        let refused = reader.probe(&file).unwrap_err().to_string();
        assert!(refused.contains(expected), "{refused}");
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

/// A file whose sound clicks at 0.1 s and every half second after, for 3 s.
struct Clicks {
    file: &'static str,
    sample_rate: u32,
    /// When its sound starts, in milliseconds from the picture's start.
    starts: i64,
    /// How far, in microseconds, its container rounds that.
    rounding: i64,
    /// How far samples may be off from one decoding to the next.
    tolerance: f32,
}

const CLICKS: [Clicks; 8] = [
    clicks("clicks.flac", 44100, 0, 0, 0.0),
    clicks("clicks.mp3", 44100, 0, 0, 1e-4),
    clicks("clicks.opus", 48000, 0, 0, 2e-3),
    clicks("clicks.mp4", 44100, 0, 0, 1e-4),
    clicks("clicks-late.webm", 48000, 500, 1100, 2e-3),
    clicks("clicks-early.mkv", 48000, -250, 0, 0.0),
    clicks("clicks-vorbis.webm", 44100, 0, 0, 1e-4),
    // What comes after a loss is where its timestamp says.
    clicks("clicks-lost.webm", 48000, 0, 1100, 2e-3),
];

const fn clicks(
    file: &'static str,
    sample_rate: u32,
    starts: i64,
    rounding: i64,
    tolerance: f32,
) -> Clicks {
    Clicks {
        file,
        sample_rate,
        starts,
        rounding,
        tolerance,
    }
}

const REQUESTS: [SoundFormat; 4] = [
    SoundFormat::PROJECT,
    sound_format(44100, SoundLayout::Mono),
    sound_format(16000, SoundLayout::Mono),
    sound_format(96000, SoundLayout::Stereo),
];

const fn sound_format(sample_rate: u32, layout: SoundLayout) -> SoundFormat {
    SoundFormat {
        sample_rate,
        layout,
    }
}

/// What is left of `stream`, read in pieces that fit no codec's frames.
fn rest_of(stream: &mut dyn SampleStream) -> Vec<f32> {
    let channels = stream.format().layout.channels();
    let mut samples = Vec::new();
    let mut piece = vec![0.0; 1777 * channels];
    loop {
        let count = stream.read(&mut piece).unwrap();
        samples.extend_from_slice(&piece[..count * channels]);
        if count < 1777 {
            assert_eq!(stream.read(&mut piece).unwrap(), 0, "it has ended");
            return samples;
        }
    }
}

fn all_sound(reader: &dyn MediaReader, file: &Path, request: SoundFormat) -> Vec<f32> {
    let mut stream = reader.open_sound(file, request).unwrap();
    assert_eq!(stream.format(), request);
    rest_of(&mut *stream)
}

/// Where the first channel of `samples` clicks.
fn clicks_in(samples: &[f32], channels: usize) -> Vec<i64> {
    let left: Vec<f32> = samples.iter().step_by(channels).copied().collect();
    let is_peak = |w: &[f32]| w[1] > 0.4 && w[1] >= w[0] && w[1] > w[2];
    let peaks = left.windows(3).enumerate().filter(|(_, w)| is_peak(w));
    peaks.map(|(index, _)| index as i64 + 1).collect()
}

fn assert_close(a: &[f32], b: &[f32], tolerance: f32, what: &str) {
    assert_eq!(a.len(), b.len(), "{what}");
    let differ = a.iter().zip(b).position(|(a, b)| (a - b).abs() > tolerance);
    if let Some(at) = differ {
        panic!("{what}: {} and {} at {at}", a[at], b[at]);
    }
}

/// A WAV file of 32-bit float `samples`, interleaved, whose channels are heard
/// from the speakers in `mask`.
fn wav(dir: &Path, sample_rate: u32, mask: u32, samples: &[f32]) -> PathBuf {
    let channels = mask.count_ones();
    let data = samples.len() as u32 * 4;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((data + 60).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(40_u32.to_le_bytes());
    bytes.extend(0xFFFE_u16.to_le_bytes());
    bytes.extend((channels as u16).to_le_bytes());
    bytes.extend(sample_rate.to_le_bytes());
    bytes.extend((sample_rate * channels * 4).to_le_bytes());
    bytes.extend((channels as u16 * 4).to_le_bytes());
    bytes.extend(32_u16.to_le_bytes());
    bytes.extend(22_u16.to_le_bytes());
    bytes.extend(32_u16.to_le_bytes());
    bytes.extend(mask.to_le_bytes());
    // The sub-format: 32-bit float.
    bytes.extend(3_u16.to_le_bytes());
    bytes.extend(b"\x00\x00\x00\x00\x10\x00\x80\x00\x00\xAA\x00\x38\x9B\x71");
    bytes.extend(b"data");
    bytes.extend(data.to_le_bytes());
    bytes.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    let file = dir.join(format!("{sample_rate}-{mask}.wav"));
    std::fs::write(&file, bytes).unwrap();
    file
}

pub fn sound_is_in_its_exact_place_at_any_rate(reader: &dyn MediaReader) {
    for clicks in CLICKS {
        for request in REQUESTS {
            let what = format!("{} at {}", clicks.file, request.sample_rate);

            let samples = all_sound(reader, &fixture(clicks.file), request);

            let channels = request.layout.channels();
            let rate = i64::from(request.sample_rate);
            let off = 2 + rate * clicks.rounding / 1_000_000;
            let length = (samples.len() / channels) as i64;
            let expected = rate * (3000 + clicks.starts) / 1000;
            assert!(
                (length - expected).abs() <= off - 2,
                "{what}: {length} long"
            );
            let expected: Vec<i64> = (0..6)
                .map(|click| rate * (100 + 500 * click + clicks.starts) / 1000)
                .filter(|&place| place > 0)
                .collect();
            let heard = clicks_in(&samples, channels);
            assert_eq!(heard.len(), expected.len(), "{what}: {heard:?}");
            for (heard, expected) in heard.iter().zip(expected) {
                assert!(
                    (heard - expected).abs() <= off,
                    "{what}: a click at {heard}, not {expected}"
                );
            }
        }
    }
}

pub fn a_seek_goes_on_exactly_where_reading_would_have(reader: &dyn MediaReader) {
    for clicks in CLICKS {
        for request in REQUESTS {
            let file = fixture(clicks.file);
            let channels = request.layout.channels();
            let samples = all_sound(reader, &file, request);
            let length = samples.len() / channels;
            let mut stream = reader.open_sound(&file, request).unwrap();
            // Back and forth, near both ends and on no round numbers.
            for sample in [
                length * 2 / 3 + 7,
                0,
                length - 5,
                length / 3,
                1,
                length / 2 + 101,
                length,
                length * 9 / 10,
                length + 1_000_000,
            ] {
                stream.seek(sample as u64).unwrap();

                let what = format!("{} at {} from {sample}", clicks.file, request.sample_rate);
                let expected = &samples[sample.min(length) * channels..];
                assert_close(
                    &rest_of(&mut *stream),
                    expected,
                    clicks.tolerance + 1e-6,
                    &what,
                );
            }
        }
    }
}

/// As it was said to be when probed: what plays is as long as that.
pub fn sound_is_as_long_as_its_probe_says(reader: &dyn MediaReader) {
    for clicks in CLICKS {
        let spec = reader.probe(&fixture(clicks.file)).unwrap();

        let sound = spec.sound().expect("it has sound");

        assert_eq!(sound.sample_rate, clicks.sample_rate, "{}", clicks.file);
        let request = sound_format(sound.sample_rate, SoundLayout::Mono);
        let samples = all_sound(reader, &fixture(clicks.file), request);
        assert_eq!(
            sound.duration,
            r(samples.len() as i64, sound.sample_rate),
            "{}",
            clicks.file
        );
    }
}

pub fn resampling_keeps_a_tone(reader: &dyn MediaReader) {
    let dir = tempfile::tempdir().unwrap();
    let tone = |rate: u32| -> Vec<f32> {
        let step = 997.0 * std::f64::consts::TAU / f64::from(rate);
        let samples = (0..rate).map(|index| (f64::from(index) * step).sin() * 0.5);
        samples.map(|sample| sample as f32).collect()
    };
    for (from, to) in [
        (44100, 48000),
        (48000, 44100),
        (24000, 48000),
        (22050, 48000),
    ] {
        let file = wav(dir.path(), from, 0b100, &tone(from));

        let samples = all_sound(reader, &file, sound_format(to, SoundLayout::Mono));

        // Away from the ends, where the tone starts and stops at once.
        let middle = 1000..to as usize - 1000;
        let what = format!("{from} to {to}");
        assert_eq!(samples.len(), to as usize, "{what}");
        assert_close(&samples[middle.clone()], &tone(to)[middle], 1e-3, &what);
    }
}

pub fn channels_become_those_asked_for(reader: &dyn MediaReader) {
    let dir = tempfile::tempdir().unwrap();
    let stereo = SoundLayout::Stereo;
    let heard = |mask: u32, channel: usize, layout: SoundLayout| -> Vec<f32> {
        let channels = mask.count_ones() as usize;
        let samples: Vec<f32> = (0..100 * channels)
            .map(|index| {
                if index % channels == channel {
                    0.8
                } else {
                    0.0
                }
            })
            .collect();
        let file = wav(dir.path(), 48000, mask, &samples);
        let samples = all_sound(reader, &file, sound_format(48000, layout));
        samples[..layout.channels()].to_vec()
    };

    // One channel is heard on both sides, and two are averaged.
    assert_eq!(heard(0b100, 0, stereo), [0.8, 0.8]);
    assert_eq!(heard(0b11, 1, stereo), [0.0, 0.8]);
    assert_eq!(heard(0b11, 1, SoundLayout::Mono), [0.4]);
    // Of 5.1, the centre is heard on both sides, the surrounds on their own,
    // and the subwoofer not at all.
    let surround = 0b11_1111;
    let [left, right] = heard(surround, 0, stereo)[..] else {
        panic!("two channels");
    };
    assert!(left > 0.3 && right == 0.0, "{left} {right}");
    let centre = heard(surround, 2, stereo);
    assert!(centre[0] > 0.2 && centre[0] == centre[1], "{centre:?}");
    assert_eq!(heard(surround, 3, stereo), [0.0, 0.0]);
    let back = heard(surround, 5, stereo);
    assert!(back[0] == 0.0 && back[1] > 0.2, "{back:?}");
    // A channel from a speaker nobody has named is heard somewhere.
    let nameless = heard(0b11 | 1 << 20, 2, stereo);
    assert!(nameless[0] > 0.2, "{nameless:?}");
}

pub fn loud_channels_together_do_not_clip(reader: &dyn MediaReader) {
    let dir = tempfile::tempdir().unwrap();
    let file = wav(dir.path(), 48000, 0b11_1111, &[1.0; 600]);

    let samples = all_sound(reader, &file, SoundFormat::PROJECT);

    assert!(samples.iter().all(|&sample| sample <= 1.0), "{samples:?}");
}

pub fn what_has_no_sound_opens_none(reader: &dyn MediaReader) {
    for file in [H264.file, VP9.file, "quadrants.png", "quadrants.jpg"] {
        let opened = reader.open_sound(&fixture(file), SoundFormat::PROJECT);

        assert!(matches!(opened, Err(MediaError::NoSound)), "{file}");
    }
}

pub fn sound_after_damage_stays_in_its_place(reader: &dyn MediaReader) {
    let mut bytes = std::fs::read(fixture("clicks.mp4")).unwrap();
    // Some 0.4 s of the packets in the middle.
    let middle = bytes.len() / 2;
    bytes[middle - 1500..middle + 1500].fill(0xFF);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("damaged.mp4");
    std::fs::write(&file, bytes).unwrap();

    let samples = all_sound(reader, &file, SoundFormat::PROJECT);

    assert_eq!(samples.len(), 2 * 3 * 48000);
    let heard = clicks_in(&samples, 2);
    for expected in [4800, 28800, 124_800] {
        let is_there = heard.iter().any(|&heard| (heard - expected).abs() <= 2);
        assert!(is_there, "a click at {expected}: {heard:?}");
    }
}

/// The picture still plays, so the video is one without sound.
pub fn a_video_whose_sound_does_not_decode_is_silent_with_a_note(reader: &dyn MediaReader) {
    let mut bytes = std::fs::read(fixture("counter-sound.webm")).unwrap();
    // Another name for its sound's codec, which nothing decodes.
    let name = bytes.windows(6).position(|name| name == b"A_OPUS").unwrap();
    bytes[name..name + 6].copy_from_slice(b"A_NONE");
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("odd.webm");
    std::fs::write(&file, bytes).unwrap();

    let probed = reader.probe(&file).unwrap();
    let measured = reader.measure_sound(&file, &|| false);

    let MediaSpec::Video(video) = probed else {
        panic!("expected a video, got {probed:?}");
    };
    assert_eq!(video.frames, VP9.frames);
    assert!(
        matches!(&video.sound, Some(VideoSound::Silent { note: Some(_) })),
        "{:?}",
        video.sound
    );
    assert_eq!(measured.unwrap(), video.sound);
}

pub fn measuring_sound_says_what_probing_does_unless_it_is_cancelled(reader: &dyn MediaReader) {
    for file in ["counter-sound.webm", VP9.file, "clicks.mp4"] {
        let MediaSpec::Video(probed) = reader.probe(&fixture(file)).unwrap() else {
            panic!("{file}: expected a video");
        };

        let measured = reader.measure_sound(&fixture(file), &|| false);

        assert_eq!(measured.unwrap(), probed.sound, "{file}");
    }

    let cancelled = reader.measure_sound(&fixture("clicks.mp4"), &|| true);
    assert_eq!(cancelled.unwrap(), None);
}

pub fn room_for_part_of_a_sample_is_refused(reader: &dyn MediaReader) {
    let mut stream = reader
        .open_sound(&fixture("tone.wav"), SoundFormat::PROJECT)
        .unwrap();

    let read = stream.read(&mut [0.0; 3]);

    assert!(
        matches!(read, Err(MediaError::InvalidRequest { .. })),
        "{read:?}"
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
            fn a_bright_picture_keeps_its_brightness() {
                super::a_bright_picture_keeps_its_brightness(&reader());
            }
            #[test]
            fn a_bright_picture_is_one_like_any_other() {
                super::a_bright_picture_is_one_like_any_other(&reader());
            }
            #[test]
            fn a_picture_with_other_channels_is_read() {
                super::a_picture_with_other_channels_is_read(&reader());
            }
            #[test]
            fn any_picture_can_be_read_in_linear_light() {
                super::any_picture_can_be_read_in_linear_light(&reader());
            }
            #[test]
            fn the_light_of_a_picture_is_in_the_colours_it_says() {
                super::the_light_of_a_picture_is_in_the_colours_it_says(&reader());
            }
            #[test]
            fn a_tiff_of_numbers_keeps_its_brightness() {
                super::a_tiff_of_numbers_keeps_its_brightness(&reader());
            }
            #[test]
            fn a_bright_picture_that_is_cut_short_is_refused() {
                super::a_bright_picture_that_is_cut_short_is_refused(&reader());
            }
            #[test]
            fn a_bright_picture_that_is_too_large_is_refused() {
                super::a_bright_picture_that_is_too_large_is_refused(&reader());
            }
            #[test]
            fn a_bright_picture_of_another_kind_says_why_it_is_refused() {
                super::a_bright_picture_of_another_kind_says_why_it_is_refused(&reader());
            }
            #[test]
            fn probes_audio_with_its_exact_length() {
                super::probes_audio_with_its_exact_length(&reader());
            }
            #[test]
            fn a_video_with_a_sound_track_is_the_video_it_is_without() {
                super::a_video_with_a_sound_track_is_the_video_it_is_without(&reader());
            }
            #[test]
            fn audio_has_no_frames_to_open() {
                super::audio_has_no_frames_to_open(&reader());
            }
            #[test]
            fn probes_by_content_not_by_file_name() {
                super::probes_by_content_not_by_file_name(&reader());
            }
            #[test]
            fn refuses_what_is_not_media() {
                super::refuses_what_is_not_media(&reader());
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
            fn sound_is_in_its_exact_place_at_any_rate() {
                super::sound_is_in_its_exact_place_at_any_rate(&reader());
            }

            #[test]
            fn a_seek_goes_on_exactly_where_reading_would_have() {
                super::a_seek_goes_on_exactly_where_reading_would_have(&reader());
            }

            #[test]
            fn sound_is_as_long_as_its_probe_says() {
                super::sound_is_as_long_as_its_probe_says(&reader());
            }

            #[test]
            fn resampling_keeps_a_tone() {
                super::resampling_keeps_a_tone(&reader());
            }

            #[test]
            fn channels_become_those_asked_for() {
                super::channels_become_those_asked_for(&reader());
            }

            #[test]
            fn loud_channels_together_do_not_clip() {
                super::loud_channels_together_do_not_clip(&reader());
            }

            #[test]
            fn what_has_no_sound_opens_none() {
                super::what_has_no_sound_opens_none(&reader());
            }

            #[test]
            fn sound_after_damage_stays_in_its_place() {
                super::sound_after_damage_stays_in_its_place(&reader());
            }

            #[test]
            fn a_video_whose_sound_does_not_decode_is_silent_with_a_note() {
                super::a_video_whose_sound_does_not_decode_is_silent_with_a_note(&reader());
            }

            #[test]
            fn measuring_sound_says_what_probing_does_unless_it_is_cancelled() {
                super::measuring_sound_says_what_probing_does_unless_it_is_cancelled(&reader());
            }

            #[test]
            fn room_for_part_of_a_sample_is_refused() {
                super::room_for_part_of_a_sample_is_refused(&reader());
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

// ----- Proxies -----
//
// A cached reader builds a half-size MJPEG proxy in the background when
// playback misses a deadline or the source is larger than the playback
// target. `open` (Export) never sees it.

mod proxies {
    use std::time::{Duration, Instant};

    use studio_core::{BlobHash, FrameStream, MediaWriter, VideoCodec, VideoEncoding, VideoSpec};
    use studio_media::{Decoding, Reader, Writer};

    use super::*;

    const PROXY_TIMEOUT: Duration = Duration::from_secs(30);
    const POLL_INTERVAL: Duration = Duration::from_millis(20);

    fn cached_reader(cache: &Path) -> Reader {
        Reader::with_cache(Decoding::Software, cache.to_path_buf())
    }

    fn blob_of(file: &Path) -> BlobHash {
        BlobHash::of(&std::fs::read(file).unwrap())
    }

    fn proxy_path(cache: &Path, blob: &BlobHash) -> PathBuf {
        cache.join("proxies").join(blob.to_hex())
    }

    fn video_spec(spec: &MediaSpec) -> &VideoSpec {
        let MediaSpec::Video(video) = spec else {
            panic!("expected a video, got {spec:?}");
        };
        video
    }

    fn drain(mut stream: Box<dyn FrameStream>) -> Vec<Frame> {
        std::iter::from_fn(|| stream.next_frame().unwrap()).collect()
    }

    fn wait_for_proxy(reader: &Reader, blob: &BlobHash) {
        let deadline = Instant::now() + PROXY_TIMEOUT;
        while !reader.proxy_ready(blob) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for the proxy of {blob}"
            );
            std::thread::sleep(POLL_INTERVAL);
        }
    }

    /// A pure RGB colour as BT.709 limited-range NV12 samples `[Y, U, V]`.
    fn bt709_limited(rgb: [u8; 3]) -> [u8; 3] {
        let r = f64::from(rgb[0]) / 255.0;
        let g = f64::from(rgb[1]) / 255.0;
        let b = f64::from(rgb[2]) / 255.0;
        let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let u = (b - y) / 1.8556;
        let v = (r - y) / 1.5748;
        [
            (16.0 + 219.0 * y).round().clamp(16.0, 235.0) as u8,
            (128.0 + 224.0 * u).round().clamp(16.0, 240.0) as u8,
            (128.0 + 224.0 * v).round().clamp(16.0, 240.0) as u8,
        ]
    }

    /// A 64x48 BT.709 limited NV12 frame with one pure colour per quadrant.
    fn bt709_quadrant_frame(pts: Rational, quadrants: [[u8; 3]; 4]) -> Frame {
        const WIDTH: usize = 64;
        const HEIGHT: usize = 48;
        let samples = quadrants.map(bt709_limited);
        let quadrant_at = |x: usize, y: usize| (y / (HEIGHT / 2)) * 2 + x / (WIDTH / 2);
        let mut data = vec![0u8; PixelFormat::Nv12.frame_len(WIDTH as u32, HEIGHT as u32)];
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                data[y * WIDTH + x] = samples[quadrant_at(x, y)][0];
            }
        }
        let uv_width = WIDTH / 2;
        let uv_offset = WIDTH * HEIGHT;
        for y in 0..HEIGHT / 2 {
            for x in 0..uv_width {
                let [_, u, v] = samples[quadrant_at(x * 2, y * 2)];
                let at = uv_offset + (y * uv_width + x) * 2;
                data[at] = u;
                data[at + 1] = v;
            }
        }
        Frame {
            pts,
            width: WIDTH as u32,
            height: HEIGHT as u32,
            format: PixelFormat::Nv12,
            color: ColorMeta {
                matrix: YuvMatrix::Bt709,
                range: ColorRange::Limited,
            },
            data,
        }
    }

    /// Converts each quadrant's NV12 samples to RGB using the frame's own
    /// colour metadata, and averages the interior of each quadrant.
    fn nv12_quadrant_rgb_means(frame: &Frame) -> [[f64; 3]; 4] {
        assert_eq!(frame.format, PixelFormat::Nv12);
        assert_eq!(frame.color.range, ColorRange::Limited);
        let (width, height) = (frame.width as usize, frame.height as usize);
        let (half_w, half_h) = (width / 2, height / 2);
        let uv_width = width.div_ceil(2);
        let luma_plane = &frame.data[..width * height];
        let chroma_plane = &frame.data[width * height..];
        let (kr, kb) = match frame.color.matrix {
            YuvMatrix::Bt601 => (0.299, 0.114),
            YuvMatrix::Bt709 => (0.2126, 0.0722),
            YuvMatrix::Bt2020 => (0.2627, 0.0593),
        };
        let kg = 1.0 - kr - kb;
        let rgb_at = |x: usize, y: usize| {
            let luma = (f64::from(luma_plane[y * width + x]) - 16.0) / 219.0;
            let chroma = (y / 2) * uv_width + x / 2;
            let cb = (f64::from(chroma_plane[chroma * 2]) - 128.0) / 224.0;
            let cr = (f64::from(chroma_plane[chroma * 2 + 1]) - 128.0) / 224.0;
            let r = luma + 2.0 * (1.0 - kr) * cr;
            let b = luma + 2.0 * (1.0 - kb) * cb;
            let g = (luma - kr * r - kb * b) / kg;
            [r * 255.0, g * 255.0, b * 255.0].map(|value| value.clamp(0.0, 255.0))
        };
        std::array::from_fn(|quadrant| {
            let (x0, y0) = ((quadrant % 2) * half_w, (quadrant / 2) * half_h);
            // Stay clear of JPEG 4:2:0 block edges that straddle quadrants.
            let (margin_x, margin_y) = (half_w / 3, half_h / 3);
            let mut sum = [0.0; 3];
            let mut count = 0.0;
            for y in (y0 + margin_y)..(y0 + half_h - margin_y) {
                for x in (x0 + margin_x)..(x0 + half_w - margin_x) {
                    let rgb = rgb_at(x, y);
                    for channel in 0..3 {
                        sum[channel] += rgb[channel];
                    }
                    count += 1.0;
                }
            }
            sum.map(|value| value / count)
        })
    }

    /// Proxies are built beside playback, so they mustn't take the machine
    /// from it however many are wanted.
    #[test]
    fn proxies_are_built_one_at_a_time() {
        let cache = tempfile::tempdir().unwrap();
        let reader = cached_reader(cache.path());
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/counter-vp9.webm");
        let blobs: Vec<_> = (0u8..12).map(|index| BlobHash::of(&[index])).collect();
        for blob in &blobs {
            reader.playback_missed_deadline(&source, blob);
        }

        // A proxy is written beside its place and moved there once complete.
        let deadline = Instant::now() + PROXY_TIMEOUT;
        let mut most = 0;
        while !blobs.iter().all(|blob| reader.proxy_ready(blob)) {
            assert!(Instant::now() < deadline, "the proxies were never built");
            let unfinished = std::fs::read_dir(cache.path().join("proxies"))
                .into_iter()
                .flatten()
                .flatten()
                .filter(|entry| entry.path().extension().is_some_and(|e| e == "tmp"))
                .count();
            most = most.max(unfinished);
        }
        assert!(most <= 1, "{most} proxies were being built at once");
    }

    #[test]
    fn playback_missed_deadline_builds_a_half_size_proxy_with_exact_pts() {
        for counter in COUNTERS {
            let cache = tempfile::tempdir().unwrap();
            let reader = cached_reader(cache.path());
            let source = fixture(counter.file);
            let blob = blob_of(&source);

            let original_spec = reader.probe(&source).unwrap();
            let original = video_spec(&original_spec).clone();
            let original_frames = every_frame(&reader, &source);
            let original_pts: Vec<Rational> =
                original_frames.iter().map(|frame| frame.pts).collect();

            assert!(!reader.proxy_ready(&blob), "{}", counter.file);
            assert_eq!(reader.proxy_file(&blob), None, "{}", counter.file);

            reader.playback_missed_deadline(&source, &blob);
            wait_for_proxy(&reader, &blob);

            let proxy = reader.proxy_file(&blob).expect("a ready proxy");
            assert_eq!(proxy, proxy_path(cache.path(), &blob), "{}", counter.file);
            assert!(proxy.starts_with(cache.path()), "{}", counter.file);
            assert!(proxy.is_file(), "{}", counter.file);

            let opened = reader
                .open_for_playback(&source, &blob, nv12(), (32, 24))
                .unwrap();
            assert!(opened.proxy, "{}", counter.file);
            let stream = opened.stream;
            let spec = video_spec(stream.spec()).clone();
            assert_eq!((spec.width, spec.height), (32, 24), "{}", counter.file);
            assert_eq!(spec.codec, "mjpeg", "{}", counter.file);
            assert_eq!(spec.frame_rate, original.frame_rate, "{}", counter.file);
            assert_eq!(spec.frames, original.frames, "{}", counter.file);
            assert_eq!(spec.duration, original.duration, "{}", counter.file);

            let frames = drain(stream);
            for frame in &frames {
                assert_eq!(frame.format, PixelFormat::Nv12);
                assert_eq!((frame.width, frame.height), (32, 24));
                assert_eq!(frame.data.len(), PixelFormat::Nv12.frame_len(32, 24));
            }
            let pts: Vec<Rational> = frames.iter().map(|frame| frame.pts).collect();
            assert_eq!(pts, original_pts, "{}", counter.file);
        }
    }

    #[test]
    fn open_never_uses_a_ready_proxy() {
        for counter in COUNTERS {
            let cache = tempfile::tempdir().unwrap();
            let reader = cached_reader(cache.path());
            let source = fixture(counter.file);
            let blob = blob_of(&source);

            reader.playback_missed_deadline(&source, &blob);
            wait_for_proxy(&reader, &blob);
            assert!(reader.proxy_ready(&blob));

            let stream = reader.open(&source, nv12()).unwrap();
            let spec = video_spec(stream.spec()).clone();
            assert_eq!((spec.width, spec.height), (64, 48), "{}", counter.file);
            assert_eq!(spec.codec, counter.codec, "{}", counter.file);
            assert_eq!(spec.frame_rate, counter.frame_rate(), "{}", counter.file);
            assert_eq!(spec.frames, counter.frames, "{}", counter.file);

            let frames = drain(stream);
            assert_eq!(frames.len() as u64, counter.frames, "{}", counter.file);
            for (index, frame) in frames.iter().enumerate() {
                assert_eq!((frame.width, frame.height), (64, 48), "{}", counter.file);
                assert_eq!(frame.format, PixelFormat::Nv12);
                assert_eq!(frame.pts, counter.start(index as u64), "{}", counter.file);
            }
        }
    }

    #[test]
    fn deleting_a_proxy_falls_back_to_the_original_and_rebuilds() {
        let cache = tempfile::tempdir().unwrap();
        let reader = cached_reader(cache.path());
        let source = fixture(VP9.file);
        let blob = blob_of(&source);

        reader.playback_missed_deadline(&source, &blob);
        wait_for_proxy(&reader, &blob);
        let proxy = reader.proxy_file(&blob).expect("a ready proxy");
        assert_eq!(proxy, proxy_path(cache.path(), &blob));

        // Let the finished build release its in-flight entry before deleting.
        std::thread::sleep(Duration::from_millis(50));
        std::fs::remove_file(&proxy).unwrap();

        assert!(!reader.proxy_ready(&blob));
        assert_eq!(reader.proxy_file(&blob), None);

        let opened = reader
            .open_for_playback(&source, &blob, nv12(), (32, 24))
            .unwrap();
        assert!(!opened.proxy, "a deleted proxy falls back to the original");
        let mut fallback = opened.stream;
        let fallback_spec = video_spec(fallback.spec()).clone();
        assert_eq!((fallback_spec.width, fallback_spec.height), (64, 48));
        assert_eq!(fallback_spec.codec, VP9.codec);
        let frame = fallback
            .next_frame()
            .unwrap()
            .expect("the original decodes");
        assert_eq!((frame.width, frame.height), (64, 48));
        drop(fallback);

        wait_for_proxy(&reader, &blob);
        assert_eq!(reader.proxy_file(&blob), Some(proxy));
        let opened = reader
            .open_for_playback(&source, &blob, nv12(), (32, 24))
            .unwrap();
        assert!(opened.proxy, "the rebuilt proxy is used");
        let stream = opened.stream;
        let spec = video_spec(stream.spec()).clone();
        assert_eq!((spec.width, spec.height), (32, 24));
        assert_eq!(spec.codec, "mjpeg");
    }

    #[test]
    fn a_damaged_proxy_falls_back_to_the_original_and_rebuilds() {
        let cache = tempfile::tempdir().unwrap();
        let reader = cached_reader(cache.path());
        let source = fixture(VP9.file);
        let blob = blob_of(&source);

        reader.playback_missed_deadline(&source, &blob);
        wait_for_proxy(&reader, &blob);
        let proxy = reader.proxy_file(&blob).expect("a ready proxy");
        assert_eq!(proxy, proxy_path(cache.path(), &blob));

        // Let the finished build release its in-flight entry before corrupting.
        std::thread::sleep(Duration::from_millis(50));

        // Truncate the header so opening the proxy fails.
        std::fs::OpenOptions::new()
            .write(true)
            .open(&proxy)
            .unwrap()
            .set_len(16)
            .unwrap();

        let opened = reader
            .open_for_playback(&source, &blob, nv12(), (32, 24))
            .expect("a damaged proxy falls back to the original");
        assert!(!opened.proxy, "the damaged proxy is not used");
        assert!(!proxy.exists(), "the damaged proxy is removed");
        let mut fallback = opened.stream;
        let fallback_spec = video_spec(fallback.spec()).clone();
        assert_eq!((fallback_spec.width, fallback_spec.height), (64, 48));
        assert_eq!(fallback_spec.codec, VP9.codec);
        let frame = fallback
            .next_frame()
            .unwrap()
            .expect("the original decodes");
        assert_eq!((frame.width, frame.height), (64, 48));
        drop(fallback);

        wait_for_proxy(&reader, &blob);
        assert!(reader.proxy_ready(&blob));
        assert_eq!(reader.proxy_file(&blob), Some(proxy));
        let opened = reader
            .open_for_playback(&source, &blob, nv12(), (32, 24))
            .unwrap();
        assert!(opened.proxy, "the rebuilt proxy is used");
        let mut stream = opened.stream;
        let spec = video_spec(stream.spec()).clone();
        assert_eq!((spec.width, spec.height), (32, 24));
        assert_eq!(spec.codec, "mjpeg");
        let frame = stream.next_frame().unwrap().expect("the proxy decodes");
        assert_eq!((frame.width, frame.height), (32, 24));
    }

    #[test]
    fn open_for_playback_queues_a_proxy_when_oversize_for_the_target() {
        let cache = tempfile::tempdir().unwrap();
        let reader = cached_reader(cache.path());
        let source = fixture(H264.file);
        let blob = blob_of(&source);

        let opened = reader
            .open_for_playback(&source, &blob, nv12(), (32, 24))
            .unwrap();
        assert!(!opened.proxy, "the oversize plan opens the original first");
        let mut before = opened.stream;
        let before_spec = video_spec(before.spec()).clone();
        assert_eq!((before_spec.width, before_spec.height), (64, 48));
        assert_eq!(before_spec.codec, H264.codec);
        let frame = before.next_frame().unwrap().unwrap();
        assert_eq!((frame.width, frame.height), (64, 48));
        drop(before);

        wait_for_proxy(&reader, &blob);
        let opened = reader
            .open_for_playback(&source, &blob, nv12(), (32, 24))
            .unwrap();
        assert!(opened.proxy, "the ready proxy is used");
        let stream = opened.stream;
        let spec = video_spec(stream.spec()).clone();
        assert_eq!((spec.width, spec.height), (32, 24));
        assert_eq!(spec.codec, "mjpeg");
    }

    #[test]
    fn a_reader_without_a_cache_never_uses_proxies() {
        let reader = Reader::new(Decoding::Software);
        let source = fixture(H264.file);
        let blob = blob_of(&source);

        assert!(!reader.proxy_ready(&blob));
        assert_eq!(reader.proxy_file(&blob), None);

        reader.playback_missed_deadline(&source, &blob);
        assert!(!reader.proxy_ready(&blob));
        assert_eq!(reader.proxy_file(&blob), None);

        let opened = reader
            .open_for_playback(&source, &blob, nv12(), (32, 24))
            .unwrap();
        assert!(!opened.proxy, "a reader without a cache never uses a proxy");
        let mut stream = opened.stream;
        let spec = video_spec(stream.spec()).clone();
        assert_eq!((spec.width, spec.height), (64, 48));
        assert_eq!(spec.codec, H264.codec);
        let frame = stream.next_frame().unwrap().unwrap();
        assert_eq!((frame.width, frame.height), (64, 48));
        assert_eq!(frame.format, PixelFormat::Nv12);
        drop(stream);
        assert!(!reader.proxy_ready(&blob));
        assert_eq!(reader.proxy_file(&blob), None);
    }

    #[test]
    fn probe_and_open_read_a_proxy_file_by_its_content() {
        for counter in COUNTERS {
            let cache = tempfile::tempdir().unwrap();
            let cached = cached_reader(cache.path());
            let source = fixture(counter.file);
            let blob = blob_of(&source);

            let original_spec = cached.probe(&source).unwrap();
            let original = video_spec(&original_spec).clone();
            let original_frames = every_frame(&cached, &source);
            let original_pts: Vec<Rational> =
                original_frames.iter().map(|frame| frame.pts).collect();

            cached.playback_missed_deadline(&source, &blob);
            wait_for_proxy(&cached, &blob);
            let proxy = cached.proxy_file(&blob).expect("a ready proxy");

            let plain = Reader::new(Decoding::Software);
            let probed = plain.probe(&proxy).unwrap();
            let spec = video_spec(&probed).clone();
            assert_eq!((spec.width, spec.height), (32, 24), "{}", counter.file);
            assert_eq!(spec.codec, "mjpeg", "{}", counter.file);
            assert_eq!(spec.frame_rate, original.frame_rate, "{}", counter.file);
            assert_eq!(spec.frames, original.frames, "{}", counter.file);
            assert_eq!(spec.duration, original.duration, "{}", counter.file);

            let stream = plain.open(&proxy, nv12()).unwrap();
            // A stream of Frames says nothing of sound, and a Proxy has none.
            let silent = Some(VideoSound::Silent { note: None });
            assert_eq!(spec.sound, silent, "{}", counter.file);
            let shown = VideoSpec {
                sound: None,
                ..spec
            };
            assert_eq!(video_spec(stream.spec()), &shown, "{}", counter.file);
            let frames = drain(stream);
            for frame in &frames {
                assert_eq!(frame.format, PixelFormat::Nv12);
                assert_eq!((frame.width, frame.height), (32, 24));
                assert_eq!(frame.data.len(), PixelFormat::Nv12.frame_len(32, 24));
            }
            let pts: Vec<Rational> = frames.iter().map(|frame| frame.pts).collect();
            assert_eq!(pts, original_pts, "{}", counter.file);
        }
    }

    #[test]
    fn a_proxy_stream_seeks_and_holds_the_last_frame_like_the_original() {
        for counter in COUNTERS {
            let cache = tempfile::tempdir().unwrap();
            let reader = cached_reader(cache.path());
            let source = fixture(counter.file);
            let blob = blob_of(&source);
            let original_spec = reader.probe(&source).unwrap();
            let original = video_spec(&original_spec).clone();
            let original_frames = every_frame(&reader, &source);
            let original_pts: Vec<Rational> =
                original_frames.iter().map(|frame| frame.pts).collect();

            reader.playback_missed_deadline(&source, &blob);
            wait_for_proxy(&reader, &blob);

            let opened = reader
                .open_for_playback(&source, &blob, nv12(), (32, 24))
                .unwrap();
            assert!(opened.proxy, "{}", counter.file);
            let mut stream = opened.stream;
            assert!(
                matches!(
                    stream.seek(r(-1, 24)),
                    Err(MediaError::InvalidRequest { .. })
                ),
                "{}",
                counter.file
            );

            stream.seek(counter.middle(5)).unwrap();
            let frame = stream.next_frame().unwrap().expect("a frame");
            assert_eq!(frame.pts, original_pts[5], "{}", counter.file);
            let next = stream.next_frame().unwrap().expect("a frame");
            assert_eq!(next.pts, original_pts[6], "{}", counter.file);

            stream.seek(counter.middle(2)).unwrap();
            let earlier = stream.next_frame().unwrap().expect("a frame");
            assert_eq!(earlier.pts, original_pts[2], "{}", counter.file);

            stream.seek(original.duration).unwrap();
            assert_eq!(stream.next_frame().unwrap(), None, "{}", counter.file);

            let held = stream.frame_at(r(90, 1)).unwrap().expect("the last frame");
            let last = original_pts.last().copied().unwrap();
            assert_eq!(held.pts, last, "{}", counter.file);
            assert_eq!((held.width, held.height), (32, 24), "{}", counter.file);
            assert_eq!(held.format, PixelFormat::Nv12);

            let middle = stream
                .frame_at(counter.middle(5))
                .unwrap()
                .expect("a frame");
            assert_eq!(middle.pts, original_pts[5], "{}", counter.file);
            assert!(
                matches!(
                    stream.frame_at(r(-1, 24)),
                    Err(MediaError::InvalidRequest { .. })
                ),
                "{}",
                counter.file
            );
        }
    }

    #[test]
    fn a_proxy_preserves_bt709_colour() {
        let source_dir = tempfile::tempdir().unwrap();
        let source = source_dir.path().join("bt709.mkv");
        let encoding = VideoEncoding {
            codec: VideoCodec::Ffv1,
            width: 64,
            height: 48,
            frame_rate: r(24, 1),
            format: PixelFormat::Nv12,
            color: ColorMeta {
                matrix: YuvMatrix::Bt709,
                range: ColorRange::Limited,
            },
        };
        let frame_quadrants = [
            QUADRANTS,
            [QUADRANTS[2], QUADRANTS[3], QUADRANTS[1], QUADRANTS[0]],
        ];
        let mut sink = Writer::new().create(&source, &encoding).unwrap();
        for (index, quadrants) in frame_quadrants.into_iter().enumerate() {
            let pts = r(index as i64, 24);
            sink.write_frame(&bt709_quadrant_frame(pts, quadrants))
                .unwrap();
        }
        sink.finish().unwrap();

        let blob = blob_of(&source);
        let cache = tempfile::tempdir().unwrap();
        let reader = cached_reader(cache.path());
        let mut original_stream = reader.open(&source, nv12()).unwrap();
        let original_frames = drain(reader.open(&source, nv12()).unwrap());

        reader.playback_missed_deadline(&source, &blob);
        wait_for_proxy(&reader, &blob);
        assert!(reader.proxy_ready(&blob));

        let opened = reader
            .open_for_playback(&source, &blob, nv12(), (32, 24))
            .unwrap();
        assert!(opened.proxy, "the ready proxy is used");
        let proxy_frames = drain(opened.stream);

        assert_eq!(original_frames.len(), 2);
        assert_eq!(proxy_frames.len(), original_frames.len());
        for (index, (original, proxy)) in original_frames.iter().zip(&proxy_frames).enumerate() {
            let original_pts = original_stream
                .frame_at(r(index as i64, 24))
                .unwrap()
                .expect("the original frame")
                .pts;
            assert_eq!(original.pts, original_pts);
            assert_eq!(proxy.pts, original_pts);
            assert_eq!(original.format, PixelFormat::Nv12);
            assert_eq!(proxy.format, PixelFormat::Nv12);
            assert_eq!((original.width, original.height), (64, 48));
            assert_eq!((proxy.width, proxy.height), (32, 24));
            assert_eq!(
                original.color,
                ColorMeta {
                    matrix: YuvMatrix::Bt709,
                    range: ColorRange::Limited,
                }
            );

            let original_rgb = nv12_quadrant_rgb_means(original);
            let proxy_rgb = nv12_quadrant_rgb_means(proxy);
            for quadrant in 0..4 {
                let expected_rgb = frame_quadrants[index][quadrant];
                for channel in 0..3 {
                    let expected = f64::from(expected_rgb[channel]);
                    assert!(
                        (original_rgb[quadrant][channel] - expected).abs() <= 2.0,
                        "frame {index} quadrant {quadrant} channel {channel}: \
                         original {:?} vs expected {expected_rgb:?}",
                        original_rgb[quadrant][channel],
                    );
                    assert!(
                        (proxy_rgb[quadrant][channel] - expected).abs() <= 10.0,
                        "frame {index} quadrant {quadrant} channel {channel}: \
                         proxy {:?} vs expected {expected_rgb:?}",
                        proxy_rgb[quadrant][channel],
                    );
                }
            }
        }
    }
}
