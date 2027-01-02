//! Stills through the pure-Rust `image` crate (ADR-0015), and through libav
//! those that hold real brightness.

use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

use image::codecs::png::PngEncoder;
use image::{DynamicImage, ExtendedColorType, ImageEncoder, ImageFormat, ImageReader};
use studio_core::{
    ColorMeta, ColorRange, Frame, FrameRequest, FrameStream, ImageSpec, MediaError, MediaSpec,
    PixelFormat, Rational, YuvMatrix,
};

use crate::bright::BrightCodec;
use crate::libav::{Converter, Picture};
use crate::linear::LinearPicture;

/// A decoded still.
pub(crate) struct Still {
    spec: MediaSpec,
    pixels: Pixels,
}

enum Pixels {
    /// As bright as a screen gets.
    Screen(DynamicImage),
    /// As bright as it is.
    Bright(LinearPicture),
}

impl Still {
    /// Decodes `file` if its content is a still format this engine reads,
    /// whatever its name. `None` means it is not a still, not that it failed.
    pub(crate) fn decode(file: &Path) -> Result<Option<Still>, MediaError> {
        let unreadable = |error: std::io::Error| MediaError::Unreadable {
            reason: error.to_string(),
        };
        let mut file = BufReader::new(File::open(file).map_err(unreadable)?);
        let mut head = Vec::new();
        (&mut file)
            .take(16)
            .read_to_end(&mut head)
            .map_err(unreadable)?;
        file.rewind().map_err(unreadable)?;
        if let Some(codec) = BrightCodec::of(&head) {
            let most = BrightCodec::most_bytes();
            let mut bytes = Vec::new();
            (file.take(most + 1).read_to_end(&mut bytes)).map_err(unreadable)?;
            if bytes.len() as u64 > most {
                return Err(MediaError::Unsupported {
                    reason: format!("it has more than {} GB, which no picture takes", most >> 30),
                });
            }
            let picture = codec.decode(&bytes)?;
            return Ok(Some(Still {
                spec: spec(picture.width, picture.height, codec.name()),
                pixels: Pixels::Bright(picture),
            }));
        }
        let reader = ImageReader::new(file)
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
        Ok(Some(Still {
            spec: spec(image.width(), image.height(), codec),
            pixels: Pixels::of(image),
        }))
    }

    pub(crate) fn spec(&self) -> &MediaSpec {
        &self.spec
    }
}

fn spec(width: u32, height: u32, codec: &str) -> MediaSpec {
    MediaSpec::Image(ImageSpec {
        width,
        height,
        codec: codec.to_owned(),
    })
}

/// Writes `frame` to `file` as a PNG, which keeps every sample as it is.
pub(crate) fn write(file: &Path, frame: &Frame) -> Result<(), MediaError> {
    let color = match frame.format {
        PixelFormat::Rgb8 => ExtendedColorType::Rgb8,
        PixelFormat::Rgba8 => ExtendedColorType::Rgba8,
        PixelFormat::Gray8 => ExtendedColorType::L8,
        PixelFormat::Nv12 | PixelFormat::P010 | PixelFormat::RgbaF32 => {
            return Err(MediaError::Unsupported {
                reason: format!(
                    "a still keeps 8-bit samples of RGB or grey, and a {:?} frame has none",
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

impl Pixels {
    fn of(image: DynamicImage) -> Pixels {
        match image {
            // Numbers are only written of light: nothing else goes beyond white.
            DynamicImage::ImageRgb32F(_) | DynamicImage::ImageRgba32F(_) => {
                let (width, height) = (image.width(), image.height());
                let samples = image.into_rgba32f().into_raw();
                let pixels = samples.as_chunks::<4>().0.to_vec();
                Pixels::Bright(LinearPicture::new(width, height, pixels))
            }
            image => Pixels::Screen(image),
        }
    }

    /// The picture in the layout and the size of `request`.
    fn into_asked(self, request: FrameRequest) -> Result<Picture, MediaError> {
        match request.format {
            PixelFormat::RgbaF32 => Ok(self.into_light(request.max_size)),
            _ => self.for_a_screen(request),
        }
    }

    fn into_light(self, max_size: Option<(u32, u32)>) -> Picture {
        let picture = match self {
            Pixels::Screen(image) => {
                let (width, height) = (image.width(), image.height());
                LinearPicture::of_srgb(width, height, &image.into_rgba32f())
            }
            Pixels::Bright(picture) => picture,
        };
        let picture = picture.within(max_size);
        Picture {
            width: picture.width,
            height: picture.height,
            color: ColorMeta {
                matrix: YuvMatrix::Bt601,
                range: ColorRange::Full,
            },
            data: picture.samples(),
        }
    }

    fn for_a_screen(self, request: FrameRequest) -> Result<Picture, MediaError> {
        let (width, height, rgba) = match self {
            Pixels::Screen(image) => (image.width(), image.height(), image.into_rgba8().into_raw()),
            Pixels::Bright(picture) => {
                // While it is light: a lamp of one pixel shines on its
                // neighbours.
                let picture = picture.within(request.max_size);
                (picture.width, picture.height, picture.rgba())
            }
        };
        Converter::new(request).rgba(width, height, &rgba)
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
        let picture = still.pixels.into_asked(request)?;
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
