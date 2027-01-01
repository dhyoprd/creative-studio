//! Panoramas of one even light with one small bright place, which files say in a few
//! words, as this crate can't decode pictures itself.

use std::path::Path;

use serde::{Deserialize, Serialize};
use studio_core::{
    ColorMeta, ColorRange, Frame, FrameRequest, FrameStream, ImageSpec, MediaError, MediaReader,
    MediaSpec, PixelFormat, Rational, YuvMatrix,
};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Panorama {
    pub width: u32,
    pub height: u32,
    /// From everywhere.
    pub even: f32,
    /// From the pixels from the first of `bright` on up to the second.
    pub light: f32,
    pub bright: [[u32; 2]; 2],
}

/// Reads files that hold a [`Panorama`].
pub struct Panoramas;

impl Panoramas {
    fn read(file: &Path) -> Result<Panorama, MediaError> {
        let bytes = std::fs::read(file).map_err(|error| MediaError::Unreadable {
            reason: error.to_string(),
        })?;
        serde_json::from_slice(&bytes).map_err(|error| MediaError::Decode {
            reason: error.to_string(),
        })
    }
}

impl MediaReader for Panoramas {
    fn probe(&self, file: &Path) -> Result<MediaSpec, MediaError> {
        let Panorama { width, height, .. } = Panoramas::read(file)?;
        Ok(MediaSpec::Image(ImageSpec {
            width,
            height,
            codec: "json".to_owned(),
        }))
    }

    fn open(&self, file: &Path, request: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
        assert_eq!(request.format, PixelFormat::RgbaF32);
        let panorama = Panoramas::read(file)?;
        let (width, height) = (panorama.width, panorama.height);
        let most = request.max_size.expect("no GPU takes every size");
        assert!(width <= most.0 && height <= most.1);
        let [from, to] = panorama.bright;
        let places = (0..height).flat_map(|y| (0..width).map(move |x| [x, y]));
        let pixels = places.flat_map(|at| {
            let is_bright = (0..2).all(|i| (from[i]..to[i]).contains(&at[i]));
            let light = if is_bright {
                panorama.light
            } else {
                panorama.even
            };
            [light, light, light, 1.0]
        });
        let frame = Frame {
            pts: Rational::ZERO,
            width,
            height,
            format: PixelFormat::RgbaF32,
            color: ColorMeta {
                matrix: YuvMatrix::Bt709,
                range: ColorRange::Full,
            },
            data: pixels.flat_map(f32::to_le_bytes).collect(),
        };
        Ok(Box::new(Still {
            spec: self.probe(file)?,
            frame: Some(frame),
        }))
    }
}

struct Still {
    spec: MediaSpec,
    frame: Option<Frame>,
}

impl FrameStream for Still {
    fn spec(&self) -> &MediaSpec {
        &self.spec
    }

    fn seek(&mut self, _: Rational) -> Result<(), MediaError> {
        Ok(())
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, MediaError> {
        Ok(self.frame.take())
    }

    fn frame_at(&mut self, _: Rational) -> Result<Option<Frame>, MediaError> {
        self.next_frame()
    }
}
