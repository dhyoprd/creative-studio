//! Stills through the pure-Rust `image` crate (ADR-0015).

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder, ImageFormat, ImageReader};
use studio_core::{
    Frame, FrameRequest, FrameStream, ImageSpec, MediaError, MediaSpec, PixelFormat, Rational,
};

use crate::libav::Converter;

/// A decoded still, as packed RGBA.
pub(crate) struct Still {
    spec: MediaSpec,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Still {
    /// Decodes `file` if its content is a still format this engine reads,
    /// whatever its name. `None` means it is not a still, not that it failed.
    pub(crate) fn decode(file: &Path) -> Result<Option<Still>, MediaError> {
        let unreadable = |error: std::io::Error| MediaError::Unreadable {
            reason: error.to_string(),
        };
        let reader = ImageReader::new(BufReader::new(File::open(file).map_err(unreadable)?))
            .with_guessed_format()
            .map_err(unreadable)?;
        let codec = match reader.format() {
            Some(ImageFormat::Png) => "png",
            Some(ImageFormat::Jpeg) => "jpeg",
            Some(ImageFormat::WebP) => "webp",
            Some(ImageFormat::Tiff) => "tiff",
            Some(ImageFormat::Bmp) => "bmp",
            _ => return Ok(None),
        };
        let image = reader.decode().map_err(|error| MediaError::Unsupported {
            reason: format!("it looks like {codec} but does not decode: {error}"),
        })?;
        let (width, height) = (image.width(), image.height());
        Ok(Some(Still {
            spec: MediaSpec::Image(ImageSpec {
                width,
                height,
                codec: codec.to_owned(),
            }),
            width,
            height,
            rgba: image.into_rgba8().into_raw(),
        }))
    }

    pub(crate) fn spec(&self) -> &MediaSpec {
        &self.spec
    }
}

/// Writes `frame` to `file` as a PNG, which keeps every sample as it is.
pub(crate) fn write(file: &Path, frame: &Frame) -> Result<(), MediaError> {
    let color = match frame.format {
        PixelFormat::Rgb8 => ExtendedColorType::Rgb8,
        PixelFormat::Rgba8 => ExtendedColorType::Rgba8,
        PixelFormat::Nv12 | PixelFormat::P010 => {
            return Err(MediaError::Unsupported {
                reason: format!(
                    "a still keeps RGB samples, and a {:?} frame has none",
                    frame.format
                ),
            });
        }
    };
    let expected = frame.format.frame_len(frame.width, frame.height);
    if expected == 0 || frame.data.len() != expected {
        return Err(MediaError::InvalidRequest {
            reason: format!(
                "a {}x{} frame of {} bytes is not a still",
                frame.width,
                frame.height,
                frame.data.len()
            ),
        });
    }
    // Encoded in full first, so a frame that can't be leaves no file.
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&frame.data, frame.width, frame.height, color)
        .map_err(|error| MediaError::Encode {
            reason: error.to_string(),
        })?;
    std::fs::write(file, png).map_err(|error| {
        // Whatever was written of it, if anything was.
        let _ = std::fs::remove_file(file);
        MediaError::Encode {
            reason: error.to_string(),
        }
    })
}

/// A still's one frame, shown at every time.
pub(crate) struct StillStream {
    spec: MediaSpec,
    frame: Frame,
    shown: bool,
}

impl StillStream {
    pub(crate) fn new(still: Still, request: FrameRequest) -> Result<StillStream, MediaError> {
        let picture = Converter::new(request).rgba(still.width, still.height, &still.rgba)?;
        Ok(StillStream {
            spec: still.spec,
            frame: Frame {
                pts: Rational::ZERO,
                width: picture.width,
                height: picture.height,
                format: request.format,
                color: picture.color,
                data: picture.data,
            },
            shown: false,
        })
    }
}

impl FrameStream for StillStream {
    fn spec(&self) -> &MediaSpec {
        &self.spec
    }

    fn seek(&mut self, time: Rational) -> Result<(), MediaError> {
        crate::reader::check_seek(time)?;
        self.shown = false;
        Ok(())
    }

    fn frame_at(&mut self, time: Rational) -> Result<Option<Frame>, MediaError> {
        self.seek(time)?;
        self.next_frame()
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, MediaError> {
        if std::mem::replace(&mut self.shown, true) {
            return Ok(None);
        }
        Ok(Some(self.frame.clone()))
    }
}
