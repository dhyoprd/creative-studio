//! Stills through the pure-Rust `image` crate (ADR-0015).

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use image::{ImageFormat, ImageReader};
use studio_core::{Frame, FrameRequest, FrameStream, ImageSpec, MediaError, MediaSpec, Rational};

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
