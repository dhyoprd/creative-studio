//! The `PreviewSink` contract of `studio-render`'s texture registry
//! (ADR-0011), on whatever adapter the machine has: CI runs it on a
//! software one. Every picture is judged by reading the registry's latest
//! presented Frame back, never by looking inside the renderer.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use studio_core::{
    ColorMeta, ColorRange, Frame, FrameStreamId, PixelFormat, PreviewSink, Rational, YuvMatrix,
};
use studio_render::TextureRegistry;

const HD: ColorMeta = ColorMeta {
    matrix: YuvMatrix::Bt709,
    range: ColorRange::Limited,
};

fn frame(width: u32, height: u32, format: PixelFormat, data: Vec<u8>) -> Frame {
    assert_eq!(data.len(), format.frame_len(width, height));
    Frame {
        pts: Rational::ZERO,
        width,
        height,
        format,
        color: ColorMeta {
            range: match format {
                PixelFormat::Nv12 | PixelFormat::P010 => ColorRange::Limited,
                _ => ColorRange::Full,
            },
            ..HD
        },
        data,
    }
}

/// A picture of one flat RGB colour.
fn flat_rgb(width: u32, height: u32, rgb: [u8; 3]) -> Frame {
    let data = (0..width * height).flat_map(|_| rgb).collect();
    frame(width, height, PixelFormat::Rgb8, data)
}

/// An NV12 picture of one flat `[y, u, v]` colour.
fn flat_nv12(width: u32, height: u32, [y, u, v]: [u8; 3]) -> Frame {
    let mut data = vec![y; (width * height) as usize];
    for _ in 0..width.div_ceil(2) * height.div_ceil(2) {
        data.extend_from_slice(&[u, v]);
    }
    frame(width, height, PixelFormat::Nv12, data)
}

/// A P010 picture of one flat `[y, u, v]` colour, given as 10-bit values.
fn flat_p010(width: u32, height: u32, [y, u, v]: [u16; 3]) -> Frame {
    let word = |sample: u16| (sample << 6).to_le_bytes();
    let mut data: Vec<u8> = (0..width * height).flat_map(|_| word(y)).collect();
    for _ in 0..width.div_ceil(2) * height.div_ceil(2) {
        data.extend(word(u));
        data.extend(word(v));
    }
    frame(width, height, PixelFormat::P010, data)
}

/// The RGBA of pixel (`x`, `y`) of a read-back Frame.
fn at(frame: &Frame, x: u32, y: u32) -> [u8; 4] {
    assert_eq!(frame.format, PixelFormat::Rgba8);
    let i = ((y * frame.width + x) * 4) as usize;
    frame.data[i..i + 4].try_into().unwrap()
}

fn near(got: [u8; 4], want: [u8; 4], by: u8) -> bool {
    got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= by)
}

/// Pushes `frame` to a stream of its own and reads back what is shown.
fn shown(registry: &TextureRegistry, frame: &Frame) -> Frame {
    let stream = registry.open_stream();
    registry.push(stream, frame);
    registry.read_back(stream).expect("a presented Frame")
}

#[test]
fn a_stream_has_three_display_textures_made_once_however_many_frames_it_shows() {
    let registry = TextureRegistry::new();
    let stream = registry.open_stream();
    assert!(registry.ring(stream).is_none(), "nothing is shown yet");

    registry.push(stream, &flat_rgb(32, 18, [10, 20, 30]));
    let ring = registry.ring(stream).expect("a ring once a Frame is shown");
    let made: Vec<wgpu::Texture> = ring.textures().to_vec();
    assert_eq!(made.len(), 3);
    assert!(made[0] != made[1] && made[1] != made[2] && made[0] != made[2]);
    assert!(ring.textures().iter().all(|texture| {
        texture.format() == wgpu::TextureFormat::Rgba8Unorm
            && (texture.width(), texture.height()) == (32, 18)
    }));

    let mut slots = Vec::new();
    for shade in 0..7 {
        registry.push(stream, &flat_rgb(32, 18, [shade * 30, 0, 0]));
        slots.push(ring.latest().expect("a presented slot"));
    }

    let after = registry.ring(stream).unwrap().textures().to_vec();
    assert_eq!(after, made, "the same three textures throughout");
    assert!(slots.windows(2).all(|pair| pair[0] != pair[1]));
    assert!(slots.iter().all(|&slot| slot < 3));
}

/// Otherwise whoever counts what it is told of reads one Frame twice.
#[test]
fn a_watcher_hears_of_a_frame_before_anybody_reads_it_back() {
    let registry = Arc::new(TextureRegistry::new());
    let stream = registry.open_stream();
    let (read, reads) = mpsc::channel();
    let reads = std::sync::Mutex::new(reads);
    let early = Arc::new(AtomicUsize::new(0));
    registry.watch(stream, {
        let (registry, early) = (registry.clone(), early.clone());
        move || {
            let (registry, read) = (registry.clone(), read.clone());
            std::thread::spawn(move || read.send(registry.read_back(stream).is_some()));
            let read = reads.lock().unwrap();
            if read.recv_timeout(Duration::from_millis(200)).is_ok() {
                early.fetch_add(1, Ordering::Relaxed);
            }
        }
    });

    registry.push(stream, &flat_rgb(8, 8, [200, 0, 0]));

    assert_eq!(early.load(Ordering::Relaxed), 0);
    assert!(registry.read_back(stream).is_some());
}

#[test]
fn the_latest_frame_of_a_stream_reads_back_to_host_memory() {
    let registry = TextureRegistry::new();
    let stream = registry.open_stream();
    assert!(registry.read_back(stream).is_none());

    registry.push(stream, &flat_rgb(16, 8, [200, 100, 50]));
    let mut second = flat_rgb(16, 8, [10, 90, 250]);
    second.pts = Rational::new(1, 24).unwrap();
    registry.push(stream, &second);

    let latest = registry.read_back(stream).unwrap();
    assert_eq!((latest.width, latest.height), (16, 8));
    assert_eq!(latest.pts, Rational::new(1, 24).unwrap());
    assert_eq!(latest.data.len(), PixelFormat::Rgba8.frame_len(16, 8));
    assert!(near(at(&latest, 5, 3), [10, 90, 250, 255], 1));
}

#[test]
fn streams_show_their_own_frames_and_are_told_apart() {
    let registry = TextureRegistry::new();
    let (red, blue) = (registry.open_stream(), registry.open_stream());
    assert_ne!(red, blue);

    registry.push(red, &flat_rgb(8, 8, [255, 0, 0]));
    registry.push(blue, &flat_rgb(8, 8, [0, 0, 255]));

    assert!(near(
        at(&registry.read_back(red).unwrap(), 4, 4),
        [255, 0, 0, 255],
        1
    ));
    assert!(near(
        at(&registry.read_back(blue).unwrap(), 4, 4),
        [0, 0, 255, 255],
        1
    ));
    assert!(registry.read_back(FrameStreamId(9_999)).is_none());
}

#[test]
fn linear_light_is_tonemapped_to_srgb_and_clamped_for_sdr() {
    let registry = TextureRegistry::new();
    let stream = registry.open_stream();
    let pattern = [
        [0.0, 0.0, 0.0, 1.0],
        // sRGB 128 is this much light.
        [0.215_860_5, 0.215_860_5, 0.215_860_5, 1.0],
        [1.0, 1.0, 1.0, 1.0],
        // Below the transfer's linear toe: 12.92 times.
        [0.001, 0.0, 0.0, 1.0],
        // HDR highlights and negative light clamp.
        [4.0, -0.5, 0.0, 1.0],
        [0.0, 1.0, 0.0, 0.5],
    ];

    registry.present_linear(stream, 6, 1, &pattern).unwrap();

    let shown = registry.read_back(stream).unwrap();
    assert!(near(at(&shown, 0, 0), [0, 0, 0, 255], 0));
    assert!(near(at(&shown, 1, 0), [128, 128, 128, 255], 0));
    assert!(near(at(&shown, 2, 0), [255, 255, 255, 255], 0));
    assert!(near(at(&shown, 3, 0), [3, 0, 0, 255], 0));
    assert!(near(at(&shown, 4, 0), [255, 0, 0, 255], 0));
    assert!(near(at(&shown, 5, 0), [0, 255, 0, 128], 1));
}

#[test]
fn rgb_and_rgba_frames_show_as_they_are() {
    let registry = TextureRegistry::new();
    let rgb = shown(&registry, &flat_rgb(8, 8, [37, 128, 219]));
    assert!(near(at(&rgb, 4, 4), [37, 128, 219, 255], 1));

    let rgba = frame(2, 2, PixelFormat::Rgba8, [90, 60, 30, 255].repeat(4));
    assert!(near(
        at(&shown(&registry, &rgba), 1, 1),
        [90, 60, 30, 255],
        1
    ));
}

#[test]
fn a_frame_of_one_channel_shows_as_grey() {
    let registry = TextureRegistry::new();
    let grey = shown(
        &registry,
        &frame(3, 1, PixelFormat::Gray8, vec![0, 90, 255]),
    );
    for (x, light) in [0, 90, 255].into_iter().enumerate() {
        let here = at(&grey, x as u32, 0);
        assert!(near(here, [light, light, light, 255], 1), "{here:?}");
    }
}

/// One in linear light as what a screen makes of it.
#[test]
fn a_frame_in_linear_light_shows_what_a_screen_can_of_it() {
    let registry = TextureRegistry::new();
    let light = [40.0_f32, 0.215_860_5, 0.0, 1.0].map(f32::to_le_bytes);
    let linear = frame(2, 2, PixelFormat::RgbaF32, light.concat().repeat(4));
    assert!(near(
        at(&shown(&registry, &linear), 1, 1),
        [255, 128, 0, 255],
        1
    ));
}

#[test]
fn nv12_frames_are_converted_from_video_levels() {
    let registry = TextureRegistry::new();
    // Video black, mid grey and white, with neutral chroma.
    for (y, want) in [(16, 0), (126, 128), (235, 255)] {
        let shown = shown(&registry, &flat_nv12(16, 16, [y, 128, 128]));
        assert!(
            near(at(&shown, 8, 8), [want, want, want, 255], 1),
            "luma {y} shows as {:?}",
            at(&shown, 8, 8)
        );
    }
    // Red in BT.709 limited range: Y 63, U 102, V 240.
    let red = shown(&registry, &flat_nv12(16, 16, [63, 102, 240]));
    assert!(near(at(&red, 8, 8), [255, 0, 0, 255], 4));
}

#[test]
fn p010_frames_are_converted_like_nv12_from_their_ten_bits() {
    let registry = TextureRegistry::new();
    // 10-bit video black, mid grey and white, with neutral chroma.
    for (y, want) in [(64, 0), (504, 128), (940, 255)] {
        let shown = shown(&registry, &flat_p010(16, 16, [y, 512, 512]));
        assert!(near(at(&shown, 8, 8), [want, want, want, 255], 1));
    }
}

#[test]
fn a_frame_of_another_shape_is_fitted_whole_and_centred_on_black() {
    let registry = TextureRegistry::new();
    let stream = registry.open_stream();
    registry.push(stream, &flat_rgb(32, 16, [255, 255, 255]));
    let ring = registry.ring(stream).unwrap();
    let before = ring.textures()[0].clone();

    // Square, in a 2:1 ring: pillarboxed.
    registry.push(stream, &flat_rgb(16, 16, [255, 255, 255]));

    let shown = registry.read_back(stream).unwrap();
    assert_eq!((shown.width, shown.height), (32, 16));
    assert!(near(at(&shown, 16, 8), [255, 255, 255, 255], 1));
    assert!(near(at(&shown, 2, 8), [0, 0, 0, 255], 1));
    assert!(near(at(&shown, 29, 8), [0, 0, 0, 255], 1));
    assert_eq!(registry.ring(stream).unwrap().textures()[0], before);
}

#[test]
fn a_frame_the_renderer_cannot_show_leaves_the_stream_as_it_was() {
    let registry = TextureRegistry::new();
    let stream = registry.open_stream();
    registry.push(stream, &flat_rgb(8, 8, [255, 0, 0]));

    let missing_samples = Frame {
        data: vec![0; 3],
        ..flat_rgb(8, 8, [0, 0, 255])
    };
    assert!(registry.present(stream, &missing_samples).is_err());
    registry.push(stream, &missing_samples);

    assert!(near(
        at(&registry.read_back(stream).unwrap(), 4, 4),
        [255, 0, 0, 255],
        1
    ));
}

#[test]
fn a_repaint_is_requested_after_each_presented_frame() {
    let registry = TextureRegistry::new();
    let repaints = Arc::new(AtomicUsize::new(0));
    let counted = repaints.clone();
    registry.on_present(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    let stream = registry.open_stream();

    registry.push(stream, &flat_rgb(8, 8, [1, 2, 3]));
    assert_eq!(repaints.load(Ordering::SeqCst), 1);
    registry.push(stream, &flat_rgb(8, 8, [4, 5, 6]));
    assert_eq!(repaints.load(Ordering::SeqCst), 2);
}

#[test]
fn a_stream_still_shown_on_outlasts_the_newer_ones_left_idle() {
    let registry = TextureRegistry::new();
    let open = |shade| {
        let stream = registry.open_stream();
        registry.push(stream, &flat_rgb(4, 4, [shade, shade, shade]));
        stream
    };
    let playing = open(1);
    let idle = open(2);
    for _ in 1..TextureRegistry::MAX_STREAMS {
        registry.push(playing, &flat_rgb(4, 4, [1, 1, 1]));
        open(3);
    }

    assert!(registry.ring(playing).is_some());
    assert!(registry.ring(idle).is_none());
}

/// A paused playback shows one Frame, and stays in the Preview Viewport.
#[test]
fn a_stream_still_on_screen_outlasts_the_newer_ones_left_idle() {
    let registry = TextureRegistry::new();
    let paused = registry.open_stream();
    registry.push(paused, &flat_rgb(4, 4, [1, 1, 1]));
    for _ in 0..TextureRegistry::MAX_STREAMS {
        assert!(registry.ring(paused).is_some(), "it was let go of");
        let newer = registry.open_stream();
        registry.push(newer, &flat_rgb(4, 4, [2, 2, 2]));
    }

    assert!(registry.ring(paused).is_some());
}

#[test]
fn the_streams_longest_idle_are_let_go_so_previews_do_not_pile_up() {
    let registry = TextureRegistry::new();
    let first = registry.open_stream();
    registry.push(first, &flat_rgb(4, 4, [1, 1, 1]));
    let mut last = first;
    for _ in 0..TextureRegistry::MAX_STREAMS {
        last = registry.open_stream();
        registry.push(last, &flat_rgb(4, 4, [2, 2, 2]));
    }

    assert!(registry.ring(first).is_none());
    assert!(registry.read_back(first).is_none());
    assert!(registry.ring(last).is_some());
}
