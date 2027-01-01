//! ElevenLabs' ready-made voice directory and preview sample downloads.
//!
//! - Lists ready-made voices via `GET /v2/voices?voice_type=default&page_size=100`
//!   (paginated with `next_page_token`), costing nothing.
//! - Keeps `preview_url` in memory inside the adapter; never exposes raw URLs
//!   in the API or writes them to projects.
//! - Downloads samples to the engine cache directory without sending the
//!   ElevenLabs API key to external CDN hosts.
//!
//! <https://elevenlabs.io/docs/api-reference/voices/search>,
//! <https://elevenlabs.io/docs/api-reference/voices/get>,
//! read 2027-01-01.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use studio_core::{
    BlobHash, FailureKind, JobFailure, ProviderFuture, ProviderId, ProviderVoice, ReadyMadeVoice,
    VoiceDirectory,
};

use super::{ElevenLabs, KEY, lock, not_made};
use crate::ELEVENLABS;
use crate::http::Call;

/// Guard against an infinite pagination loop if the server repeats a token.
const MAX_PAGES: usize = 50;

/// Largest voice preview sample we will download (16 MiB).
const SAMPLE_LIMIT: usize = 16 * 1024 * 1024;

#[derive(Deserialize)]
struct VoicesPage {
    #[serde(default)]
    voices: Vec<VoiceItem>,
    #[serde(default)]
    has_more: bool,
    #[serde(default)]
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct VoiceItem {
    voice_id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    preview_url: Option<String>,
}

impl ElevenLabs {
    async fn list_ready_made(&self) -> Result<Vec<ReadyMadeVoice>, JobFailure> {
        let key = self.read_key_for_directory().await?;
        let mut voices = Vec::new();
        let mut next_token: Option<String> = None;

        for _ in 0..MAX_PAGES {
            let url = match &next_token {
                Some(token) => format!(
                    "https://api.elevenlabs.io/v2/voices?voice_type=default&page_size=100&next_page_token={}",
                    encode_query_value(token)
                ),
                None => "https://api.elevenlabs.io/v2/voices?voice_type=default&page_size=100"
                    .to_owned(),
            };
            let call = Call::get(&url)
                .map_err(|error| failure_from(error, "listing voices"))?
                .key(KEY, key.clone());
            let answer = self
                .http
                .send(&call)
                .await
                .map_err(|error| failure_from(error, "listing voices"))?;
            let page: VoicesPage = serde_json::from_slice(&answer.body).map_err(|error| {
                JobFailure::other(format!(
                    "ElevenLabs returned an unreadable voice list: {error}"
                ))
            })?;

            {
                let mut previews = lock(&self.previews);
                for item in page.voices {
                    let preview = item
                        .preview_url
                        .filter(|url| !url.trim().is_empty() && url.starts_with("https://"));
                    let has_sample = preview.is_some();
                    if let Some(url) = preview {
                        previews.insert(item.voice_id.clone(), url);
                    }
                    let name = item
                        .name
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or_else(|| item.voice_id.clone());
                    let description = item.description.filter(|desc| !desc.trim().is_empty());
                    voices.push(ReadyMadeVoice {
                        voice: ProviderVoice {
                            provider: ProviderId(ELEVENLABS.to_owned()),
                            set: None,
                            voice_id: item.voice_id,
                        },
                        name,
                        description,
                        has_sample,
                    });
                }
            }

            if !page.has_more {
                break;
            }
            let Some(token) = page.next_page_token.filter(|t| !t.is_empty()) else {
                break;
            };
            next_token = Some(token);
        }

        Ok(voices)
    }

    async fn fetch_voice_sample(
        &self,
        voice: &ProviderVoice,
        dir: &Path,
    ) -> Result<PathBuf, JobFailure> {
        if voice.provider.0 != ELEVENLABS || voice.set.is_some() {
            return Err(JobFailure::new(
                FailureKind::InvalidRequest,
                "that voice doesn't belong to ElevenLabs",
            ));
        }
        let voice_id = &voice.voice_id;
        if voice_id.is_empty()
            || !voice_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(JobFailure::new(
                FailureKind::InvalidRequest,
                format!("ElevenLabs voice id {voice_id:?} is not valid"),
            ));
        }

        let cached = lock(&self.previews).get(voice_id).cloned();
        let preview_url = match cached {
            Some(url) => url,
            None => self.lookup_preview_url(voice_id).await?,
        };

        let ext = if preview_url
            .split('?')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .ends_with(".wav")
        {
            "wav"
        } else {
            "mp3"
        };
        let hash = BlobHash::of(preview_url.as_bytes());
        let target = dir.join(format!("elevenlabs-{hash}.{ext}"));
        if let Ok(meta) = tokio::fs::metadata(&target).await
            && meta.len() > 0
        {
            return Ok(target);
        }

        // Never send the ElevenLabs API key to the sample CDN host.
        let call = Call::get(&preview_url)
            .map_err(|error| failure_from(error, "downloading a voice sample"))?
            .limit(SAMPLE_LIMIT);
        let answer = self
            .http
            .send(&call)
            .await
            .map_err(|error| failure_from(error, "downloading a voice sample"))?;
        if answer.body.is_empty() {
            return Err(JobFailure::other(
                "ElevenLabs returned an empty voice sample",
            ));
        }

        tokio::fs::create_dir_all(dir).await.map_err(|error| {
            JobFailure::other(format!("cannot cache the voice sample: {error}"))
        })?;
        let tmp = dir.join(format!(".elevenlabs-{hash}.{ext}.part"));
        tokio::fs::write(&tmp, answer.body)
            .await
            .map_err(|error| JobFailure::other(format!("cannot save the voice sample: {error}")))?;
        if let Err(error) = tokio::fs::rename(&tmp, &target).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            if tokio::fs::metadata(&target).await.is_ok() {
                return Ok(target);
            }
            return Err(JobFailure::other(format!(
                "cannot place the voice sample: {error}"
            )));
        }
        Ok(target)
    }

    async fn lookup_preview_url(&self, voice_id: &str) -> Result<String, JobFailure> {
        let key = self.read_key_for_directory().await?;
        let url = format!("https://api.elevenlabs.io/v1/voices/{voice_id}");
        let call = Call::get(&url)
            .map_err(|error| failure_from(error, "looking up a voice"))?
            .key(KEY, key);
        let answer = self
            .http
            .send(&call)
            .await
            .map_err(|error| failure_from(error, "looking up a voice"))?;
        let item: VoiceItem = serde_json::from_slice(&answer.body).map_err(|error| {
            JobFailure::other(format!("ElevenLabs returned an unreadable voice: {error}"))
        })?;
        let url = item
            .preview_url
            .filter(|u| !u.trim().is_empty() && u.starts_with("https://"))
            .ok_or_else(|| {
                JobFailure::new(
                    FailureKind::InvalidRequest,
                    "this voice has no preview sample",
                )
            })?;
        lock(&self.previews).insert(voice_id.to_owned(), url.clone());
        Ok(url)
    }
}

impl VoiceDirectory for ElevenLabs {
    fn list_voices(&self) -> ProviderFuture<'_, Result<Vec<ReadyMadeVoice>, JobFailure>> {
        Box::pin(self.list_ready_made())
    }

    fn fetch_sample<'a>(
        &'a self,
        voice: &'a ProviderVoice,
        dir: &'a Path,
    ) -> ProviderFuture<'a, Result<PathBuf, JobFailure>> {
        Box::pin(self.fetch_voice_sample(voice, dir))
    }
}

fn failure_from(error: crate::http::HttpError, action: &str) -> JobFailure {
    match not_made(error, action) {
        studio_core::ProviderError::Failed(failure) => failure,
        other => JobFailure::other(other.to_string()),
    }
}

/// Percent-encodes query parameter values so pagination tokens containing `+`,
/// `/`, `=` or `&` travel safely.
fn encode_query_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
