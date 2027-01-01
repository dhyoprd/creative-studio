//! ElevenLabs' Instant Voice Cloning, and the clones it keeps.
//!
//! <https://elevenlabs.io/docs/api-reference/voices/ivc/create>,
//! <https://elevenlabs.io/docs/api-reference/voices/get> and
//! <https://elevenlabs.io/docs/api-reference/voices/delete>, read 2027-01-01.

use std::time::Duration;

use reqwest::Method;
use serde::Deserialize;
use studio_core::{
    AccountError, AccountHash, Capability, CloneState, Date, EndpointDescriptor, JobFailure,
    JobHandle, JobRequest, JobWorkspace, Limits, MadeClone, MediaKind, OutputRights, Price,
    PriceUnit, ProviderError, ProviderFuture, ProviderVoice, Rational, ReferenceLengths,
    SpeechLimits, UsageTerms, Usd, VoiceCloner, VoiceSet,
};

use super::accounts::no_account;
use super::{
    Detail, ElevenLabs, KEY, MEDIA_TERMS, Made, Upload, check_voice_id, failure, not_made,
    not_offered,
};
use crate::ELEVENLABS;
use crate::http::{Call, Form, HttpError};
use crate::job_input::given;

/// Our Endpoint id.
pub(super) const ENDPOINT: &str = "elevenlabs/instant-voice-clone";

const ADD: &str = "https://api.elevenlabs.io/v1/voices/add";

/// What a key needs the permission for, in our words.
const CLONING: &str = "cloning voices (voices_write)";
const READING: &str = "reading voices";
const REMOVING: &str = "removing voices (voices_write)";

/// The permission that a key needs to read how a clone stands. No page lists
/// these, but a key without one is told "The API key you used is missing the
/// permission voices_read to execute this operation".
const PERMISSION: &str = "voices_read";

/// How long a clone may take, beside its upload. It is a matter of seconds.
const PATIENCE: Duration = Duration::from_secs(300);

/// The shortest recording, and the least that all of them last together: "each
/// file must be at least 5 seconds long, and all your samples together must add
/// up to at least 10 seconds".
/// <https://elevenlabs.io/docs/help-center/product/voices/voice-cloning/what-files-do-you-accept-for-voice-cloning>
const SHORTEST: ReferenceLengths = ReferenceLengths {
    shortest: Some(Rational::whole(5)),
    longest: None,
    shortest_together: Some(Rational::whole(10)),
};

/// The most recordings that are sent. ElevenLabs sets no number, size or
/// longest length: "We don't have any set rules when it comes to number of
/// samples or length". But "having more than 2-3 minutes of audio will yield
/// little improvement", and these are three minutes of the shortest.
/// <https://elevenlabs.io/docs/help-center/product/voices/voice-cloning/how-many-voice-samples-should-i-upload-for-instant-voice-cloning>
const MOST_RECORDINGS: u32 = 36;

/// The day the pages here were read.
const CHECKED: Date = Date::new(2027, 1, 1).expect("New Year's Day");

/// What is asked of who clones a voice, and what the plans say.
///
/// - "Commercial License" and "Instant Voice Cloning" come with Starter, and
///   Free has the latter as "Limited". Each plan has its number of "Custom
///   voice slots". <https://elevenlabs.io/pricing>
/// - Somebody else's voice may be cloned only with their consent, and "Terms of
///   Service and AI Safety policies place the responsibility for authorised use
///   with the creator".
///   <https://elevenlabs.io/docs/eleven-api/concepts/voice-cloning>
const TERMS: &str = "ElevenLabs lets you clone only a voice that you have the right and the \
                     speaker's consent to clone. Cloning fully comes with the Starter plan and up, \
                     and a clone takes one of the plan's custom voice slots until it is removed. \
                     What it says may be used commercially only if it was made on a paid plan";

/// Instant Voice Cloning.
///
/// - Price: none of its own. The price lists have it only as a part of the
///   plans (<https://elevenlabs.io/pricing>,
///   <https://elevenlabs.io/pricing/api>).
/// - It shares its voices with both speech Models.
/// - Quality says nothing here: it is the only one that clones there.
pub(super) fn endpoint() -> EndpointDescriptor {
    EndpointDescriptor {
        quality: 0.5,
        est_cost_usd: 0.0,
        price: Some(Price::new(Usd::ZERO, PriceUnit::Job, CHECKED)),
        limits: Limits {
            inputs: vec![MediaKind::Audio],
            speech: SpeechLimits {
                own_voices: Some(VoiceSet { name: None }),
                references: MOST_RECORDINGS,
                reference_lengths: SHORTEST,
                ..SpeechLimits::default()
            },
            ..Limits::default()
        },
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Restricted {
            note: TERMS.to_owned(),
        }),
        media_terms: Some(format!(
            "ElevenLabs keeps the clone in the account until it is removed. {MEDIA_TERMS}"
        )),
        ..EndpointDescriptor::new(
            ENDPOINT,
            ELEVENLABS,
            "elevenlabs-instant-voice-cloning",
            // ElevenLabs names no version, so this is the day it was looked at.
            "2027-01-01",
            &[Capability::VoiceClone],
        )
    }
}

/// Has the clone of `request` made, in the account of the key it is sent with.
pub(super) async fn submit(
    adapter: &ElevenLabs,
    request: &JobRequest,
    workspace: &JobWorkspace,
) -> Result<JobHandle, ProviderError> {
    #[derive(Deserialize)]
    struct Added {
        voice_id: String,
        requires_verification: bool,
    }
    let JobRequest::VoiceClone { name, references } = request else {
        return Err(not_offered(request));
    };
    let mut form = Form::default().text("name", name);
    for (at, reference) in references.iter().enumerate() {
        let recording = Upload::of(given(workspace, reference)?).await?;
        let called = format!("recording-{}{}", at + 1, recording.extension);
        form = form.file("files", &called, recording.file, recording.length);
    }
    let key = adapter.key().await.map_err(ProviderError::Failed)?;
    // First, as a clone is of no use to who doesn't know where it is.
    let account = adapter.account_of(&key).await;
    let account = account.map_err(|error| ProviderError::Failed(no_account(error)))?;
    let call = Call::new(Method::POST, ADD)
        .map_err(|error| not_made(error, CLONING))?
        .form(form)
        .key(KEY, key)
        .timeout_beside_upload(PATIENCE)
        .busy_is_final();
    let added = adapter.run(&call, CLONING, workspace).await?;
    // The account has it by now.
    let added: Added =
        serde_json::from_slice(&added.body).map_err(|error| ProviderError::Unanswered {
            reason: format!("ElevenLabs' answer doesn't say which voice it made: {error}"),
        })?;
    Ok(adapter.done(Made::Clone(MadeClone {
        voice_id: added.voice_id,
        account,
        verified: !added.requires_verification,
    })))
}

impl ElevenLabs {
    async fn clone_state(
        &self,
        voice_id: &str,
        account: AccountHash,
    ) -> Result<CloneState, AccountError> {
        #[derive(Deserialize)]
        struct Voice {
            voice_verification: Option<Verification>,
        }
        #[derive(Deserialize)]
        struct Verification {
            requires_verification: bool,
            is_verified: bool,
        }
        let unanswered = |failure: JobFailure| AccountError::Unanswered {
            reason: failure.reason,
        };
        let url = url(voice_id).map_err(unanswered)?;
        let call = Call::get(&url).map_err(|error| unanswered(failure(error, READING)))?;
        let call = call.key(KEY, self.key_of(account).await.map_err(unanswered)?);
        let answer = match self.http.send(&call).await {
            Ok(answer) => answer,
            Err(HttpError::Refused(refusal)) if Detail::of(&refusal).lacks_a_permission() => {
                return Err(AccountError::NotAllowed {
                    permission: PERMISSION.to_owned(),
                });
            }
            Err(error) if is_gone(&error) => return Ok(CloneState::Gone),
            Err(error) => return Err(unanswered(failure(error, READING))),
        };
        let voice = serde_json::from_slice::<Voice>(&answer.body);
        let voice = voice.map_err(|error| AccountError::Unanswered {
            reason: format!("ElevenLabs' answer about a voice can't be read: {error}"),
        })?;
        let is_held_back = |proof: &Verification| proof.requires_verification && !proof.is_verified;
        Ok(
            match voice.voice_verification.as_ref().is_some_and(is_held_back) {
                true => CloneState::Unverified,
                false => CloneState::Ready,
            },
        )
    }

    async fn remove_clone(&self, voice_id: &str, account: AccountHash) -> Result<(), JobFailure> {
        let call = Call::new(Method::DELETE, &url(voice_id)?);
        let call = call.map_err(|error| failure(error, REMOVING))?;
        let call = call.key(KEY, self.key_of(account).await?);
        match self.http.send(&call).await {
            Ok(_) => Ok(()),
            Err(error) if is_gone(&error) => Ok(()),
            Err(error) => Err(failure(error, REMOVING)),
        }
    }
}

/// Where the voice `voice_id` is.
fn url(voice_id: &str) -> Result<String, JobFailure> {
    check_voice_id(voice_id)?;
    Ok(format!("https://api.elevenlabs.io/v1/voices/{voice_id}"))
}

/// Whether `error` says that the account has no such voice.
fn is_gone(error: &HttpError) -> bool {
    matches!(error, HttpError::Refused(refusal) if Detail::of(refusal).names_no_voice())
}

impl VoiceCloner for ElevenLabs {
    fn account(&self) -> ProviderFuture<'_, Result<AccountHash, AccountError>> {
        Box::pin(async move {
            let key = self.key().await;
            let key = key.map_err(|failure| AccountError::Unanswered {
                reason: failure.reason,
            })?;
            self.account_of(&key).await
        })
    }

    fn state<'a>(
        &'a self,
        voice: &'a ProviderVoice,
        account: AccountHash,
    ) -> ProviderFuture<'a, Result<CloneState, AccountError>> {
        Box::pin(self.clone_state(&voice.voice_id, account))
    }

    fn remove<'a>(
        &'a self,
        voice: &'a ProviderVoice,
        account: AccountHash,
    ) -> ProviderFuture<'a, Result<(), JobFailure>> {
        Box::pin(self.remove_clone(&voice.voice_id, account))
    }
}
