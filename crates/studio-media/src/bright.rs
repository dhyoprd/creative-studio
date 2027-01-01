//! Pictures that hold real brightness: OpenEXR and Radiance's `.hdr`. libav
//! decodes their samples and little else, so what they say of themselves is
//! read here: which of their channels are the picture, what their colours are,
//! and whether any of it is missing.

mod colors;
mod openexr;
mod radiance;

use studio_core::MediaError;

use self::colors::Matrix;
use crate::libav::{MAX_PICTURE_PIXELS, PictureCodec, decode_picture};
use crate::linear::LinearPicture;

/// Which of them a file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BrightCodec {
    OpenExr,
    Radiance,
}

/// What a file says of its picture.
struct Header {
    codec: PictureCodec,
    /// What makes its samples the light that was there, if anything has to.
    scale: [f32; 3],
    /// What makes its colours BT.709's, if they aren't.
    to_bt709: Option<Matrix>,
}

impl BrightCodec {
    /// Which of them `head`, the first bytes of a file, begins, if any.
    pub(crate) fn of(head: &[u8]) -> Option<BrightCodec> {
        if head.starts_with(&openexr::MAGIC) {
            return Some(BrightCodec::OpenExr);
        }
        let is_radiance = head.starts_with(b"#?RADIANCE\n") || head.starts_with(b"#?RGBE\n");
        is_radiance.then_some(BrightCodec::Radiance)
    }

    /// The name that an Asset of it shows.
    pub(crate) fn name(self) -> &'static str {
        match self {
            BrightCodec::OpenExr => "exr",
            BrightCodec::Radiance => "hdr",
        }
    }

    /// The most bytes that a file of it may have, which is more than the
    /// largest picture takes.
    pub(crate) fn most_bytes() -> u64 {
        MAX_PICTURE_PIXELS * 32
    }

    /// Decodes `file`, which is a whole picture of it.
    pub(crate) fn decode(self, file: &[u8]) -> Result<LinearPicture, MediaError> {
        let unsupported = |reason: String| MediaError::Unsupported { reason };
        let header = match self {
            BrightCodec::OpenExr => openexr::read(file),
            BrightCodec::Radiance => radiance::read(file),
        };
        let header = header.map_err(unsupported)?;
        let picture = decode_picture(&header.codec, self.name(), file)?;
        let [r_scale, g_scale, b_scale] = header.scale;
        Ok(picture.in_other_colors(|[r, g, b]| {
            let light = [r * r_scale, g * g_scale, b * b_scale];
            match &header.to_bt709 {
                Some(matrix) => colors::apply(matrix, light),
                None => light,
            }
        }))
    }
}

/// Why a picture of `width` by `height` can't be read, if so.
fn check_size(width: u64, height: u64) -> Result<(), String> {
    if width.saturating_mul(height) > MAX_PICTURE_PIXELS {
        return Err(format!(
            "it has more than {} million pixels, which is the most that is read",
            MAX_PICTURE_PIXELS / 1_000_000
        ));
    }
    Ok(())
}
