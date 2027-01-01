//! ElevenLabs' ready-made voices, and the samples to hear them by.
//!
//! <https://elevenlabs.io/docs/api-reference/voices/search>,
//! <https://elevenlabs.io/docs/api-reference/voices/get>, read 2027-01-01.

use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use reqwest::Url;
use serde::Deserialize;
use studio_core::{
    BlobHash, FailureKind, JobFailure, ProviderError, ProviderFuture, ProviderId, ProviderVoice,
    ReadyMadeVoice, VoiceDirectory,
};

use super::{ElevenLabs, KEY, check_voice_id, lock, not_made};
use crate::ELEVENLABS;
use crate::http::{Call, HttpError};

/// Why there is no sample. Its host knows nothing of the key, so a refusal says
/// nothing about that.
#[derive(Debug, thiserror::Error)]
enum NoSample {
    #[error("the voice's sample can't be downloaded: {0}")]
    Http(#[from] HttpError),
    #[error("the voice's sample can't be saved: {0}")]
    Disk(#[from] std::io::Error),
}

impl From<NoSample> for JobFailure {
    fn from(error: NoSample) -> JobFailure {
        let kind = matches!(error, NoSample::Http(_)).then_some(FailureKind::Unavailable);
        JobFailure {
            kind,
            reason: error.to_string(),
        }
    }
}

/// What a key needs the permission for, in our words.
const ACTION: &str = "reading voices";

/// The longest sample that is taken. They are some seconds of MP3.
const LONGEST_SAMPLE: usize = 16 << 20;

#[derive(Deserialize)]
struct Page {
    voices: Vec<Listed>,
    has_more: bool,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct Listed {
    voice_id: String,
    name: Option<String>,
    description: Option<String>,
    /// Such as an accent and an age.
    #[serde(default)]
    labels: BTreeMap<String, String>,
    preview_url: Option<String>,
}

impl Listed {
    fn into_voice(self) -> ReadyMadeVoice {
        let is_said = |text: &String| !text.trim().is_empty();
        let labels: Vec<_> = self.labels.into_values().filter(is_said).collect();
        let labels = (!labels.is_empty()).then(|| labels.join(", "));
        ReadyMadeVoice {
            name: self
                .name
                .filter(is_said)
                .unwrap_or_else(|| self.voice_id.clone()),
            description: self.description.filter(is_said).or(labels),
            has_sample: self.preview_url.as_ref().is_some_and(is_said),
            voice: ProviderVoice {
                provider: ProviderId(ELEVENLABS.to_owned()),
                set: None,
                voice_id: self.voice_id,
            },
        }
    }
}

impl ElevenLabs {
    /// Answers the question at `url` about voices, which costs nothing.
    async fn ask<T: for<'de> Deserialize<'de>>(&self, url: &str) -> Result<T, JobFailure> {
        let call = Call::get(url).map_err(failure)?;
        let call = call.key(KEY, self.key().await?);
        let answer = self.http.send(&call).await.map_err(failure)?;
        serde_json::from_slice(&answer.body).map_err(|error| {
            JobFailure::other(format!("ElevenLabs' list of voices can't be read: {error}"))
        })
    }

    async fn list(&self) -> Result<Vec<ReadyMadeVoice>, JobFailure> {
        let mut voices = Vec::new();
        let mut listed = HashSet::new();
        let mut token: Option<String> = None;
        loop {
            let mut query = vec![("voice_type", "default"), ("page_size", "100")];
            query.extend(token.as_deref().map(|token| ("next_page_token", token)));
            let url = Url::parse_with_params("https://api.elevenlabs.io/v2/voices", query);
            let url = url.expect("a URL with a query is one");
            let page: Page = self.ask(url.as_str()).await?;
            let known = voices.len();
            for voice in page.voices {
                if !listed.insert(voice.voice_id.clone()) {
                    continue;
                }
                if let Some(url) = &voice.preview_url {
                    lock(&self.samples).insert(voice.voice_id.clone(), url.clone());
                }
                voices.push(voice.into_voice());
            }
            if !page.has_more {
                return Ok(voices);
            }
            // A page without a voice that is new would be followed by others.
            token = page.next_page_token.filter(|_| voices.len() > known);
            if token.is_none() {
                return Err(JobFailure::other(
                    "ElevenLabs says it has more voices, and doesn't list them",
                ));
            }
        }
    }

    async fn sample(&self, voice_id: &str, dir: &Path) -> Result<PathBuf, JobFailure> {
        check_voice_id(voice_id)?;
        let known = lock(&self.samples).get(voice_id).cloned();
        if let Some(url) = known {
            match self.download(&url, dir).await {
                // A URL may be good for a while only.
                Err(NoSample::Http(HttpError::Refused(_))) => {}
                answered => return Ok(answered?),
            }
        }
        let url = format!("https://api.elevenlabs.io/v1/voices/{voice_id}");
        let url = self.ask::<Listed>(&url).await?.preview_url;
        let url = url.filter(|url| !url.is_empty()).ok_or_else(|| {
            let reason = "ElevenLabs has no sample of this voice";
            JobFailure::new(FailureKind::InvalidRequest, reason)
        })?;
        lock(&self.samples).insert(voice_id.to_owned(), url.clone());
        Ok(self.download(&url, dir).await?)
    }

    /// Gets the sample at `url` into `dir`, unless it is there. Its host isn't
    /// ElevenLabs' own, and never gets the key.
    async fn download(&self, url: &str, dir: &Path) -> Result<PathBuf, NoSample> {
        // The name has no part of the URL, which may be signed.
        let file = dir.join(format!("elevenlabs-{}", BlobHash::of(url.as_bytes())));
        if tokio::fs::try_exists(&file).await.unwrap_or(false) {
            return Ok(file);
        }
        let call = Call::get(url)?.limit(LONGEST_SAMPLE);
        let sound = self.http.send(&call).await?.body;
        let dir = dir.to_owned();
        let saved = tokio::task::spawn_blocking(move || save(&sound, &file, &dir).map(|()| file));
        Ok(saved.await.map_err(std::io::Error::from)??)
    }
}

/// Saves `sound` as `file` in `dir`, which is never there in part.
fn save(sound: &[u8], file: &Path, dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut partial = tempfile::NamedTempFile::new_in(dir)?;
    partial.write_all(sound)?;
    match partial.persist(file) {
        // Somebody else has saved it meanwhile, and may be playing it.
        Err(_) if file.exists() => Ok(()),
        saved => saved.map(drop).map_err(|error| error.error),
    }
}

impl VoiceDirectory for ElevenLabs {
    fn list_voices(&self) -> ProviderFuture<'_, Result<Vec<ReadyMadeVoice>, JobFailure>> {
        Box::pin(self.list())
    }

    fn fetch_sample<'a>(
        &'a self,
        voice: &'a ProviderVoice,
        dir: &'a Path,
    ) -> ProviderFuture<'a, Result<PathBuf, JobFailure>> {
        Box::pin(self.sample(&voice.voice_id, dir))
    }
}

/// Why a question about voices wasn't answered.
fn failure(error: HttpError) -> JobFailure {
    match not_made(error, ACTION) {
        ProviderError::Failed(failure) => failure,
        other => JobFailure::other(other.to_string()),
    }
}
