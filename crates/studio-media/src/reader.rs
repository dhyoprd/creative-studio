//! `studio-media`'s [`MediaReader`]: stills through `image`, video through
//! libav (ADR-0015).

use std::path::Path;

use studio_core::{
    FrameRequest, FrameStream, MediaError, MediaReader, MediaSpec, PixelFormat, Rational,
};

use crate::libav;
use crate::still::{Still, StillStream};
use crate::video::VideoStream;

/// Where video is decoded. M1 decodes in software only (ADR-0013); a
/// hardware variant joins later and is chosen when the reader is built.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Decoding {
    /// libav's own decoders on the CPU.
    #[default]
    Software,
}

/// Probes and decodes image and video files.
#[derive(Debug, Clone)]
pub struct Reader {
    decoding: Decoding,
}

impl Reader {
    /// A reader that decodes video as `decoding` says.
    pub fn new(decoding: Decoding) -> Reader {
        libav::quiet_logging();
        Reader { decoding }
    }
}

impl MediaReader for Reader {
    /// Decodes a still in full, or a video's first frame after indexing all
    /// of its frames, so that whatever probes as supported also decodes.
    fn probe(&self, file: &Path) -> Result<MediaSpec, MediaError> {
        readable(file)?;
        if let Some(still) = Still::decode(file)? {
            return Ok(still.spec().clone());
        }
        let mut video =
            VideoStream::open(file, FrameRequest::new(PixelFormat::Nv12), self.decoding)?;
        match video.next_frame() {
            Ok(Some(_)) => Ok(video.spec().clone()),
            Ok(None) => Err(MediaError::Unsupported {
                reason: "none of its frames decodes".to_owned(),
            }),
            Err(MediaError::Decode { reason }) => Err(MediaError::Unsupported { reason }),
            Err(error) => Err(error),
        }
    }

    fn open(&self, file: &Path, request: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
        readable(file)?;
        if let Some(still) = Still::decode(file)? {
            return Ok(Box::new(StillStream::new(still, request)?));
        }
        Ok(Box::new(VideoStream::open(file, request, self.decoding)?))
    }
}

/// Fails with [`MediaError::Unreadable`] unless `file` is a file this
/// process can open.
fn readable(file: &Path) -> Result<(), MediaError> {
    let unreadable = |reason: String| MediaError::Unreadable { reason };
    let opened = std::fs::File::open(file).map_err(|error| unreadable(error.to_string()))?;
    let metadata = opened
        .metadata()
        .map_err(|error| unreadable(error.to_string()))?;
    if metadata.is_dir() {
        return Err(unreadable("it is a folder".to_owned()));
    }
    Ok(())
}

/// Refuses a seek before the first frame, which every stream starts at 0.
pub(crate) fn check_seek(time: Rational) -> Result<(), MediaError> {
    if time < Rational::ZERO {
        return Err(MediaError::InvalidRequest {
            reason: format!("a seek to {time} s is before the first frame"),
        });
    }
    Ok(())
}
