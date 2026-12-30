//! ElevenLabs' sound effects, the one thing its adapter serves.
//!
//! ElevenLabs has no queue: the answer to the request is the audio itself. So
//! a submission makes the whole call, and the Job runs inside this process.
//! That way everything that can go wrong is an answer to the submission,
//! where [`ProviderError::Unanswered`] can say that nobody knows whether the
//! sound was made. What an earlier process asked for is lost with it.
//!
//! <https://elevenlabs.io/docs/api-reference/text-to-sound-effects/convert>,
//! read 2026-12-24.

use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use reqwest::Method;
use reqwest::header::{CONTENT_TYPE, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::json;
use studio_core::{
    CancelOutcome, Capability, Date, Durations, EndpointDescriptor, FailureKind, JobFailure,
    JobHandle, JobId, JobOutput, JobPhase, JobRequest, JobStatus, JobWorkspace, KeyReader, Limits,
    OutputRights, Price, PriceUnit, Provider, ProviderError, ProviderFuture, ProviderId, Rational,
    UsageTerms, Usd,
};

use super::{Detail, KEY, is_plain};
use crate::ELEVENLABS;
use crate::http::{Call, Http, HttpError, Refusal};
use crate::key_check::read_key;

/// The version is asked for by name: the one ElevenLabs takes otherwise goes
/// away on 2027-03-01
/// (<https://elevenlabs.io/docs/overview/models#deprecated-models>).
const MODEL: &str = "eleven_text_to_sound_v3";

/// ElevenLabs' default, and the best that every plan may ask for.
const URL: &str = "https://api.elevenlabs.io/v1/sound-generation?output_format=mp3_44100_128";

/// The sound effects ElevenLabs makes at once on Free and Starter, its lowest
/// plans. <https://elevenlabs.io/docs/overview/models#concurrency-and-priority>,
/// read 2026-12-24. For accounts that pay as they go, another page says 3
/// (<https://elevenlabs.io/docs/overview/administration/pay-as-you-go>), so
/// that is what holds.
const JOBS_AT_ONCE: u32 = 3;

/// How long a sound effect may take. ElevenLabs says nothing of it. Giving up
/// on one that is still made pays for nothing, so it is long.
const PATIENCE: Duration = Duration::from_secs(300);

/// The most of ElevenLabs' words that are passed on.
const LONGEST_MESSAGE: usize = 500;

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

/// The adapter.
pub(crate) struct ElevenLabs {
    http: Http,
    keys: Arc<dyn KeyReader>,
    /// Tells the Jobs of this instance from those of any other.
    instance: u64,
    next_job: AtomicU64,
}

/// What a [`JobHandle`] keeps beside the Job's id.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    instance: u64,
}

impl ElevenLabs {
    pub fn new(http: Http, keys: Arc<dyn KeyReader>) -> ElevenLabs {
        ElevenLabs {
            http,
            keys,
            // A new `RandomState` has new random keys.
            instance: RandomState::new().hash_one(()),
            next_job: AtomicU64::new(1),
        }
    }

    /// Has the sound of `request` made, and saves it in `workspace`.
    async fn submit_job(
        &self,
        endpoint: &EndpointDescriptor,
        request: &JobRequest,
        workspace: &JobWorkspace,
    ) -> Result<JobHandle, ProviderError> {
        if endpoint.id != self::endpoint().id {
            return Err(ProviderError::UnknownEndpoint {
                endpoint: endpoint.id.clone(),
            });
        }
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
        let no_key = |reason| ProviderError::Failed(JobFailure::new(FailureKind::BadKey, reason));
        let key = read_key(&self.keys, &self.id())
            .await
            .map_err(|error| {
                no_key(format!(
                    "the ElevenLabs Provider Key can't be read: {error}"
                ))
            })?
            .ok_or_else(|| no_key("no ElevenLabs Provider Key is set".to_owned()))?;
        // How long it asks to be left alone is about every Job there, so the
        // Job layer hears of it at once.
        let call = Call::new(Method::POST, URL)
            .map_err(not_made)?
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .body(body.to_string().into_bytes())
            .key(KEY, key)
            .timeout(PATIENCE)
            .busy_is_final();
        if workspace.cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        workspace.phases.enter(JobPhase::Running);
        let sound = self.http.send(&call).await.map_err(|error| {
            if let HttpError::Refused(refusal) = &error
                && refusal.status == 429
                && let Some(wait) = refusal.retry_after
            {
                workspace.phases.asked_to_wait(wait);
            }
            not_made(error)
        })?;
        workspace.phases.enter(JobPhase::Saving);
        let number = self.next_job.fetch_add(1, Ordering::Relaxed);
        let id = JobId(format!("{:016x}-{number}", self.instance));
        let file = workspace.dir.join(file_name(&id));
        tokio::fs::write(&file, sound.body).await.map_err(|error| {
            // Any other error would say that nothing was billed.
            ProviderError::Unanswered {
                reason: format!("ElevenLabs made the sound, but it can't be saved: {error}"),
            }
        })?;
        let state = State {
            instance: self.instance,
        };
        Ok(JobHandle::new(id, state))
    }

    /// Whether `job` is one this instance ran.
    fn check(&self, job: &JobHandle) -> Result<(), ProviderError> {
        match job.state() {
            Some(State { instance }) if instance == self.instance => Ok(()),
            _ => Err(unknown(job)),
        }
    }
}

fn unknown(job: &JobHandle) -> ProviderError {
    ProviderError::UnknownJob {
        job: job.id.clone(),
    }
}

fn file_name(job: &JobId) -> String {
    format!("{job}.mp3")
}

impl Provider for ElevenLabs {
    fn id(&self) -> ProviderId {
        ProviderId(ELEVENLABS.to_owned())
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        vec![endpoint()]
    }

    fn can_resume(&self) -> bool {
        false
    }

    fn jobs_at_once(&self) -> Option<u32> {
        Some(JOBS_AT_ONCE)
    }

    fn submit<'a>(
        &'a self,
        endpoint: &'a EndpointDescriptor,
        request: &'a JobRequest,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobHandle, ProviderError>> {
        Box::pin(self.submit_job(endpoint, request, workspace))
    }

    /// A Job there is a handle of has been made.
    fn poll<'a>(
        &'a self,
        job: &'a JobHandle,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobStatus, ProviderError>> {
        Box::pin(async move {
            self.check(job)?;
            let file = workspace.dir.join(file_name(&job.id));
            Ok(JobStatus::Succeeded {
                outputs: vec![JobOutput::File(file)],
            })
        })
    }

    fn cancel<'a>(
        &'a self,
        job: &'a JobHandle,
    ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>> {
        Box::pin(async move { self.check(job).map(|()| CancelOutcome::NotHonoured) })
    }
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
fn endpoint() -> EndpointDescriptor {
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
            "elevenlabs/text-to-sound-v3",
            ELEVENLABS,
            "elevenlabs-text-to-sound-v3",
            // ElevenLabs names no finer version, so this is the day it was
            // looked at.
            "2026-12-24",
            &[Capability::TextToSoundEffect],
        )
    }
}

/// What it means that the call failed with `error`. Only where ElevenLabs
/// certainly made nothing may this be anything but
/// [`ProviderError::Unanswered`]: the Job layer sends some of the others
/// again, and a sound made twice is paid for twice.
fn not_made(error: HttpError) -> ProviderError {
    match error {
        HttpError::Refused(refusal) => refused(&refusal),
        // It never left this machine.
        HttpError::Unreachable { .. } => {
            ProviderError::Failed(JobFailure::new(FailureKind::Unavailable, error.to_string()))
        }
        _ => ProviderError::Unanswered {
            reason: error.to_string(),
        },
    }
}

/// What a refusal means, by its status and the codes of
/// <https://elevenlabs.io/docs/eleven-api/resources/errors> and
/// <https://elevenlabs.io/docs/help-center/technical/api-error-code-400-or-401>,
/// read 2026-12-24.
///
/// None of them is for a prompt whose content ElevenLabs won't make. Such a
/// one ends as whatever its status says, with ElevenLabs' words.
fn refused(refusal: &Refusal) -> ProviderError {
    use FailureKind::{BadKey, InvalidRequest, NoCredit, Overloaded, Unavailable};

    let detail = Detail::of(refusal);
    let status = refusal.status;
    let code = detail.code();
    let (kind, ours) = match (status, code) {
        (400..=403, Some("quota_exceeded" | "insufficient_credits")) | (402, _) => {
            (Some(NoCredit), "the ElevenLabs account has too few credits")
        }
        (403, Some("feature_not_available" | "subscription_required" | "model_access_denied")) => (
            Some(NoCredit),
            "the ElevenLabs account's plan doesn't include this",
        ),
        (401 | 403, Some("missing_permissions" | "insufficient_permissions")) => (
            Some(BadKey),
            "the ElevenLabs Provider Key lacks the permission for sound effects",
        ),
        // A good key, but nothing will be made with it for now.
        (400 | 401, Some("detected_unusual_activity")) => {
            (None, "ElevenLabs has suspended the account's use")
        }
        (400, _) if detail.is_explicitly_about_the_key() => {
            (Some(BadKey), "ElevenLabs doesn't accept the Provider Key")
        }
        (401, _) => (Some(BadKey), "ElevenLabs doesn't accept the Provider Key"),
        (403, _) => (
            Some(BadKey),
            "ElevenLabs doesn't allow this with the Provider Key",
        ),
        (400 | 413 | 422, _) => (Some(InvalidRequest), "ElevenLabs can't take this request"),
        (404, _) => (Some(Unavailable), "ElevenLabs doesn't have this Model"),
        // It goes by the day, so asking again soon is no use.
        (429, Some("daily_generation_limit_reached")) => (
            Some(NoCredit),
            "the ElevenLabs account made all it may in a day",
        ),
        (429, _) => (Some(Overloaded), "ElevenLabs takes no more for now"),
        (503, Some("maintenance")) => (Some(Unavailable), "ElevenLabs is under maintenance"),
        // Nothing says that these come before the sound is made and billed.
        _ => {
            return ProviderError::Unanswered {
                reason: detail.words("ElevenLabs had trouble of its own", status),
            };
        }
    };
    ProviderError::Failed(JobFailure {
        kind,
        reason: detail.words(ours, status),
    })
}

impl Detail {
    /// `ours`, and then ElevenLabs' own words, or at least its code.
    fn words(&self, ours: &str, status: u16) -> String {
        let code = self.code();
        match (&self.message, code) {
            (Some(message), _) => {
                let mut said: String = message.chars().take(LONGEST_MESSAGE).collect();
                if said.len() < message.len() {
                    said.push('…');
                }
                format!("{ours}. It says: {said}")
            }
            (None, Some(code)) if is_plain(code) => format!("{ours} ({code})"),
            (None, _) => format!("{ours} (status {status})"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(status: u16, body: &str) -> ProviderError {
        refused(&Refusal {
            host: "api.elevenlabs.io".to_owned(),
            status,
            retry_after: None,
            headers: reqwest::header::HeaderMap::new(),
            body: body.to_owned(),
        })
    }

    fn coded(status: u16, code: &str) -> ProviderError {
        refusal(status, &json!({ "detail": { "code": code } }).to_string())
    }

    #[test]
    fn a_refusal_is_of_the_kind_its_code_says() {
        use FailureKind::*;
        for (status, code, kind) in [
            (400, "invalid_api_key", Some(BadKey)),
            (401, "invalid_api_key", Some(BadKey)),
            (401, "missing_permissions", Some(BadKey)),
            (401, "quota_exceeded", Some(NoCredit)),
            (400, "quota_exceeded", Some(NoCredit)),
            (401, "detected_unusual_activity", None),
            (402, "insufficient_credits", Some(NoCredit)),
            (403, "forbidden", Some(BadKey)),
            (403, "subscription_required", Some(NoCredit)),
            (400, "text_too_long", Some(InvalidRequest)),
            (404, "model_not_found", Some(Unavailable)),
            (429, "system_busy", Some(Overloaded)),
            (429, "daily_generation_limit_reached", Some(NoCredit)),
            (503, "maintenance", Some(Unavailable)),
        ] {
            // What older errors have in place of the code.
            let old = json!({ "detail": { "status": code } }).to_string();
            for error in [coded(status, code), refusal(status, &old)] {
                let ProviderError::Failed(failure) = error else {
                    panic!("{status} {code}: {error:?}");
                };
                assert_eq!(failure.kind, kind, "{status} {code}");
                assert!(failure.reason.contains(code), "{failure}");
            }
        }
    }

    /// Core sends what is unavailable or overloaded again, so neither may be
    /// said of a sound that ElevenLabs may have made.
    #[test]
    fn trouble_that_may_come_after_the_sound_was_made_is_no_answer() {
        for (status, code) in [
            (409, "already_running"),
            (500, "internal_error"),
            (502, ""),
            (503, "service_unavailable"),
            (503, ""),
            (504, ""),
        ] {
            let error = coded(status, code);
            assert!(
                matches!(error, ProviderError::Unanswered { .. }),
                "{status} {code}: {error:?}"
            );
        }
    }

    #[test]
    fn a_missing_permission_behind_unauthorized_names_the_permission() {
        let error = refusal(
            401,
            r#"{"detail":{"type":"authentication_error","code":"unauthorized","message":"Missing permission.","status":"missing_permissions"}}"#,
        );
        let ProviderError::Failed(failure) = error else {
            panic!("expected Failed, got {error:?}");
        };
        assert_eq!(failure.kind, Some(FailureKind::BadKey));
        assert!(
            failure
                .reason
                .contains("lacks the permission for sound effects"),
            "{failure}"
        );
    }

    #[test]
    fn a_refusal_says_what_elevenlabs_says_in_all_its_forms() {
        for (body, said) in [
            (r#"{"detail":{"message":"Too long."}}"#, "Too long."),
            (r#"{"detail":"Too long."}"#, "Too long."),
            (
                r#"{"detail":[{"loc":["body"],"msg":"Too long","type":"x"},{"msg":"Too loud"}]}"#,
                "Too long; Too loud",
            ),
            ("Bad gateway", "status 422"),
        ] {
            let why = refusal(422, body).to_string();
            assert!(why.contains(said), "{why}");
        }
        let endless = json!({ "detail": "x".repeat(9_000) }).to_string();
        assert!(refusal(422, &endless).to_string().len() < 1_000);
    }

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
