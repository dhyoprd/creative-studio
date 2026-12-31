//! Cutting a part out of a still, at full quality: what an Endpoint is sent
//! of a reference that has a crop, and what the engine itself looks at.

use crate::asset;
use crate::blobs::{BlobHash, BlobStore};
use crate::character::Crop;
use crate::compile::CacheKey;
use crate::exec::{ExecError, MediaRef};
use crate::map_frames::failed;
use crate::media::{Frame, FrameRequest, MediaReader, MediaWriter, PixelFormat};

/// What the cache knows the `crop` of the still `of` by.
pub(crate) fn key(of: &BlobHash, crop: Crop) -> CacheKey {
    let keyed = ("crop", 1, of, crop);
    let bytes = serde_json::to_vec(&keyed).expect("the keyed fields always serialise");
    CacheKey(BlobHash::of(&bytes))
}

/// Cuts `crop` out of `still`, whose blob is in `blobs`, and ingests it there
/// as a lossless still.
pub(crate) fn cut_out(
    blobs: &BlobStore,
    reader: &dyn MediaReader,
    writer: &dyn MediaWriter,
    still: &MediaRef,
    crop: Crop,
) -> Result<MediaRef, ExecError> {
    let whole = whole(blobs, reader, still)?;
    let cut = part(&whole, crop).ok_or_else(|| {
        let (width, height) = (whole.width, whole.height);
        ExecError::failed(format!(
            "the crop {crop} is not inside the {width}x{height} image"
        ))
    })?;
    keep(blobs, reader, writer, cut)
}

/// Cuts `crop` out of a `frame` in RGB or RGBA and ingests it into `blobs` as
/// a lossless still.
pub(crate) fn cut_from(
    blobs: &BlobStore,
    reader: &dyn MediaReader,
    writer: &dyn MediaWriter,
    frame: &Frame,
    crop: Crop,
) -> Result<MediaRef, ExecError> {
    let cut = part(frame, crop)
        .ok_or_else(|| ExecError::failed(format!("the crop {crop} is not inside the Frame")))?;
    keep(blobs, reader, writer, cut)
}

/// Ingests `cut` into `blobs` as a lossless still.
fn keep(
    blobs: &BlobStore,
    reader: &dyn MediaReader,
    writer: &dyn MediaWriter,
    cut: Frame,
) -> Result<MediaRef, ExecError> {
    // Dropped with everything in it, however this ends.
    let workspace = blobs.workspace().map_err(failed("make a workspace"))?;
    let file = workspace.path().join("crop.png");
    writer
        .write_still(&file, &without_unused_alpha(cut))
        .map_err(failed("write the crop"))?;
    let ingested = asset::ingest(blobs, reader, &file).map_err(failed("ingest the crop"))?;
    Ok(MediaRef {
        blob: ingested.blob,
        spec: ingested.spec,
    })
}

/// All of `still`, at its own size and with any alpha it has.
fn whole(
    blobs: &BlobStore,
    reader: &dyn MediaReader,
    still: &MediaRef,
) -> Result<Frame, ExecError> {
    let request = FrameRequest::new(PixelFormat::Rgba8);
    let mut frames = reader
        .open(&blobs.path(&still.blob), request)
        .map_err(failed("open the image"))?;
    let frame = frames.next_frame().map_err(failed("decode the image"))?;
    frame.ok_or_else(|| ExecError::failed("the image has no picture"))
}

/// The `crop` of an RGB or RGBA `frame`, or `None` if it isn't all inside it.
fn part(frame: &Frame, crop: Crop) -> Option<Frame> {
    let inside =
        |from: u32, len: u32, all: u32| from.checked_add(len).is_some_and(|end| end <= all);
    if !inside(crop.x, crop.width, frame.width) || !inside(crop.y, crop.height, frame.height) {
        return None;
    }
    let bytes = |pixels: u32| pixels as usize * pixel_len(frame);
    let lines = frame.data.chunks_exact(bytes(frame.width));
    let lines = lines.skip(crop.y as usize).take(crop.height as usize);
    let cut = lines.flat_map(|line| &line[bytes(crop.x)..bytes(crop.x + crop.width)]);
    Some(Frame {
        width: crop.width,
        height: crop.height,
        data: cut.copied().collect(),
        ..*frame
    })
}

/// How many bytes a pixel of `frame` has.
fn pixel_len(frame: &Frame) -> usize {
    match frame.format {
        PixelFormat::Rgba8 => 4,
        _ => 3,
    }
}

/// A `frame` as RGB if it is opaque everywhere, as a photo is: not
/// every Model takes an image with alpha.
fn without_unused_alpha(frame: Frame) -> Frame {
    let pixels = || frame.data.chunks_exact(4);
    if pixel_len(&frame) != 4 || pixels().any(|pixel| pixel[3] != u8::MAX) {
        return frame;
    }
    let data = pixels().flat_map(|pixel| &pixel[..3]).copied().collect();
    Frame {
        format: PixelFormat::Rgb8,
        data,
        ..frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{ColorMeta, ColorRange, YuvMatrix};
    use crate::time::Rational;

    /// A 4×3 picture whose pixel at (x, y) is (x, y, 7) with `alpha`.
    fn picture(alpha: u8) -> Frame {
        let pixels = (0..3).flat_map(|y| (0..4).map(move |x| [x, y, 7, alpha]));
        Frame {
            pts: Rational::ZERO,
            width: 4,
            height: 3,
            format: PixelFormat::Rgba8,
            color: ColorMeta {
                matrix: YuvMatrix::Bt601,
                range: ColorRange::Full,
            },
            data: pixels.flatten().collect(),
        }
    }

    fn at(x: u32, y: u32, width: u32, height: u32) -> Crop {
        Crop {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn a_part_is_the_very_pixels_inside_it() {
        let cut = part(&picture(255), at(1, 1, 2, 2)).unwrap();

        assert_eq!((cut.width, cut.height), (2, 2));
        let cut = without_unused_alpha(cut);
        assert_eq!(cut.format, PixelFormat::Rgb8);
        assert_eq!(cut.data, [1, 1, 7, 2, 1, 7, 1, 2, 7, 2, 2, 7]);

        let all = part(&picture(9), at(0, 0, 4, 3)).unwrap();
        assert_eq!(without_unused_alpha(all), picture(9), "with its alpha");
    }

    #[test]
    fn nothing_is_cut_from_outside() {
        for outside in [at(3, 0, 2, 1), at(0, 3, 1, 1), at(u32::MAX, 0, 2, 1)] {
            assert_eq!(part(&picture(255), outside), None, "{outside}");
        }
    }

    #[test]
    fn a_key_tells_images_and_crops_apart() {
        let (one, other) = (BlobHash::of(b"one"), BlobHash::of(b"other"));
        let first = key(&one, at(0, 0, 2, 2));
        assert_eq!(first, key(&one, at(0, 0, 2, 2)));
        assert_ne!(first, key(&other, at(0, 0, 2, 2)));
        assert_ne!(first, key(&one, at(0, 0, 2, 1)));
    }
}
