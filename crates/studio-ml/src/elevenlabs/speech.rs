//! ElevenLabs' speech (`eleven_v4` and `eleven_v4_turbo`), with the times of
//! its words.
//!
//! <https://elevenlabs.io/docs/api-reference/text-to-speech/convert-with-timestamps>,
//! read 2027-01-01.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use reqwest::Method;
use reqwest::header::{CONTENT_TYPE, HeaderValue};
use serde::Deserialize;
use serde_json::json;
use studio_core::{
    Capability, Date, EndpointDescriptor, JobHandle, JobPhase, JobRequest, JobWorkspace, Limits,
    OutputRights, Price, PriceUnit, ProviderError, ProviderKey, SpeechLimits, UsageTerms, Usd,
    VoiceSet, VoiceSource,
};

use super::alignment::{self, CharAlignment};
use super::{Detail, ElevenLabs, KEY, KEY_QUESTION, Made, check_voice_id, not_made, refused};
use crate::ELEVENLABS;
use crate::http::{Call, HttpError, Refusal};

/// What a key needs the permission for, in our words.
const ACTION: &str = "text to speech";

/// How long the speech of one request may take. ElevenLabs says nothing of it.
/// Giving up on one that is still made pays for nothing, so it is long.
const PATIENCE: Duration = Duration::from_secs(900);

/// The longest answer that is taken. The longest text is some 40 minutes of
/// Chinese, which is about 310 MB of WAV in base64. An answer that is cut off
/// is paid for all the same.
const LONGEST_ANSWER: usize = 512 << 20;

/// The longest text of one request. ElevenLabs' pages disagree: 100,000
/// characters for `eleven_v4`
/// (<https://elevenlabs.io/docs/overview/models#character-limits>), and "The
/// maximum request size is 10,000 characters for Eleven v4"
/// (<https://elevenlabs.io/pricing/api>). None says it for the Turbo.
const LONGEST_TEXT: u32 = 10_000;

/// The day the pages here were read.
const CHECKED: Date = Date::new(2027, 1, 1).expect("New Year's Day");

/// What the user may do with the speech, and how good it sounds. Both go by
/// the plan, which their key may not be allowed to tell us.
///
/// - "The free plan does not include a commercial license", and what it makes
///   must be attributed "by including "elevenlabs.io" or "11.ai" in the
///   title"; "All paid plans include a commercial license".
///   <https://elevenlabs.io/docs/help-center/legal/can-i-publish-the-content-i-generate-on-the-platform>
/// - For the sound, see [`Format`].
const TERMS: &str = "ElevenLabs allows commercial use only of speech made on a paid plan. Speech \
                     made on its Free plan needs \"elevenlabs.io\" in the title. The sound is \
                     uncompressed from the Pro plan up, MP3 at 192 kbit/s on Creator, and MP3 at \
                     128 kbit/s below that";

/// The languages of both Models, which are of one family.
/// <https://elevenlabs.io/docs/overview/models#supported-languages>
const LANGUAGES: &[&str] = &[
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

/// What the sound comes as. "MP3 with 192kbps bitrate requires you to be
/// subscribed to Creator tier or above. PCM and WAV formats with 44.1kHz sample
/// rate requires you to be subscribed to Pro tier or above." Nothing is said of
/// WAV at 48 kHz, which our projects have, so a refusal is counted with.
///
/// Every plan may have Opus at 192 kbit/s, which would sound better than either
/// MP3. But no page says what file it comes in, and finding out costs money.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Wav,
    Mp3At192,
    Mp3At128,
}

impl Format {
    /// What ElevenLabs calls it.
    fn name(self) -> &'static str {
        match self {
            Format::Wav => "wav_48000",
            Format::Mp3At192 => "mp3_44100_192",
            Format::Mp3At128 => "mp3_44100_128",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Format::Wav => "wav",
            Format::Mp3At192 | Format::Mp3At128 => "mp3",
        }
    }

    /// The best of those that more plans have.
    fn lesser(self) -> Option<Format> {
        match self {
            Format::Wav => Some(Format::Mp3At192),
            Format::Mp3At192 => Some(Format::Mp3At128),
            Format::Mp3At128 => None,
        }
    }

    /// The best that an account on the plan `tier` may have. One that isn't
    /// known here may have any, and is refused what it may not.
    /// <https://elevenlabs.io/docs/api-reference/user/subscription/get>
    fn of_plan(tier: &str) -> Format {
        match tier {
            "free" | "starter" | "trial" => Format::Mp3At128,
            "creator" => Format::Mp3At192,
            _ => Format::Wav,
        }
    }
}

/// Both Models.
///
/// - Price: $0.08 and $0.04 per 1,000 characters
///   (<https://elevenlabs.io/pricing/api>), which are 1 and 0.5 credits for
///   each (<https://elevenlabs.io/pricing>). What a credit costs differs by
///   plan. It is dearest on Starter, at $6 for 30,000, which makes $0.20 and
///   $0.10. The estimate is the highest of these, so that it is never too low.
/// - What an answer says it cost is in credits, so it isn't reported.
/// - Rights: see [`TERMS`].
/// - Seed: "our system will make a best effort to sample deterministically
///   [...] Determinism is not guaranteed."
/// - Quality: rated 1343 and 1344 by people who chose the better of two without
///   knowing whose they were, which is the same within the margin of 13
///   (<https://artificialanalysis.ai/text-to-speech/leaderboard>). It is how
///   often one is expected to be chosen over a Model rated 1000, as for fal's.
/// - Neither is among those to be removed
///   (<https://elevenlabs.io/docs/overview/models#deprecated-models>).
pub(super) fn endpoints() -> [EndpointDescriptor; 2] {
    [
        speech("elevenlabs/eleven-v4", "elevenlabs-eleven-v4", 20),
        speech(
            "elevenlabs/eleven-v4-turbo",
            "elevenlabs-eleven-v4-turbo",
            10,
        ),
    ]
}

/// An Endpoint that takes `cents` for 1,000 characters. All of them speak in
/// the same voices, so a Voice needs one binding for all.
fn speech(id: &str, model: &str, cents: u32) -> EndpointDescriptor {
    EndpointDescriptor {
        quality: 0.88,
        // A line of 100 characters.
        est_cost_usd: cents as f32 / 1_000.0,
        price: Some(Price::new(
            Usd::from_cents(cents.into()),
            PriceUnit::ThousandCharacters,
            CHECKED,
        )),
        limits: Limits {
            speech: SpeechLimits {
                own_voices: Some(VoiceSet { name: None }),
                languages: LANGUAGES.iter().map(|&tag| tag.to_owned()).collect(),
                longest_text: Some(LONGEST_TEXT),
                words: true,
                ..SpeechLimits::default()
            },
            ..Limits::default()
        },
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Restricted {
            note: TERMS.to_owned(),
        }),
        takes_seed: true,
        ..EndpointDescriptor::new(
            id,
            ELEVENLABS,
            model,
            // ElevenLabs names no finer version, so this is the day it was
            // looked at.
            "2027-01-01",
            &[Capability::TextToSpeech],
        )
    }
}

/// What ElevenLabs calls the Model whose Endpoint is `id`, if it speaks.
pub(super) fn model(id: &str) -> Option<&'static str> {
    match id {
        "elevenlabs/eleven-v4" => Some("eleven_v4"),
        "elevenlabs/eleven-v4-turbo" => Some("eleven_v4_turbo"),
        _ => None,
    }
}

/// What ElevenLabs answers with.
#[derive(Deserialize)]
struct Spoken {
    audio_base64: String,
    /// Of the text as it was sent.
    alignment: Option<CharAlignment>,
}

/// Has the speech of `request` made by `model`, and saves it in `workspace`.
pub(super) async fn submit(
    adapter: &ElevenLabs,
    model: &str,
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
    let VoiceSource::Id(voice) = voice else {
        return Err(ProviderError::Unsupported {
            reason: "it speaks only in voices it already has".to_owned(),
        });
    };
    check_voice_id(voice).map_err(ProviderError::Failed)?;
    // It takes 32 bits of a seed.
    let mut body = json!({ "text": text, "model_id": model, "seed": *seed as u32 });
    if let Some(tag) = language {
        // It takes the language alone: `pt` of `pt-BR`.
        let language = tag.split('-').next().unwrap_or(tag);
        body["language_code"] = language.to_ascii_lowercase().into();
    }
    let key = adapter.key().await.map_err(ProviderError::Failed)?;
    let mut format = best_format(adapter, &key).await?;
    let (spoken, format) = loop {
        let url = format!(
            "https://api.elevenlabs.io/v1/text-to-speech/{voice}/with-timestamps?output_format={}",
            format.name()
        );
        let call = Call::new(Method::POST, &url)
            .map_err(|error| not_made(error, ACTION))?
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .body(body.to_string().into_bytes())
            .key(KEY, key.clone())
            .timeout(PATIENCE)
            .limit(LONGEST_ANSWER)
            .busy_is_final();
        if workspace.cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        workspace.phases.enter(JobPhase::Running);
        match (adapter.make(&call, workspace).await, format.lesser()) {
            (Ok(spoken), _) => break (spoken, format),
            (Err(HttpError::Refused(refusal)), Some(lesser)) if is_about_format(&refusal) => {
                format = lesser;
            }
            (Err(error), _) => return Err(not_made(error, ACTION)),
        }
    };
    // It is paid for by now.
    let unreadable = |what: String| ProviderError::Unanswered {
        reason: format!("ElevenLabs' answer isn't the speech it should be: {what}"),
    };
    let spoken: Spoken =
        serde_json::from_slice(&spoken.body).map_err(|error| unreadable(error.to_string()))?;
    let sound = BASE64.decode(&spoken.audio_base64);
    let sound = sound.map_err(|error| unreadable(error.to_string()))?;
    let words = spoken.alignment.as_ref().map(alignment::to_words);
    let words = words.unwrap_or_default();
    let file_name = adapter.save(&sound, format.extension(), workspace).await?;
    Ok(adapter.done(Made::Sound { file_name, words }))
}

/// The best format for the account of `key`, by its plan. This is asked every
/// time, as it is free and a plan may change. A key that may not tell its plan
/// starts with the best there is.
async fn best_format(adapter: &ElevenLabs, key: &ProviderKey) -> Result<Format, ProviderError> {
    #[derive(Deserialize)]
    struct User {
        subscription: Subscription,
    }
    #[derive(Deserialize)]
    struct Subscription {
        tier: String,
    }
    let call = Call::get(KEY_QUESTION.url).map_err(|error| not_made(error, ACTION))?;
    match adapter.http.send(&call.key(KEY, key.clone())).await {
        Ok(answer) => {
            let user = serde_json::from_slice::<User>(&answer.body);
            Ok(user.map_or(Format::Wav, |user| Format::of_plan(&user.subscription.tier)))
        }
        Err(HttpError::Refused(refusal)) if Detail::of(&refusal).is_explicitly_about_the_key() => {
            Err(refused(&refusal, ACTION))
        }
        Err(error @ HttpError::Unreachable { .. }) => Err(not_made(error, ACTION)),
        Err(_) => Ok(Format::Wav),
    }
}

/// Whether `refusal` is of the format that was asked for. No page gives the
/// code for a plan that doesn't have it, so its words count too. At worst, a
/// refusal of something else is heard once more for each lesser format.
fn is_about_format(refusal: &Refusal) -> bool {
    let detail = Detail::of(refusal);
    match detail.code() {
        Some("output_format_not_allowed" | "invalid_output_format") => true,
        Some(
            "missing_permissions"
            | "insufficient_permissions"
            | "quota_exceeded"
            | "insufficient_credits",
        ) => false,
        _ => {
            let said = detail.message.unwrap_or_default().to_lowercase();
            matches!(refusal.status, 400 | 402 | 403 | 422)
                && ["format", "wav", "pcm", "192"]
                    .iter()
                    .any(|word| said.contains(word))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_gets_the_best_format_it_has() {
        for (plan, format) in [
            ("free", Format::Mp3At128),
            ("starter", Format::Mp3At128),
            ("creator", Format::Mp3At192),
            ("pro", Format::Wav),
            ("scale_2024_08_10", Format::Wav),
            ("one_that_is_new", Format::Wav),
        ] {
            assert_eq!(Format::of_plan(plan), format, "{plan}");
        }
    }

    #[test]
    fn only_a_refusal_of_the_format_is_about_it() {
        for (status, code, message, is) in [
            (403, "output_format_not_allowed", "", true),
            (
                403,
                "subscription_required",
                "The wav_48000 output format needs Pro.",
                true,
            ),
            (400, "invalid_output_format", "", true),
            (
                403,
                "subscription_required",
                "This voice needs the Creator tier.",
                false,
            ),
            (403, "missing_permissions", "text_to_speech", false),
            (
                401,
                "quota_exceeded",
                "Not enough credits for this format.",
                false,
            ),
            (403, "model_access_denied", "Model unavailable.", false),
            (500, "internal_error", "No format.", false),
        ] {
            let refusal = Refusal {
                host: "api.elevenlabs.io".to_owned(),
                status,
                retry_after: None,
                headers: reqwest::header::HeaderMap::new(),
                body: json!({ "detail": { "code": code, "message": message } }).to_string(),
            };
            assert_eq!(is_about_format(&refusal), is, "{code}: {message}");
        }
    }

    /// The highest price that any of ElevenLabs' pages gives to a paid plan.
    #[test]
    fn an_estimate_is_never_lower_than_any_page_says() {
        let credit = 6.0 / 30_000.0;
        for (endpoint, (listed, credits)) in endpoints().iter().zip([(0.08, 1.0), (0.04, 0.5)]) {
            let price = f64::from(endpoint.price.as_ref().unwrap().amount.as_f32());

            assert!(price >= f64::max(listed, 1000.0 * credits * credit) - 1e-7);
            assert!(model(&endpoint.id.0).is_some());
        }
    }
}
