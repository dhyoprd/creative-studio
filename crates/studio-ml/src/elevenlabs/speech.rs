//! ElevenLabs' speech Models (`eleven_v4` and `eleven_v4_turbo`) with word
//! timings.
//!
//! <https://elevenlabs.io/docs/api-reference/text-to-speech/convert-with-timestamps>,
//! <https://elevenlabs.io/docs/overview/models>,
//! read 2027-01-01.

use std::sync::atomic::Ordering;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use reqwest::Method;
use reqwest::header::{CONTENT_TYPE, HeaderValue};
use serde::Deserialize;
use serde_json::json;
use studio_core::{
    BlobHash, Capability, Date, EndpointDescriptor, FailureKind, JobFailure, JobHandle, JobId,
    JobPhase, JobRequest, JobWorkspace, Limits, OutputRights, Price, PriceUnit, ProviderError,
    ProviderKey, SpeechLimits, UsageTerms, Usd, VoiceSet, VoiceSource,
};

use super::alignment::{self, CharAlignment};
use super::{Detail, ElevenLabs, KEY, State, lock, not_made, refused};
use crate::ELEVENLABS;
use crate::http::{Call, HttpError, Refusal};

/// Flagship speech Endpoint id.
pub(super) const V4_ENDPOINT: &str = "elevenlabs/eleven-v4";
/// Low-latency speech Endpoint id.
pub(super) const V4_TURBO_ENDPOINT: &str = "elevenlabs/eleven-v4-turbo";

/// ElevenLabs' own model ids.
const V4_MODEL: &str = "eleven_v4";
const V4_TURBO_MODEL: &str = "eleven_v4_turbo";

/// How long a speech call may take. Up to 100,000 characters can come back in
/// one request, so give it generous patience rather than leaving a billed Job
/// unanswered.
const PATIENCE: Duration = Duration::from_secs(300);

/// Largest JSON response body accepted for speech (`audio_base64` + character
/// timings): 64 MiB comfortably holds uncompressed WAV for long lines.
const SPEECH_BODY_LIMIT: usize = 64 * 1024 * 1024;

/// Maximum characters accepted per request by `eleven_v4` and
/// `eleven_v4_turbo` (Nov 23, 2026 changelog).
const LONGEST_TEXT: u32 = 100_000;

/// The day the model, pricing, format and language docs were checked.
const CHECKED: Date = Date::new(2027, 1, 1).expect("New Year's Day");

/// Commercial licence terms for ElevenLabs speech.
///
/// - "The free plan does not include a commercial license", and output made on
///   the Free plan requires attribution ("elevenlabs.io" or "11.ai").
/// - "All paid plans include a commercial license".
///   <https://elevenlabs.io/docs/help-center/legal/can-i-publish-the-content-i-generate-on-the-platform>
const SPEECH_TERMS: &str = "ElevenLabs allows commercial use only of speech made on a paid plan. \
                            Speech made on its Free plan needs \"elevenlabs.io\" in the title";

/// The 90+ languages documented for the Eleven v4 family on
/// <https://elevenlabs.io/docs/overview/models>, read 2027-01-01.
const V4_LANGUAGES: &[&str] = &[
    "ace", "af", "am", "gcf", "ar", "hy", "as", "ast", "az", "ban", "bci", "ba", "eu", "be", "bn",
    "bew", "bhb", "bik", "bs", "bg", "my", "yue", "ca", "ceb", "hr", "cs", "da", "doi", "nl", "en",
    "et", "ee", "fan", "fil", "fi", "fr", "ff", "gl", "ka", "de", "el", "gu", "ha", "he", "hi",
    "hu", "is", "ilo", "id", "ga", "it", "jam", "ja", "jv", "kab", "kam", "kn", "ks", "kk", "km",
    "rw", "kok", "ko", "ky", "lo", "lv", "lt", "lg", "luy", "lb", "mk", "mak", "mg", "ms", "ml",
    "mt", "zh", "mi", "mr", "mn", "mfe", "ne", "no", "oc", "or", "ryu", "pap", "ps", "fa", "pl",
    "pt", "pa", "ro", "ru", "sas", "sr", "sn", "sd", "si", "sk", "sl", "so", "ckb", "es", "suk",
    "su", "sw", "sv", "tg", "ta", "tt", "te", "th", "bo", "ti", "tn", "tr", "uk", "ur", "ug", "uz",
    "vi", "cy", "wo", "yo", "zza", "zu",
];

/// Output audio formats in descending quality order, by ElevenLabs plan tier.
///
/// - Pro / Scale / Business / Enterprise: `wav_48000` (uncompressed 48 kHz PCM)
/// - Creator: `mp3_44100_192` (44.1 kHz, 192 kbps MP3)
/// - Free / Starter: `mp3_44100_128` (44.1 kHz, 128 kbps MP3)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OutputFormat {
    Wav48000,
    Mp3_44100_192,
    Mp3_44100_128,
}

impl OutputFormat {
    pub(super) fn query_value(self) -> &'static str {
        match self {
            OutputFormat::Wav48000 => "wav_48000",
            OutputFormat::Mp3_44100_192 => "mp3_44100_192",
            OutputFormat::Mp3_44100_128 => "mp3_44100_128",
        }
    }

    pub(super) fn extension(self) -> &'static str {
        match self {
            OutputFormat::Wav48000 => "wav",
            OutputFormat::Mp3_44100_192 | OutputFormat::Mp3_44100_128 => "mp3",
        }
    }

    /// The next lower format when the user's plan rejects this one.
    pub(super) fn lesser(self) -> Option<OutputFormat> {
        match self {
            OutputFormat::Wav48000 => Some(OutputFormat::Mp3_44100_192),
            OutputFormat::Mp3_44100_192 => Some(OutputFormat::Mp3_44100_128),
            OutputFormat::Mp3_44100_128 => None,
        }
    }

    /// Best format allowed for ElevenLabs' `subscription.tier` string.
    pub(super) fn for_tier(tier: &str) -> OutputFormat {
        let lower = tier.trim().to_ascii_lowercase();
        if lower == "pro"
            || lower.starts_with("pro_")
            || lower.starts_with("scale")
            || lower.starts_with("business")
            || lower.starts_with("enterprise")
            || lower == "independent_publisher"
            || lower == "growing_business"
        {
            OutputFormat::Wav48000
        } else if lower == "creator" || lower.starts_with("creator_") {
            OutputFormat::Mp3_44100_192
        } else {
            OutputFormat::Mp3_44100_128
        }
    }
}

/// ElevenLabs' two current speech Models: `eleven_v4` and `eleven_v4_turbo`.
///
/// Both share the Provider's single voice set (`VoiceSet { name: None }`) so
/// one voice binding serves both, accept up to 100,000 characters, support 90+
/// languages, take a best-effort `seed`, and always return word timings.
///
/// Prices use Starter's upper-bound credit rate ($6 per 30,000 credits =
/// $0.20 per 1,000 credits) so estimates are never too low:
/// - `eleven_v4`: 1 credit/char ($0.08/1,000 chars API list; $0.20/1,000 on
///   Starter).
/// - `eleven_v4_turbo`: 0.5 credits/char ($0.04/1,000 chars API list;
///   $0.10/1,000 on Starter).
pub(super) fn endpoints() -> [EndpointDescriptor; 2] {
    let shared_limits = || Limits {
        speech: SpeechLimits {
            own_voices: Some(VoiceSet { name: None }),
            references: 0,
            languages: V4_LANGUAGES.iter().map(|tag| (*tag).to_owned()).collect(),
            longest_text: Some(LONGEST_TEXT),
            words: true,
        },
        ..Limits::default()
    };
    let v4 = EndpointDescriptor {
        est_cost_usd: 0.02,
        quality: 0.9,
        price: Some(Price::new(
            Usd::from_cents(20),
            PriceUnit::ThousandCharacters,
            CHECKED,
        )),
        limits: shared_limits(),
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Restricted {
            note: SPEECH_TERMS.to_owned(),
        }),
        takes_seed: true,
        reproducible: false,
        ..EndpointDescriptor::new(
            V4_ENDPOINT,
            ELEVENLABS,
            "elevenlabs-eleven-v4",
            "2027-01-01",
            &[Capability::TextToSpeech],
        )
    };
    let turbo = EndpointDescriptor {
        est_cost_usd: 0.01,
        quality: 0.8,
        price: Some(Price::new(
            Usd::from_cents(10),
            PriceUnit::ThousandCharacters,
            CHECKED,
        )),
        limits: shared_limits(),
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Restricted {
            note: SPEECH_TERMS.to_owned(),
        }),
        takes_seed: true,
        reproducible: false,
        ..EndpointDescriptor::new(
            V4_TURBO_ENDPOINT,
            ELEVENLABS,
            "elevenlabs-eleven-v4-turbo",
            "2027-01-01",
            &[Capability::TextToSpeech],
        )
    };
    [v4, turbo]
}

/// Maps one of our speech Endpoint ids to ElevenLabs' `model_id`.
pub(super) fn model_id(endpoint_id: &str) -> Option<&'static str> {
    match endpoint_id {
        V4_ENDPOINT => Some(V4_MODEL),
        V4_TURBO_ENDPOINT => Some(V4_TURBO_MODEL),
        _ => None,
    }
}

#[derive(Deserialize)]
struct UserResponse {
    subscription: Option<UserSubscription>,
}

#[derive(Deserialize)]
struct UserSubscription {
    tier: Option<String>,
}

#[derive(Deserialize)]
struct SpeechResponse {
    audio_base64: String,
    #[serde(default)]
    alignment: Option<CharAlignment>,
    #[serde(default)]
    normalized_alignment: Option<CharAlignment>,
}

/// Submits a `TextToSpeech` Job to ElevenLabs, picks the best output format
/// the user's plan allows, writes the decoded audio into `workspace`, and
/// caches its word timings for `poll`.
pub(super) async fn submit(
    adapter: &ElevenLabs,
    model: &'static str,
    request: &JobRequest,
    workspace: &JobWorkspace,
) -> Result<JobHandle, ProviderError> {
    let JobRequest::TextToSpeech {
        text,
        voice,
        language,
        seed,
    } = request
    else {
        return Err(ProviderError::Unsupported {
            reason: format!("it doesn't offer {}", request.capability()),
        });
    };
    let VoiceSource::Id(voice_id) = voice else {
        return Err(ProviderError::Unsupported {
            reason: "ElevenLabs speaks only in its own voices, not directly from recordings"
                .to_owned(),
        });
    };
    validate_voice_id(voice_id)?;

    let key = adapter.read_key_for_job().await?;
    let key_hash = BlobHash::of(key.expose().as_bytes());
    let mut format = resolve_format(adapter, &key, key_hash).await?;

    let mut body = json!({
        "text": text,
        "model_id": model,
        "seed": u32::try_from(*seed & u64::from(u32::MAX)).expect("masked to u32"),
    });
    if let Some(tag) = language.as_deref()
        && let Some(code) = primary_language(tag)
    {
        body["language_code"] = json!(code);
    }
    let body_bytes = body.to_string().into_bytes();

    if workspace.cancel.is_cancelled() {
        return Err(ProviderError::Cancelled);
    }
    workspace.phases.enter(JobPhase::Running);

    let answer = loop {
        let url = format!(
            "https://api.elevenlabs.io/v1/text-to-speech/{voice_id}/with-timestamps?output_format={}",
            format.query_value()
        );
        let call = Call::new(Method::POST, &url)
            .map_err(|error| not_made(error, "text to speech"))?
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .body(body_bytes.clone())
            .key(KEY, key.clone())
            .timeout(PATIENCE)
            .limit(SPEECH_BODY_LIMIT)
            .busy_is_final();

        match adapter.http.send(&call).await {
            Ok(answer) => {
                lock(&adapter.formats).insert(key_hash, format);
                break answer;
            }
            Err(HttpError::Refused(refusal)) => {
                if is_format_refusal(&refusal)
                    && let Some(lesser) = format.lesser()
                {
                    tracing::info!(
                        from = format.query_value(),
                        to = lesser.query_value(),
                        "ElevenLabs plan refused output format; stepping down"
                    );
                    format = lesser;
                    continue;
                }
                if refusal.status == 429
                    && let Some(wait) = refusal.retry_after
                {
                    workspace.phases.asked_to_wait(wait);
                }
                return Err(refused(&refusal, "text to speech"));
            }
            Err(error) => return Err(not_made(error, "text to speech")),
        }
    };

    workspace.phases.enter(JobPhase::Saving);
    let parsed: SpeechResponse =
        serde_json::from_slice(&answer.body).map_err(|error| ProviderError::Unanswered {
            reason: format!(
                "ElevenLabs answered with something that isn't a speech response: {error}"
            ),
        })?;
    let audio =
        BASE64
            .decode(parsed.audio_base64.trim())
            .map_err(|error| ProviderError::Unanswered {
                reason: format!("ElevenLabs returned unreadable audio data: {error}"),
            })?;
    let raw_alignment = parsed
        .alignment
        .filter(|a| !a.is_empty())
        .or(parsed.normalized_alignment.filter(|a| !a.is_empty()));
    let words = raw_alignment
        .as_ref()
        .map(alignment::to_words)
        .unwrap_or_default();

    let number = adapter.next_job.fetch_add(1, Ordering::Relaxed);
    let id = JobId(format!("{:016x}-{number}", adapter.instance));
    let file_name = format!("{id}.{}", format.extension());
    let file = workspace.dir.join(&file_name);
    tokio::fs::write(&file, audio)
        .await
        .map_err(|error| ProviderError::Unanswered {
            reason: format!("ElevenLabs made the speech, but it can't be saved: {error}"),
        })?;
    lock(&adapter.words).insert(id.clone(), words);
    let state = State {
        instance: adapter.instance,
        file_name,
        has_words: true,
    };
    Ok(JobHandle::new(id, state))
}

/// Picks the starting output format for `key`: cached if known, otherwise read
/// from `GET /v1/user` (free). If the key lacks `user_read`, starts at the
/// best format and lets the speech call step down if the plan refuses it.
async fn resolve_format(
    adapter: &ElevenLabs,
    key: &ProviderKey,
    key_hash: BlobHash,
) -> Result<OutputFormat, ProviderError> {
    if let Some(cached) = lock(&adapter.formats).get(&key_hash).copied() {
        return Ok(cached);
    }
    let call = Call::get("https://api.elevenlabs.io/v1/user")
        .map_err(|error| not_made(error, "text to speech"))?
        .key(KEY, key.clone());
    match adapter.http.send(&call).await {
        Ok(answer) => {
            let tier = serde_json::from_slice::<UserResponse>(&answer.body)
                .ok()
                .and_then(|user| user.subscription)
                .and_then(|sub| sub.tier);
            let format = tier
                .as_deref()
                .map_or(OutputFormat::Mp3_44100_128, OutputFormat::for_tier);
            lock(&adapter.formats).insert(key_hash, format);
            Ok(format)
        }
        Err(HttpError::Refused(refusal)) => {
            let detail = Detail::of(&refusal);
            if matches!(
                detail.code(),
                Some("missing_permissions" | "insufficient_permissions")
            ) {
                // Restricted key without `user_read`: probe from best down.
                return Ok(OutputFormat::Wav48000);
            }
            if (refusal.status == 401 && detail.is_about_the_key())
                || (refusal.status == 400 && detail.is_explicitly_about_the_key())
            {
                return Err(refused(&refusal, "text to speech"));
            }
            // Any other refusal on `/v1/user` shouldn't block TTS; start safe.
            Ok(OutputFormat::Mp3_44100_128)
        }
        Err(HttpError::Unreachable { .. }) => Err(not_made(
            HttpError::Unreachable {
                host: "api.elevenlabs.io".to_owned(),
                reason: "could not reach host",
            },
            "text to speech",
        )),
        Err(_) => Ok(OutputFormat::Mp3_44100_128),
    }
}

/// Whether `refusal` specifically says the user's plan does not allow the
/// requested `output_format`. Never matches key, permission, voice or quota
/// errors.
pub(super) fn is_format_refusal(refusal: &Refusal) -> bool {
    if !matches!(refusal.status, 400 | 403 | 422) {
        return false;
    }
    let detail = Detail::of(refusal);
    match detail.code() {
        Some("output_format_not_allowed" | "invalid_output_format") => true,
        Some(
            "subscription_required"
            | "feature_not_available"
            | "forbidden"
            | "bad_request"
            | "validation_error",
        )
        | None => {
            let msg = detail.message.as_deref().unwrap_or("").to_ascii_lowercase();
            msg.contains("output_format")
                || msg.contains("output format")
                || msg.contains("wav")
                || msg.contains("pcm")
                || msg.contains("192")
                || msg.contains("pro tier")
                || msg.contains("creator tier")
                || (msg.contains("format") && (msg.contains("tier") || msg.contains("plan")))
        }
        Some(_) => false,
    }
}

fn validate_voice_id(voice_id: &str) -> Result<(), ProviderError> {
    let valid = !voice_id.is_empty()
        && voice_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    if !valid {
        return Err(ProviderError::Failed(JobFailure::new(
            FailureKind::InvalidRequest,
            format!("ElevenLabs voice id {voice_id:?} is not valid"),
        )));
    }
    Ok(())
}

fn primary_language(tag: &str) -> Option<String> {
    let primary = tag.trim().split('-').next()?.trim();
    (!primary.is_empty()).then(|| primary.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_picks_best_allowed_format() {
        assert_eq!(OutputFormat::for_tier("pro"), OutputFormat::Wav48000);
        assert_eq!(OutputFormat::for_tier("scale"), OutputFormat::Wav48000);
        assert_eq!(OutputFormat::for_tier("business"), OutputFormat::Wav48000);
        assert_eq!(OutputFormat::for_tier("enterprise"), OutputFormat::Wav48000);
        assert_eq!(
            OutputFormat::for_tier("creator"),
            OutputFormat::Mp3_44100_192
        );
        assert_eq!(
            OutputFormat::for_tier("starter"),
            OutputFormat::Mp3_44100_128
        );
        assert_eq!(OutputFormat::for_tier("free"), OutputFormat::Mp3_44100_128);
        assert_eq!(OutputFormat::for_tier("trial"), OutputFormat::Mp3_44100_128);
    }

    #[test]
    fn format_refusal_is_distinguished_from_permissions_and_quota() {
        let make = |status, body: &str| Refusal {
            host: "api.elevenlabs.io".to_owned(),
            status,
            retry_after: None,
            headers: reqwest::header::HeaderMap::new(),
            body: body.to_owned(),
        };
        assert!(is_format_refusal(&make(
            403,
            r#"{"detail":{"code":"output_format_not_allowed","message":"Upgrade to Pro for wav_48000."}}"#
        )));
        assert!(is_format_refusal(&make(
            403,
            r#"{"detail":{"code":"subscription_required","message":"The wav_48000 output format requires Pro tier."}}"#
        )));
        assert!(!is_format_refusal(&make(
            403,
            r#"{"detail":{"code":"missing_permissions","message":"text_to_speech"}}"#
        )));
        assert!(!is_format_refusal(&make(
            401,
            r#"{"detail":{"code":"quota_exceeded","message":"Not enough credits."}}"#
        )));
        assert!(!is_format_refusal(&make(
            403,
            r#"{"detail":{"code":"model_access_denied","message":"Model unavailable."}}"#
        )));
    }

    #[test]
    fn v4_and_turbo_share_voice_set_and_limits() {
        let [v4, turbo] = endpoints();
        assert_eq!(v4.limits.speech.own_voices, turbo.limits.speech.own_voices);
        assert_eq!(v4.limits.speech.own_voices, Some(VoiceSet { name: None }));
        assert_eq!(v4.limits.speech.longest_text, Some(100_000));
        assert!(v4.limits.speech.words);
        assert!(turbo.limits.speech.words);
        assert!(v4.limits.speech.languages.len() >= 90);
        assert!(v4.quality > turbo.quality);
        assert!(v4.price.unwrap().amount > turbo.price.unwrap().amount);
    }
}
