//! ElevenLabs' Forced Alignment: when a text that is known is said in a sound.
//!
//! <https://elevenlabs.io/docs/api-reference/forced-alignment/create> and
//! <https://elevenlabs.io/docs/overview/capabilities/forced-alignment>, read
//! 2027-01-01.

use std::time::Duration;

use reqwest::Method;
use serde::Deserialize;
use studio_core::{
    Capability, Date, Durations, EndpointDescriptor, FailureKind, JobFailure, JobHandle, JobPhase,
    JobRequest, JobWorkspace, Limits, MediaKind, OutputRights, Price, PriceUnit, ProviderError,
    Rational, SpeechLimits, UsageTerms, Usd,
};

use super::alignment::{self, CharAlignment};
use super::{ElevenLabs, KEY, MEDIA_TERMS, Made, Recording, not_made};
use crate::ELEVENLABS;
use crate::http::{Call, Form};
use crate::job_input::given;

/// Our Endpoint id.
pub(super) const ENDPOINT: &str = "elevenlabs/forced-alignment";

const URL: &str = "https://api.elevenlabs.io/v1/forced-alignment";

/// What a key needs the permission for, in our words.
const ACTION: &str = "forced alignment";

/// How long it may take, with its upload. ElevenLabs says nothing of it.
const PATIENCE: Duration = Duration::from_secs(900);

/// The longest answer that is taken. Each character has some 60 bytes of its
/// own there, and each word some 80.
const LONGEST_ANSWER: usize = 128 << 20;

/// "Maximum audio duration: 10 hours".
const LONGEST: Rational = Rational::whole(10 * 60 * 60);

/// "Maximum text length: 675,000 characters".
const LONGEST_TEXT: u32 = 675_000;

/// The largest file, in bytes. The pages disagree: "The file size must be less
/// than 1GB" and "Maximum file size: 3 GB".
const LARGEST: u64 = 1_000_000_000;

/// The day the pages here were read.
const CHECKED: Date = Date::new(2027, 1, 1).expect("New Year's Day");

/// "The free plan does not include a commercial license"; "All paid plans
/// include a commercial license".
/// <https://elevenlabs.io/docs/help-center/legal/can-i-publish-the-content-i-generate-on-the-platform>
const TERMS: &str = "ElevenLabs allows commercial use only of what was made on a paid plan";

/// Forced Alignment.
///
/// - Price: "Same rate as the Speech to Text API", which is "$0.20 price per
///   hour" in the API's list (<https://elevenlabs.io/pricing/api>) and "330
///   [credits] per minute" in the plans' (<https://elevenlabs.io/pricing>).
///   What a credit costs differs by plan. It is dearest on Starter, at $6 for
///   30,000, which makes $0.0011 a second. The estimate is the highest of
///   these, so that it is never too low.
/// - It names 29 languages. A text doesn't say which one it is in, so that
///   rules out nothing.
/// - Quality says nothing here: it is the only one that aligns there.
pub(super) fn endpoint() -> EndpointDescriptor {
    EndpointDescriptor {
        quality: 0.5,
        // A line of five seconds.
        est_cost_usd: 0.0055,
        price: Some(Price::new(
            Usd::from_nanos(1_100_000),
            PriceUnit::OutputSecond,
            CHECKED,
        )),
        limits: Limits {
            inputs: vec![MediaKind::Audio, MediaKind::Video],
            durations: Durations::Between {
                min: Rational::ZERO,
                max: LONGEST,
                step: None,
            },
            speech: SpeechLimits {
                longest_text: Some(LONGEST_TEXT),
                ..SpeechLimits::default()
            },
            ..Limits::default()
        },
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Restricted {
            note: TERMS.to_owned(),
        }),
        media_terms: Some(MEDIA_TERMS.to_owned()),
        ..EndpointDescriptor::new(
            ENDPOINT,
            ELEVENLABS,
            "elevenlabs-forced-alignment",
            // ElevenLabs names no version, so this is the day it was looked at.
            "2027-01-01",
            &[Capability::Alignment],
        )
    }
}

/// What ElevenLabs answers with. Its words aren't read: in a script without
/// spaces they are whatever the Model makes of it, and ours have to be the same
/// as those of speech.
#[derive(Deserialize)]
struct Aligned {
    characters: Vec<Character>,
}

#[derive(Deserialize)]
struct Character {
    text: String,
    start: f64,
    end: f64,
}

/// Has the words of `request` found in its sound.
pub(super) async fn submit(
    adapter: &ElevenLabs,
    request: &JobRequest,
    workspace: &JobWorkspace,
) -> Result<JobHandle, ProviderError> {
    let JobRequest::Alignment { audio, text } = request else {
        return Err(ProviderError::Unsupported {
            reason: format!("it doesn't offer {}", request.capability()),
        });
    };
    // Nobody says a tag.
    let text = alignment::without_tags(text).trim().to_owned();
    if text.is_empty() {
        return Err(ProviderError::Failed(JobFailure::new(
            FailureKind::InvalidRequest,
            "the text has no words to find in the sound",
        )));
    }
    let sound = Recording::of(given(workspace, audio)?).await?;
    if sound.length >= LARGEST {
        return Err(ProviderError::Unsupported {
            reason: format!(
                "the sound has {} bytes, and ElevenLabs takes less than {LARGEST}",
                sound.length
            ),
        });
    }
    let called = format!("sound{}", sound.extension);
    let form = Form::default().text("text", &text);
    let form = form.file("file", &called, sound.file, sound.length);
    let key = adapter.key().await.map_err(ProviderError::Failed)?;
    let call = Call::new(Method::POST, URL)
        .map_err(|error| not_made(error, ACTION))?
        .form(form)
        .key(KEY, key)
        .timeout(PATIENCE)
        .limit(LONGEST_ANSWER)
        .busy_is_final();
    if workspace.cancel.is_cancelled() {
        return Err(ProviderError::Cancelled);
    }
    workspace.phases.enter(JobPhase::Running);
    let aligned = adapter.make(&call, workspace).await;
    let aligned = aligned.map_err(|error| not_made(error, ACTION))?;
    // It is paid for by now.
    let aligned: Aligned =
        serde_json::from_slice(&aligned.body).map_err(|error| ProviderError::Unanswered {
            reason: format!("ElevenLabs' answer isn't the times it should be: {error}"),
        })?;
    let mut found = CharAlignment::default();
    for character in aligned.characters {
        found.characters.push(character.text);
        found.character_start_times_seconds.push(character.start);
        found.character_end_times_seconds.push(character.end);
    }
    let words = alignment::to_words(&found.along(&text));
    Ok(adapter.done(Made::Words { words }))
}
