//! Eleven Music (`music_v2_5`).
//!
//! <https://elevenlabs.io/docs/api-reference/music/compose>, read 2027-01-01.

use std::time::Duration;

use reqwest::Method;
use reqwest::header::{CONTENT_TYPE, HeaderValue};
use serde_json::json;
use studio_core::{
    Capability, Date, Durations, EndpointDescriptor, JobHandle, JobRequest, JobWorkspace, Limits,
    OutputRights, Price, PriceUnit, ProviderError, Rational, UsageTerms, Usd,
};

use super::{ElevenLabs, KEY, Made, not_made, not_offered};
use crate::ELEVENLABS;
use crate::http::Call;

pub(super) const ENDPOINT: &str = "elevenlabs/music-v2.5";

/// What a key needs the permission for, in our words.
const ACTION: &str = "music";

/// The Model is asked for by name: the one ElevenLabs takes otherwise goes
/// away on 2027-01-31
/// (<https://elevenlabs.io/docs/overview/models#deprecated-models>).
const MODEL: &str = "music_v2_5";

/// Without a format it "lets the API pick the best format for the selected
/// model", which is an MP3 at 48 kHz and 192 kbit/s.
const URL: &str = "https://api.elevenlabs.io/v1/music";

/// How long music may take. ElevenLabs says nothing of it. Giving up on a piece
/// that is still made pays for nothing, so it is long.
const PATIENCE: Duration = Duration::from_secs(20 * 60);

/// Ten minutes at 192 kbit/s are 14.4 megabytes.
const LONGEST_ANSWER: usize = 64 * 1024 * 1024;

/// The day the pages below were read.
const CHECKED: Date = Date::new(2027, 1, 1).expect("New Year's Day");

/// What the user may do with the music, on every plan from Starter to Business:
/// "All online and offline commercial use permitted, except film, TV, radio,
/// and Studio Games". A library of it is prohibited on these too. Only the plan
/// "Enterprise Music" has no such exception. Free has no API for music.
/// <https://elevenlabs.io/music-terms>, updated 2026-10-09.
const TERMS: &str = "On every plan but Enterprise Music, ElevenLabs allows no use of its music in \
                     film, TV, radio or studio games, nor in a music library. Other commercial \
                     use is allowed";

/// Has the music of `request` made, and saves it in `workspace`.
pub(super) async fn submit(
    adapter: &ElevenLabs,
    request: &JobRequest,
    workspace: &JobWorkspace,
) -> Result<JobHandle, ProviderError> {
    let JobRequest::TextToMusic {
        prompt,
        duration,
        instrumental,
        ..
    } = request
    else {
        return Err(not_offered(request));
    };
    // A seed "cannot be used in conjunction with prompt". Without a length "the
    // model will choose a length based on the prompt".
    let mut body = json!({
        "prompt": prompt,
        "model_id": MODEL,
        "force_instrumental": instrumental,
    });
    if let Some(duration) = duration {
        let millis = i128::from(duration.num()) * 1000;
        // No shorter than asked for.
        let millis = millis.div_euclid(i128::from(duration.den()))
            + i128::from(millis % i128::from(duration.den()) != 0);
        body["music_length_ms"] = json!(millis);
    }
    let key = adapter.key().await.map_err(ProviderError::Failed)?;
    let call = Call::new(Method::POST, URL)
        .map_err(|error| not_made(error, ACTION))?
        .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
        .body(body.to_string().into_bytes())
        .key(KEY, key)
        .timeout(PATIENCE)
        .limit(LONGEST_ANSWER)
        .busy_is_final();
    let music = adapter.run(&call, ACTION, workspace).await?;
    let file_name = adapter.save(&music.body, "mp3", workspace).await?;
    Ok(adapter.done(Made::Sound {
        file_name,
        words: Vec::new(),
    }))
}

/// Music v2.5 by ElevenLabs.
///
/// - Price: the API's price list says "$0.15 per minute"
///   (<https://elevenlabs.io/pricing/api>), and the plans' page "about 900
///   [credits] per minute, and the exact cost varies by plan"
///   (<https://elevenlabs.io/pricing>). A credit is dearest on Starter, at $6
///   for 30,000, which makes $0.18 a minute. The estimate is the higher one, so
///   that it is not too low.
/// - What an answer says it cost is in credits, so it isn't reported.
/// - Length: "between 3000ms and 600000ms".
/// - `force_instrumental` "guarantees that the generated song will be
///   instrumental".
/// - Quality: rated 999 for music without a voice, 2027-01-01, on
///   <https://artificialanalysis.ai/music/leaderboard/instrumental>. What a
///   rating comes to is as for fal's Models.
/// - Rights: see [`TERMS`].
/// - It takes no seed with a prompt.
pub(super) fn endpoint() -> EndpointDescriptor {
    EndpointDescriptor {
        quality: 0.5,
        // A minute.
        est_cost_usd: 0.18,
        price: Some(Price::new(
            Usd::from_nanos(3_000_000),
            PriceUnit::OutputSecond,
            CHECKED,
        )),
        limits: Limits {
            durations: Durations::Between {
                min: Rational::whole(3),
                max: Rational::whole(600),
                step: None,
            },
            instrumental: true,
            ..Limits::default()
        },
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Restricted {
            note: TERMS.to_owned(),
        }),
        ..EndpointDescriptor::new(
            ENDPOINT,
            ELEVENLABS,
            "elevenlabs-music-v2.5",
            // ElevenLabs names no finer version, so this is the day it was
            // looked at.
            "2027-01-01",
            &[Capability::TextToMusic],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_estimate_is_never_lower_than_any_page_says() {
        let price = f64::from(endpoint().price.unwrap().amount.as_f32());
        let credit = 6.0 / 30_000.0;

        assert!(price * 60.0 >= f64::max(0.15, 900.0 * credit) - 1e-7);
    }
}
