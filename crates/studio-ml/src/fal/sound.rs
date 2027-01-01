//! Getting a sound to fal. Its Models say on their pages that they take "mp3,
//! ogg, wav, m4a, aac". What an Asset says of itself is its codec and not the
//! kind of file it is in. An MP3 is certain to be one of these, and goes as it
//! is. Any other goes as an uncompressed copy, which every one of them reads.
//!
//! <https://fal.ai/models/fal-ai/chatterbox/text-to-speech>, read 2027-01-01.

use std::fs;
use std::path::Path;

use studio_core::{
    CancelSignal, FailureKind, JobFailure, JobInput, JobWorkspace, MediaError, MediaSpec,
    ProviderError, SampleDepth, SoundFormat,
};

use super::depth::{Services, apart};
use super::storage::Upload;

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
        if spec.codec != "mp3" {
            let (from, dir) = (input.file.clone(), workspace.dir.clone());
            let (services, format) = (Services::of(workspace), SoundFormat::of(spec));
            return apart(move |stop| copy(&services, &from, format, &dir, stop)).await;
        }
        let length = tokio::fs::metadata(&input.file).await;
        let length = length.map_err(|error| unreadable(&error.to_string()))?;
        Ok(Upload {
            what: "sound",
            content_type: "audio/mpeg",
            file: input.file.clone(),
            length: length.len(),
            _made: None,
        })
    }
}

/// The copy in `dir` of the sound `from`, uncompressed and as `format` has it.
fn copy(
    services: &Services,
    from: &Path,
    format: SoundFormat,
    dir: &Path,
    stop: &CancelSignal,
) -> Result<Upload, ProviderError> {
    let made = tempfile::Builder::new().suffix(".wav").tempfile_in(dir);
    let made = made.map_err(|error| not_copied(&error.to_string()))?;
    let made = made.into_temp_path();
    let cannot_read = |error: MediaError| unreadable(&error.to_string());
    let cannot_write = |error: MediaError| not_copied(&error.to_string());
    let mut sound = services
        .reader
        .open_sound(from, format)
        .map_err(cannot_read)?;
    let copy = services
        .writer
        .create_sound(&made, format, SampleDepth::Int16);
    let mut copy = copy.map_err(cannot_write)?;
    let channels = format.layout.channels();
    let mut block = vec![0.0; BLOCK * channels];
    loop {
        if stop.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let read = sound.read(&mut block).map_err(cannot_read)?;
        if read == 0 {
            break;
        }
        copy.write(&block[..read * channels])
            .map_err(cannot_write)?;
    }
    copy.finish().map_err(cannot_write)?;
    let length = fs::metadata(&made).map_err(|error| not_copied(&error.to_string()))?;
    Ok(Upload {
        what: "sound",
        content_type: "audio/wav",
        file: made.to_path_buf(),
        length: length.len(),
        _made: Some(made),
    })
}

fn unreadable(why: &str) -> ProviderError {
    let reason = format!("the sound can't be read: {why}");
    ProviderError::Failed(JobFailure::new(FailureKind::InvalidRequest, reason))
}

fn not_copied(why: &str) -> ProviderError {
    ProviderError::Failed(JobFailure::other(format!(
        "a copy of the sound can't be written: {why}"
    )))
}
