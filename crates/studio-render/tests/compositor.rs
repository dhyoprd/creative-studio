//! The cuts-only compositor and its `HostStager`, on whatever adapter the
//! machine has: CI runs them on a software one.

use studio_core::{
    ColorMeta, ColorRange, Device, Format, Frame, HostStager, PixelFormat, PreviewSink, Rational,
    TensorHandle, YuvMatrix,
};
use studio_render::{HeadlessPreviews, RenderError, Renderer};

const BLACK: [u8; 3] = [16, 128, 128];

/// An NV12 frame of one flat `[y, u, v]` colour.
fn flat(width: u32, height: u32, [y, u, v]: [u8; 3]) -> Frame {
    let luma = (width * height) as usize;
    let mut data = vec![y; luma];
    for _ in 0..width.div_ceil(2) * height.div_ceil(2) {
        data.extend_from_slice(&[u, v]);
    }
    Frame {
        pts: Rational::ZERO,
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

/// Composites `layer` at `width`x`height` and reads the NV12 back.
fn composite(width: u32, height: u32, layer: Option<&Frame>) -> Vec<u8> {
    let renderer = Renderer::new();
    let mut compositor = renderer
        .compositor(Format::new(width, height).unwrap())
        .unwrap();
    let tensor = compositor.composite(layer).unwrap();
    assert!(renderer.stages(&tensor.device));
    let bytes = renderer
        .to_host(&tensor)
        .unwrap()
        .into_host_bytes()
        .unwrap();
    assert_eq!(bytes.len(), PixelFormat::Nv12.frame_len(width, height));
    bytes
}

/// The `[y, u, v]` of pixel (`x`, `y`) of a `width`x`height` NV12 frame.
fn pixel(data: &[u8], width: u32, height: u32, x: u32, y: u32) -> [u8; 3] {
    let chroma = (width * height + (y / 2) * 2 * width.div_ceil(2) + (x / 2) * 2) as usize;
    [
        data[(y * width + x) as usize],
        data[chroma],
        data[chroma + 1],
    ]
}

fn close(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 2)
}

#[track_caller]
fn assert_region(
    data: &[u8],
    (width, height): (u32, u32),
    rows: std::ops::Range<u32>,
    want: [u8; 3],
) {
    for y in rows {
        for x in 0..width {
            let got = pixel(data, width, height, x, y);
            assert!(close(got, want), "({x}, {y}) is {got:?}, not {want:?}");
        }
    }
}

#[test]
fn a_layer_of_the_output_size_keeps_its_colours() {
    for colour in [[120, 110, 170], [16, 128, 128], [235, 128, 128]] {
        // Odd sizes have chroma planes that round up.
        let out = composite(65, 47, Some(&flat(65, 47, colour)));

        assert_region(&out, (65, 47), 0..47, colour);
    }
}

#[test]
fn no_layer_is_black() {
    let out = composite(64, 48, None);

    assert_region(&out, (64, 48), 0..48, BLACK);
}

#[test]
fn a_layer_of_another_shape_is_fitted_whole_and_centred_on_black() {
    let colour = [120, 110, 170];

    let out = composite(64, 64, Some(&flat(128, 64, colour)));

    assert_region(&out, (64, 64), 0..16, BLACK);
    assert_region(&out, (64, 64), 16..48, colour);
    assert_region(&out, (64, 64), 48..64, BLACK);
}

/// An odd-sized source's chroma plane reaches one luma pixel past its edge;
/// each sample must still land on the pixels it covers.
#[test]
fn an_odd_sized_layer_keeps_its_chroma_in_place() {
    let graded = |width: u32| {
        let mut frame = flat(width, width, [120, 128, 128]);
        let chroma = &mut frame.data[(width * width) as usize..];
        for (i, pair) in chroma.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            pair[0] = 90 + 8 * (i % 8) as u8;
        }
        frame
    };

    let even = composite(16, 16, Some(&graded(16)));
    let odd = composite(15, 15, Some(&graded(15)));

    // All but the last row and column of blocks, which the edge clamps.
    for y in 0..14 {
        for x in 0..14 {
            let (want, got) = (pixel(&even, 16, 16, x, y), pixel(&odd, 15, 15, x, y));
            assert!(close(got, want), "({x}, {y}) is {got:?}, not {want:?}");
        }
    }
}

#[test]
fn a_size_the_device_cannot_hold_is_refused() {
    let renderer = Renderer::new();

    let refused = renderer.compositor(Format::new(1 << 20, 1 << 20).unwrap());

    assert!(matches!(refused, Err(RenderError::Unsupported { .. })));
}

#[test]
fn a_stager_leaves_tensors_it_does_not_own() {
    let renderer = Renderer::new();
    let other = Renderer::new();
    let mut compositor = other.compositor(Format::new(64, 64).unwrap()).unwrap();
    let tensor = compositor.composite(None).unwrap();

    assert!(!renderer.stages(&tensor.device));
    assert!(!renderer.stages(&Device::Cpu));
    assert!(renderer.to_host(&tensor).is_err());
    assert!(renderer.to_host(&TensorHandle::host(vec![0])).is_err());
}

#[test]
fn a_headless_preview_sink_keeps_each_streams_latest_frame() {
    let previews = HeadlessPreviews::new();
    let (first, second) = (previews.open_stream(), previews.open_stream());
    assert_ne!(first, second);
    assert_eq!(previews.latest(first), None);

    previews.push(first, &flat(4, 4, [1, 2, 3]));
    previews.push(first, &flat(4, 4, [4, 5, 6]));

    assert_eq!(previews.latest(first), Some(flat(4, 4, [4, 5, 6])));
    assert_eq!(previews.latest(second), None);
}
