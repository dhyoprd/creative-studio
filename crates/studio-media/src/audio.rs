//! Sound through libav, of a file that is only that or of a video: decoded
//! from any exact sample, and measured (ADR-0015).

mod source;
mod stream;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use studio_core::{AudioSpec, MediaError, SoundRequest, VideoSound};

use self::source::Source;
pub(crate) use self::stream::SoundStream;
use crate::Decoding;
use crate::libav::Input;

/// What an audio file is, or `None` if the file has a picture besides cover
/// art, or no sound. All of it is decoded, because only that says how long it
/// plays: containers round, guess, and count their encoder's padding.
pub(crate) fn probe(file: &Path, decoding: Decoding) -> Result<Option<AudioSpec>, MediaError> {
    let Some(input) = Input::open_sound(file)?.filter(|input| !input.has_picture()) else {
        return Ok(None);
    };
    let source = Source::new(file, input, decoding);
    let measured = source.and_then(|source| source.measure(&AtomicBool::new(false)));
    match measured {
        Ok(Some(sound)) => Ok(Some(sound)),
        Ok(None) => Err(undecodable()),
        Err(MediaError::Decode { reason }) => Err(MediaError::Unsupported { reason }),
        Err(error) => Err(error),
    }
}

/// What sound the video `file` has, or `None` once `cancelled`. Sound that
/// can't be read counts as none, with a note.
pub(crate) fn of_video(
    file: &Path,
    decoding: Decoding,
    cancelled: &AtomicBool,
) -> Result<Option<VideoSound>, MediaError> {
    let Some(input) = Input::open_sound(file)? else {
        return Ok(Some(VideoSound::Silent { note: None }));
    };
    let source = Source::new(file, input, decoding);
    let error = match source.and_then(|source| source.measure(cancelled)) {
        Ok(Some(sound)) => return Ok(Some(VideoSound::Heard(sound))),
        Ok(None) if cancelled.load(Ordering::Relaxed) => return Ok(None),
        Ok(None) => undecodable(),
        Err(error) => error,
    };
    Ok(Some(VideoSound::Silent {
        note: Some(error.to_string()),
    }))
}

/// Opens the sound of `file` as `request` asks, at its first sample.
pub(crate) fn open(
    file: &Path,
    request: SoundRequest,
    decoding: Decoding,
) -> Result<SoundStream, MediaError> {
    let input = Input::open_sound(file)?.ok_or(MediaError::NoSound)?;
    SoundStream::new(Source::new(file, input, decoding)?, request)
}

fn undecodable() -> MediaError {
    unsupported("none of its sound decodes")
}

fn unsupported(reason: &str) -> MediaError {
    MediaError::Unsupported {
        reason: reason.to_owned(),
    }
}
