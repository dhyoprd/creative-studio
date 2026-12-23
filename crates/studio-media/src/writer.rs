//! `studio-media`'s [`MediaWriter`]: video through libav, FFV1 in Matroska
//! for lossless intermediates and AV1 or VP9 in WebM for Export (ADR-0013,
//! ADR-0015), and lossless stills as PNG.

use std::path::Path;

use studio_core::{
    Frame, MediaError, MediaSink, MediaWriter, PixelFormat, Rational, VideoEncoding,
};

use crate::libav::{self, Encoder};
use crate::still;

/// Encodes video files and stills.
#[derive(Debug, Clone)]
pub struct Writer;

impl Writer {
    pub fn new() -> Writer {
        libav::quiet_logging();
        Writer
    }
}

impl Default for Writer {
    fn default() -> Writer {
        Writer::new()
    }
}

impl MediaWriter for Writer {
    fn create(
        &self,
        file: &Path,
        encoding: &VideoEncoding,
    ) -> Result<Box<dyn MediaSink>, MediaError> {
        let invalid = |reason: String| MediaError::InvalidRequest { reason };
        if encoding.width == 0 || encoding.height == 0 {
            return Err(invalid(format!(
                "a {}x{} frame has no pixels",
                encoding.width, encoding.height
            )));
        }
        if encoding.format == PixelFormat::P010 {
            return Err(MediaError::Unsupported {
                reason: "10-bit P010 frames cannot be encoded yet".to_owned(),
            });
        }
        let frame_time = (encoding.frame_rate > Rational::ZERO)
            .then(|| encoding.frame_rate.recip())
            .flatten()
            .ok_or_else(|| {
                invalid(format!(
                    "a frame rate of {} is not positive",
                    encoding.frame_rate
                ))
            })?;
        Ok(Box::new(Sink {
            encoding: *encoding,
            frame_time,
            written: 0,
            encoder: Encoder::create(file, encoding)?,
        }))
    }

    fn write_still(&self, file: &Path, frame: &Frame) -> Result<(), MediaError> {
        still::write(file, frame)
    }
}

/// A video file being written.
struct Sink {
    encoding: VideoEncoding,
    /// How long each frame shows.
    frame_time: Rational,
    /// How many frames have been written.
    written: i64,
    encoder: Encoder,
}

impl Sink {
    /// Refuses a frame that isn't the next one of this encoding.
    fn check(&self, frame: &Frame) -> Result<(), MediaError> {
        let encoding = &self.encoding;
        let invalid = |reason: String| Err(MediaError::InvalidRequest { reason });
        if (frame.width, frame.height) != (encoding.width, encoding.height) {
            return invalid(format!(
                "a {}x{} frame in a {}x{} video",
                frame.width, frame.height, encoding.width, encoding.height
            ));
        }
        if frame.format != encoding.format {
            return invalid(format!(
                "a {:?} frame in a video written from {:?}",
                frame.format, encoding.format
            ));
        }
        let expected = frame.format.frame_len(frame.width, frame.height);
        if frame.data.len() != expected {
            return invalid(format!(
                "a frame of {} bytes, not the {expected} its size and layout take",
                frame.data.len()
            ));
        }
        let next = self.frame_time.checked_mul(Rational::whole(self.written));
        if next != Some(frame.pts) {
            return invalid(format!(
                "frame {} starts at {} s, not where the previous one stops",
                self.written, frame.pts
            ));
        }
        Ok(())
    }
}

impl MediaSink for Sink {
    fn write_frame(&mut self, frame: &Frame) -> Result<(), MediaError> {
        self.check(frame)?;
        self.encoder.push(self.written, &frame.data)?;
        self.written += 1;
        Ok(())
    }

    fn finish(self: Box<Self>) -> Result<(), MediaError> {
        self.encoder.finish()
    }
}
