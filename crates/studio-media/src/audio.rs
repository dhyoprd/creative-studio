//! Sound through libav, of a file that is only that or of a video: decoded
//! from any exact sample, and measured (ADR-0015).

mod source;
mod stream;

use std::path::Path;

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
    let measured = source.and_then(|source| source.measure(&|| false));
    measured.map_err(|error| match error {
        MediaError::Decode { reason } => MediaError::Unsupported { reason },
        error => error,
    })
}

/// What sound the video `file` has, or `None` once `cancelled` says so. Sound
/// that can't be read counts as none, with a note.
pub(crate) fn of_video(
    file: &Path,
    decoding: Decoding,
    cancelled: &dyn Fn() -> bool,
) -> Option<VideoSound> {
    let measured = Input::open_sound(file).and_then(|input| {
        let Some(input) = input else {
            return Ok(Some(VideoSound::Silent { note: None }));
        };
        let sound = Source::new(file, input, decoding)?.measure(cancelled)?;
        Ok(sound.map(VideoSound::Heard))
    });
    measured.unwrap_or_else(|error| {
        let note = Some(match error {
            // Said of the sound alone: the video is one that plays.
            MediaError::Unsupported { reason } | MediaError::Decode { reason } => reason,
            error => error.to_string(),
        });
        Some(VideoSound::Silent { note })
    })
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
