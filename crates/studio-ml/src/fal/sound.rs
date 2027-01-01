//! Getting a sound to fal. Its Models say on their pages that they take "mp3,
//! ogg, wav, m4a, aac". An Asset says what codec it has and not what kind of
//! file it is, so only a file that begins like an MP3 goes as it is. Any other
//! goes as an uncompressed copy, which every one of the Models reads.
//!
//! <https://fal.ai/models/fal-ai/chatterbox/text-to-speech>, read 2027-01-01.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use studio_core::{
    CancelSignal, FailureKind, JobFailure, JobInput, JobWorkspace, MediaError, MediaSpec,
    ProviderError, SampleDepth, SoundFormat,
};

use super::depth::{Services, apart, not_copied, written_in};
use super::storage::Upload;

const WHAT: &str = "sound";

/// How many samples of each channel are copied at a time.
const BLOCK: usize = 48_000;

impl Upload {
    /// `input`, a sound, or its copy in `workspace`.
    pub async fn sound(
        input: &JobInput,
        workspace: &JobWorkspace,
    ) -> Result<Upload, ProviderError> {
        let MediaSpec::Audio(spec) = &input.media.spec else {
            return Err(ProviderError::Unsupported {
                reason: "it takes a sound".to_owned(),
            });
        };
        let (from, dir) = (input.file.clone(), workspace.dir.clone());
        let (services, format) = (Services::of(workspace), SoundFormat::of(spec));
        apart(move |stop| {
            if let Some(length) = length_of_mp3(&from).map_err(unreadable)? {
                return Ok(Upload {
                    what: WHAT,
                    content_type: "audio/mpeg",
                    file: from,
                    length,
                    _made: None,
                });
            }
            written_in(&dir, WHAT, "audio/wav", |made| {
                copy(&services, &from, format, made, stop)
            })
        })
        .await
    }
}

/// How many bytes `file` has, if it is an MP3: it begins with a tag, or with a
/// frame of MPEG's layer III.
fn length_of_mp3(file: &Path) -> std::io::Result<Option<u64>> {
    let mut file = File::open(file)?;
    let length = file.metadata()?.len();
    let mut start = Vec::new();
    file.by_ref().take(3).read_to_end(&mut start)?;
    let is_mp3 = match start[..] {
        [b'I', b'D', b'3'] => true,
        [0xff, second, _] => second & 0xe6 == 0xe2,
        _ => false,
    };
    Ok(is_mp3.then_some(length))
}

/// Writes the sound `from` to `to`, uncompressed and as `format` has it.
fn copy(
    services: &Services,
    from: &Path,
    format: SoundFormat,
    to: &Path,
    stop: &CancelSignal,
) -> Result<(), ProviderError> {
    let not_written = |error: MediaError| not_copied(WHAT, &error.to_string());
    let sound = services.reader.open_sound(from, format);
    let mut sound = sound.map_err(unreadable)?;
    let depth = SampleDepth::Int16;
    let copy = services.writer.create_sound(to, format, depth);
    let mut copy = copy.map_err(not_written)?;
    let channels = format.layout.channels();
    let mut block = vec![0.0; BLOCK * channels];
    loop {
        if stop.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let read = sound.read(&mut block).map_err(unreadable)?;
        if read == 0 {
            return copy.finish().map_err(not_written);
        }
        let read = copy.write(&block[..read * channels]);
        read.map_err(not_written)?;
    }
}

fn unreadable(error: impl std::fmt::Display) -> ProviderError {
    let reason = format!("the sound can't be read: {error}");
    ProviderError::Failed(JobFailure::new(FailureKind::InvalidRequest, reason))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_file_that_begins_like_an_mp3_is_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sound");
        for (bytes, is_mp3) in [
            (&b"ID3\x04"[..], true),
            (b"\xff\xfb\x90\x64", true),
            (b"\xff\xf3\x40\xc4", true),
            // ADTS, which AAC is in.
            (b"\xff\xf1\x50\x80", false),
            // An MP3 in Matroska, and one in a WAV.
            (b"\x1a\x45\xdf\xa3", false),
            (b"RIFF", false),
            (b"\xff", false),
            (b"", false),
        ] {
            std::fs::write(&file, bytes).unwrap();
            let length = is_mp3.then_some(bytes.len() as u64);
            assert_eq!(length_of_mp3(&file).unwrap(), length, "{bytes:?}");
        }
    }
}
