//! Encoding decoded frames as JPEG, for previews and frame subscriptions.

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{ExtendedColorType, ImageEncoder, RgbImage};
use studio_core::{Frame, MediaError, PixelFormat};

/// A JPEG-encoded picture, in tightly packed encoded bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JpegImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// Encodes `frame` as JPEG at `quality` (1 to 100), scaled down to fit
/// `max_size` (width, height) when given while keeping its aspect ratio and
/// never upscaling. Accepts [`PixelFormat::Rgba8`] and [`PixelFormat::Rgb8`];
/// RGBA frames drop their alpha.
pub fn encode_jpeg(
    frame: &Frame,
    max_size: Option<(u32, u32)>,
    quality: u8,
) -> Result<JpegImage, MediaError> {
    if !(1..=100).contains(&quality) {
        return Err(MediaError::InvalidRequest {
            reason: format!("JPEG quality must be 1 to 100, not {quality}"),
        });
    }
    let bytes_per_pixel = match frame.format {
        PixelFormat::Rgba8 => 4,
        PixelFormat::Rgb8 => 3,
        other => {
            return Err(MediaError::Unsupported {
                reason: format!("JPEG encoding needs Rgba8 or Rgb8 frames, not {other:?}"),
            });
        }
    };
    if frame.width == 0 || frame.height == 0 {
        return Err(MediaError::InvalidRequest {
            reason: format!(
                "cannot encode a {}x{} frame as JPEG",
                frame.width, frame.height
            ),
        });
    }
    let expected = (frame.width as usize)
        .checked_mul(frame.height as usize)
        .and_then(|pixels| pixels.checked_mul(bytes_per_pixel));
    if expected != Some(frame.data.len()) {
        let expected =
            expected.map_or_else(|| "an unrepresentable size".to_owned(), |n| n.to_string());
        return Err(MediaError::InvalidRequest {
            reason: format!(
                "a {}x{} {:?} frame has {} bytes, expected {expected}",
                frame.width,
                frame.height,
                frame.format,
                frame.data.len()
            ),
        });
    }

    let rgb: Vec<u8> = match frame.format {
        PixelFormat::Rgba8 => {
            let mut rgb = Vec::with_capacity(frame.width as usize * frame.height as usize * 3);
            for pixel in frame.data.chunks_exact(4) {
                rgb.extend_from_slice(&pixel[..3]);
            }
            rgb
        }
        PixelFormat::Rgb8 => frame.data.clone(),
        _ => unreachable!("formats were checked above"),
    };
    let image =
        RgbImage::from_raw(frame.width, frame.height, rgb).expect("data length was validated");
    let (out_w, out_h) = fit(frame.width, frame.height, max_size);
    let resized;
    let image = if (out_w, out_h) == (frame.width, frame.height) {
        &image
    } else {
        resized = image::imageops::resize(&image, out_w, out_h, FilterType::Triangle);
        &resized
    };

    let mut data = Vec::new();
    JpegEncoder::new_with_quality(&mut data, quality)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            ExtendedColorType::Rgb8,
        )
        .map_err(|error| MediaError::Encode {
            reason: format!("JPEG encoding failed: {error}"),
        })?;
    Ok(JpegImage {
        width: image.width(),
        height: image.height(),
        data,
    })
}

/// The largest size within `max` that keeps `width`:`height`, never larger
/// than the source. Matches `libav/scale.rs`'s rounding.
fn fit(width: u32, height: u32, max: Option<(u32, u32)>) -> (u32, u32) {
    let Some((max_w, max_h)) = max else {
        return (width, height);
    };
    let (w, h) = (i64::from(width), i64::from(height));
    let (mw, mh) = (i64::from(max_w).max(1), i64::from(max_h).max(1));
    if w <= mw && h <= mh {
        return (width, height);
    }
    // Width-limited when w/h >= mw/mh; round the other side to nearest.
    let (out_w, out_h) = if w * mh >= h * mw {
        (mw, ((h * mw * 2 + w) / (w * 2)).max(1))
    } else {
        (((w * mh * 2 + h) / (h * 2)).max(1), mh)
    };
    // Both are at most the source's size, which fits a u32.
    (out_w as u32, out_h as u32)
}
