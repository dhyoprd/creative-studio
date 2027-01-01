//! ElevenLabs' sound effects (`eleven_text_to_sound_v3`).
//!
//! <https://elevenlabs.io/docs/api-reference/text-to-sound-effects/convert>,
//! read 2026-12-24.

use std::sync::atomic::Ordering;
use std::time::Duration;

use reqwest::Method;
use reqwest::header::{CONTENT_TYPE, HeaderValue};
use serde_json::json;
use studio_core::{
    Capability, Date, Durations, EndpointDescriptor, JobHandle, JobId, JobPhase, JobRequest,
    JobWorkspace, Limits, OutputRights, Price, PriceUnit, ProviderError, Rational, UsageTerms, Usd,
};

use super::{ElevenLabs, KEY, State, not_made};
use crate::ELEVENLABS;
use crate::http::{Call, HttpError};

/// Our sound-effect Endpoint id.
pub(super) const ENDPOINT: &str = "elevenlabs/text-to-sound-v3";

/// The version is asked for by name: the one ElevenLabs takes otherwise goes
/// away on 2027-03-01
/// (<https://elevenlabs.io/docs/overview/models#deprecated-models>).
const MODEL: &str = "eleven_text_to_sound_v3";

/// ElevenLabs' default, and the best that every plan may ask for.
const URL: &str = "https://api.elevenlabs.io/v1/sound-generation?output_format=mp3_44100_128";

/// How long a sound effect may take. ElevenLabs says nothing of it. Giving up
/// on one that is still made pays for nothing, so it is long.
const PATIENCE: Duration = Duration::from_secs(300);

/// The day the pages below were read.
const CHECKED: Date = Date::new(2026, 12, 24).expect("a day in December");

/// What the user may do with the sounds.
///
/// - By plan: "The free plan does not include a commercial license", and what
///   it makes must be attributed "by including "elevenlabs.io" or "11.ai" in
///   the title"; "All paid plans include a commercial license".
///   <https://elevenlabs.io/docs/help-center/legal/can-i-publish-the-content-i-generate-on-the-platform>
/// - On every plan, only "in respect of Output combined with other material",
///   and not "as isolated audio files or samples, or as part of any sound,
///   sample, effects, or music library".
///   <https://elevenlabs.io/sound-effects-terms>, updated 2026-12-18.
///
/// No free call says which plan the user has without a permission that their
/// key may lack, so the note has both.
const TERMS: &str = "ElevenLabs allows commercial use only of what was made on a paid plan. What \
                     was made on its Free plan needs \"elevenlabs.io\" in the title. On any plan, \
                     a sound effect may only be used combined with other material, never sold or \
                     shared by itself or in a sound library";

/// Has the sound of `request` made, and saves it in `workspace`.
pub(super) async fn submit(
    adapter: &ElevenLabs,
    request: &JobRequest,
    workspace: &JobWorkspace,
) -> Result<JobHandle, ProviderError> {
    let JobRequest::TextToSoundEffect {
        prompt, duration, ..
    } = request
    else {
        return Err(ProviderError::Unsupported {
            reason: format!("it doesn't offer {}", request.capability()),
        });
    };
    // It takes no seed. Without a duration it "will guess the optimal
    // duration using the prompt".
    let mut body = json!({ "text": prompt, "model_id": MODEL });
    if let Some(duration) = duration {
        body["duration_seconds"] = (duration.num() as f64 / f64::from(duration.den())).into();
    }
    let key = adapter.read_key_for_job().await?;
    // How long it asks to be left alone is about every Job there, so the
    // Job layer hears of it at once.
    let call = Call::new(Method::POST, URL)
        .map_err(|error| not_made(error, "sound effects"))?
        .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
        .body(body.to_string().into_bytes())
        .key(KEY, key)
        .timeout(PATIENCE)
        .busy_is_final();
    if workspace.cancel.is_cancelled() {
        return Err(ProviderError::Cancelled);
    }
    workspace.phases.enter(JobPhase::Running);
    let sound = adapter.http.send(&call).await.map_err(|error| {
        if let HttpError::Refused(refusal) = &error
            && refusal.status == 429
            && let Some(wait) = refusal.retry_after
        {
            workspace.phases.asked_to_wait(wait);
        }
        not_made(error, "sound effects")
    })?;
    workspace.phases.enter(JobPhase::Saving);
    let number = adapter.next_job.fetch_add(1, Ordering::Relaxed);
    let id = JobId(format!("{:016x}-{number}", adapter.instance));
    let file_name = format!("{id}.mp3");
    let file = workspace.dir.join(&file_name);
    tokio::fs::write(&file, sound.body).await.map_err(|error| {
        // Any other error would say that nothing was billed.
        ProviderError::Unanswered {
            reason: format!("ElevenLabs made the sound, but it can't be saved: {error}"),
        }
    })?;
    let state = State {
        instance: adapter.instance,
        file_name,
        has_words: false,
    };
    Ok(JobHandle::new(id, state))
}

/// SFX v3 by ElevenLabs.
///
/// - Price: ElevenLabs' pages disagree. The API's price list says "$0.12 per
///   minute", which is $0.002 a second
///   (<https://elevenlabs.io/pricing/api>). The guide says "40 credits per
///   second when duration is specified"
///   (<https://elevenlabs.io/docs/overview/capabilities/sound-effects>), and
///   the plans' page 200 credits for one without
///   (<https://elevenlabs.io/pricing>). What a credit costs differs by plan.
///   It is dearest on Starter, at $6 for 30,000, which makes $0.008 a second
///   and $0.04 for one without a duration. The estimate is the highest of
///   these, so that it is never too low: $0.008 a second, or $0.06, the list
///   price of the longest, for one without a duration. A live half-second call
///   on 2026-12-29 returned `character-cost: 10` (20 credits a second,
///   pro-rated), which is under this estimate.
/// - What an answer says it cost is in credits, so it isn't reported.
/// - Length: the reference says "at least 0.5 and at most 30" seconds. The
///   guide says from 0.1.
/// - Rights: see [`TERMS`].
/// - It takes no seed.
///
/// Nobody has rated it yet, so its quality is 0.
pub(super) fn endpoint() -> EndpointDescriptor {
    let cents = |cents: u64| Usd::from_nanos(cents * 10_000_000);
    EndpointDescriptor {
        // One without a duration.
        est_cost_usd: 0.06,
        price: Some(Price {
            any_length: Some(cents(6)),
            ..Price::new(Usd::from_nanos(8_000_000), PriceUnit::OutputSecond, CHECKED)
        }),
        limits: Limits {
            durations: Durations::Between {
                min: Rational::new(1, 2).expect("half a second"),
                max: Rational::whole(30),
                step: None,
            },
            ..Limits::default()
        },
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Restricted {
            note: TERMS.to_owned(),
        }),
        ..EndpointDescriptor::new(
            ENDPOINT,
            ELEVENLABS,
            "elevenlabs-text-to-sound-v3",
            // ElevenLabs names no finer version, so this is the day it was
            // looked at.
            "2026-12-24",
            &[Capability::TextToSoundEffect],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The highest price that any of ElevenLabs' pages gives to a paid plan.
    #[test]
    fn an_estimate_is_never_lower_than_any_page_says() {
        let price = endpoint().price.unwrap();
        // 40 credits a second and 200 without a duration, at $6 for 30,000,
        // and $0.12 a minute for up to 30 seconds.
        let credit = 6.0 / 30_000.0;

        assert!(f64::from(price.amount.as_f32()) >= 40.0 * credit - 1e-9);
        let any_length = f64::from(price.any_length.unwrap().as_f32());
        assert!(any_length >= f64::max(200.0 * credit, 0.12 / 2.0) - 1e-8);
    }
}
