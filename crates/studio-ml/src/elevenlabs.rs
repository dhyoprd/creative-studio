//! ElevenLabs, a cloud Provider (ADR-0004).
//!
//! ElevenLabs has no queue for any of this: the answer to the request is what
//! was asked for. So a submission makes the whole call, and the
//! Job runs inside this process. That way everything that can go wrong is an
//! answer to the submission, where [`ProviderError::Unanswered`] can say that
//! nobody knows whether it was made. What an earlier process asked for
//! is lost with it.

mod accounts;
mod alignment;
mod cloning;
mod forced_alignment;
mod music;
mod sound_effects;
mod speech;
mod voices;

use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use reqwest::Method;
use reqwest::header::{CONTENT_TYPE, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use studio_core::{
    CancelOutcome, EndpointDescriptor, FailureKind, JobFailure, JobHandle, JobId, JobInput,
    JobOutput, JobPhase, JobRequest, JobStatus, JobWorkspace, KeyCheck, KeyReader, MadeClone,
    Provider, ProviderError, ProviderFuture, ProviderId, ProviderKey, VoiceCloner, VoiceDirectory,
    Word,
};

use crate::ELEVENLABS;
use crate::http::{Answer, Call, Http, HttpError, KeyHeader, Refusal};
use crate::key_check::{KeyQuestion, read_key};

/// How ElevenLabs takes a key.
/// <https://elevenlabs.io/docs/api-reference/authentication>
pub(crate) const KEY: KeyHeader = KeyHeader {
    name: "xi-api-key",
    scheme: "",
};

/// The account the key belongs to, which only a valid key can ask for. It
/// only reads; ElevenLabs bills credits for what it generates.
///
/// A key limited to some uses needs `user_read` for it, so one that may only
/// make sound effects is refused here, and still good. No call is documented
/// that every key may make.
/// <https://elevenlabs.io/docs/api-reference/user/get>, read 2026-12-23.
pub(crate) const KEY_QUESTION: KeyQuestion = KeyQuestion {
    provider: ELEVENLABS,
    name: "ElevenLabs",
    url: "https://api.elevenlabs.io/v1/user",
    key: KEY,
    read: read_refusal,
};

/// How many Jobs run there at once: what Starter, the smallest paid plan, and
/// an account that pays as it goes may have made at once of what is counted
/// strictest. Free has one fewer, and is told to wait.
/// <https://elevenlabs.io/docs/overview/models#concurrency-and-priority>,
/// <https://elevenlabs.io/docs/overview/administration/pay-as-you-go>, read
/// 2026-12-24 and 2027-01-01.
const JOBS_AT_ONCE: u32 = 3;

/// What becomes of what the user sends: "By default, ElevenLabs retains data, in
/// accordance with the Privacy Policy, to enhance services, troubleshoot
/// issues, and ensure the security of ElevenLabs' systems."
/// <https://elevenlabs.io/docs/eleven-api/resources/zero-retention-mode>, read
/// 2027-01-01.
const MEDIA_TERMS: &str = "By default, ElevenLabs keeps what it is sent, by its Privacy Policy, \
                           to improve its services and to keep them working and secure";

/// The most of what ElevenLabs says of a failure that is passed on.
const LONGEST_MESSAGE: usize = 500;

/// The ElevenLabs adapter.
pub(crate) struct ElevenLabs {
    http: Http,
    keys: Arc<dyn KeyReader>,
    /// Tells the Jobs of this instance from those of any other.
    instance: u64,
    next_job: AtomicU64,
    /// Where the samples of voices are, by the voice's id. Some URLs are
    /// signed, so they are never told or saved.
    samples: Mutex<HashMap<String, String>>,
}

/// What a [`JobHandle`] keeps beside the Job's id.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    instance: u64,
    made: Made,
}

/// What a Job made.
#[derive(Serialize, Deserialize)]
#[serde(tag = "made", rename_all = "snake_case", deny_unknown_fields)]
enum Made {
    Sound {
        /// In the Job's workspace.
        file_name: String,
        /// When each word is spoken, if it is speech that has any.
        words: Vec<Word>,
    },
    Words {
        words: Vec<Word>,
    },
    Clone(MadeClone),
}

/// A sound of the user's to send.
struct Upload {
    file: PathBuf,
    length: u64,
    /// That of its format, with its dot, if its codec says which that is. What
    /// the user calls the file is nobody's business.
    extension: &'static str,
}

impl Upload {
    async fn of(input: &JobInput) -> Result<Upload, ProviderError> {
        let length = tokio::fs::metadata(&input.file).await;
        let length = length.map_err(|error| {
            let reason = format!("the sound can't be read: {error}");
            ProviderError::Failed(JobFailure::new(FailureKind::InvalidRequest, reason))
        })?;
        let codec = input.media.spec.sound().map(|sound| sound.codec.as_str());
        Ok(Upload {
            file: input.file.clone(),
            length: length.len(),
            extension: match codec {
                Some("mp3") => ".mp3",
                Some("flac") => ".flac",
                Some(codec) if codec.starts_with("pcm_") => ".wav",
                _ => "",
            },
        })
    }
}

impl ElevenLabs {
    pub fn new(http: Http, keys: Arc<dyn KeyReader>) -> ElevenLabs {
        ElevenLabs {
            http,
            keys,
            // A new `RandomState` has new random keys.
            instance: RandomState::new().hash_one(()),
            next_job: AtomicU64::new(1),
            samples: Mutex::default(),
        }
    }

    async fn key(&self) -> Result<ProviderKey, JobFailure> {
        let no_key = |reason| JobFailure::new(FailureKind::BadKey, reason);
        read_key(&self.keys, &self.id())
            .await
            .map_err(|error| {
                no_key(format!(
                    "the ElevenLabs Provider Key can't be read: {error}"
                ))
            })?
            .ok_or_else(|| no_key("no ElevenLabs Provider Key is set".to_owned()))
    }

    /// Sends `call` for the Job of `workspace`. If ElevenLabs asks to be left
    /// alone for a while, the Job layer hears of it at once, as that is about
    /// every Job there.
    async fn make(&self, call: &Call, workspace: &JobWorkspace) -> Result<Answer, HttpError> {
        let made = self.http.send(call).await;
        if let Err(HttpError::Refused(refusal)) = &made
            && refusal.status == 429
            && let Some(wait) = refusal.retry_after
        {
            workspace.phases.asked_to_wait(wait);
        }
        made
    }

    /// What comes of `call`, which has all of the Job of `workspace` done. What
    /// that needs a permission for is `action`, in our words.
    async fn run(
        &self,
        call: &Call,
        action: &str,
        workspace: &JobWorkspace,
    ) -> Result<Answer, ProviderError> {
        if workspace.cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        workspace.phases.enter(JobPhase::Running);
        let made = self.make(call, workspace).await;
        made.map_err(|error| not_made(error, action))
    }

    /// Has the MP3 made that `body` asks `url` for, and saves it. `call` adds
    /// how long that may take, and anything else there is to say.
    async fn make_mp3(
        &self,
        url: &'static str,
        body: &Value,
        call: impl FnOnce(Call) -> Call,
        action: &str,
        workspace: &JobWorkspace,
    ) -> Result<JobHandle, ProviderError> {
        let key = self.key().await.map_err(ProviderError::Failed)?;
        let request = Call::new(Method::POST, url)
            .map_err(|error| not_made(error, action))?
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .body(body.to_string().into_bytes())
            .key(KEY, key)
            .busy_is_final();
        let sound = self.run(&call(request), action, workspace).await?;
        let file_name = self.save(&sound.body, "mp3", workspace).await?;
        Ok(self.done(Made::Sound {
            file_name,
            words: Vec::new(),
        }))
    }

    /// Saves `sound` as a file of the type `extension`, and gives its name.
    async fn save(
        &self,
        sound: &[u8],
        extension: &str,
        workspace: &JobWorkspace,
    ) -> Result<String, ProviderError> {
        workspace.phases.enter(JobPhase::Saving);
        let file_name = format!("sound.{extension}");
        let saved = tokio::fs::write(workspace.dir.join(&file_name), sound).await;
        // Any other error would say that nothing was billed.
        saved.map_err(|error| ProviderError::Unanswered {
            reason: format!("ElevenLabs made the sound, but it can't be saved: {error}"),
        })?;
        Ok(file_name)
    }

    /// The Job that has `made` this.
    fn done(&self, made: Made) -> JobHandle {
        let number = self.next_job.fetch_add(1, Ordering::Relaxed);
        let id = JobId(format!("{:016x}-{number}", self.instance));
        let instance = self.instance;
        JobHandle::new(id, State { instance, made })
    }

    async fn submit_job(
        &self,
        endpoint: &EndpointDescriptor,
        request: &JobRequest,
        workspace: &JobWorkspace,
    ) -> Result<JobHandle, ProviderError> {
        match endpoint.id.0.as_str() {
            sound_effects::ENDPOINT => sound_effects::submit(self, request, workspace).await,
            music::ENDPOINT => music::submit(self, request, workspace).await,
            cloning::ENDPOINT => cloning::submit(self, request, workspace).await,
            forced_alignment::ENDPOINT => forced_alignment::submit(self, request, workspace).await,
            id => match speech::model(id) {
                Some(model) => speech::submit(self, model, request, workspace).await,
                None => Err(ProviderError::UnknownEndpoint {
                    endpoint: endpoint.id.clone(),
                }),
            },
        }
    }

    /// Reads the [`State`] if `job` is one this instance ran.
    fn check(&self, job: &JobHandle) -> Result<State, ProviderError> {
        match job.state::<State>() {
            Some(state) if state.instance == self.instance => Ok(state),
            _ => Err(ProviderError::UnknownJob {
                job: job.id.clone(),
            }),
        }
    }
}

impl Provider for ElevenLabs {
    fn id(&self) -> ProviderId {
        ProviderId(ELEVENLABS.to_owned())
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        let mut list = vec![
            sound_effects::endpoint(),
            music::endpoint(),
            cloning::endpoint(),
            forced_alignment::endpoint(),
        ];
        list.extend(speech::endpoints());
        list
    }

    fn can_resume(&self) -> bool {
        false
    }

    fn jobs_at_once(&self) -> Option<u32> {
        Some(JOBS_AT_ONCE)
    }

    fn cloner(&self) -> Option<&dyn VoiceCloner> {
        Some(self)
    }

    fn voice_directory(&self) -> Option<&dyn VoiceDirectory> {
        Some(self)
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
            let state = self.check(job)?;
            let outputs = match state.made {
                Made::Sound { file_name, words } => {
                    let words = (!words.is_empty()).then_some(JobOutput::Words(words));
                    let sound = JobOutput::File(workspace.dir.join(file_name));
                    [sound].into_iter().chain(words).collect()
                }
                Made::Words { words } => vec![JobOutput::Words(words)],
                Made::Clone(clone) => vec![JobOutput::Clone(clone)],
            };
            Ok(JobStatus::Succeeded { outputs })
        })
    }

    fn cancel<'a>(
        &'a self,
        job: &'a JobHandle,
    ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>> {
        Box::pin(async move { self.check(job).map(|_| CancelOutcome::NotHonoured) })
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// That an Endpoint can't do what `request` asks for.
fn not_offered(request: &JobRequest) -> ProviderError {
    ProviderError::Unsupported {
        reason: format!("it doesn't offer {}", request.capability()),
    }
}

/// Refuses an id of a voice that isn't shaped like one, before it becomes a
/// part of a URL.
fn check_voice_id(voice_id: &str) -> Result<(), JobFailure> {
    let fits = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
    if !voice_id.is_empty() && voice_id.bytes().all(fits) {
        return Ok(());
    }
    Err(JobFailure::new(
        FailureKind::InvalidRequest,
        format!("ElevenLabs has no voice with an id like {voice_id:?}"),
    ))
}

/// ElevenLabs' error body, as far as it says what was wrong. `status` is what
/// older errors have in place of `code`.
/// <https://elevenlabs.io/docs/eleven-api/resources/errors>
#[derive(Default, Deserialize)]
#[serde(default)]
struct Detail {
    r#type: Option<String>,
    code: Option<String>,
    status: Option<String>,
    /// For people.
    message: Option<String>,
    /// Whatever else there is to say, which differs by error.
    data: Value,
}

impl Detail {
    /// What the body of `refusal` says, in any of the forms ElevenLabs
    /// documents: `detail` is an object, or the list of what is wrong with a
    /// request.
    fn of(refusal: &Refusal) -> Detail {
        #[derive(Deserialize)]
        struct Body {
            detail: Value,
        }
        let detail = serde_json::from_str::<Body>(&refusal.body).map(|body| body.detail);
        match detail.unwrap_or_default() {
            Value::Array(errors) => {
                let wrong: Vec<_> = errors.iter().filter_map(|e| e["msg"].as_str()).collect();
                Detail {
                    message: (!wrong.is_empty()).then(|| wrong.join("; ")),
                    ..Detail::default()
                }
            }
            Value::String(message) => Detail {
                message: Some(message),
                ..Detail::default()
            },
            detail => serde_json::from_value(detail).unwrap_or_default(),
        }
    }

    /// The most specific error code: `status` when it says more than a
    /// generic `code` like `"unauthorized"`, otherwise `code` then `status`.
    /// ElevenLabs answers a restricted key with `code: "unauthorized"` and
    /// `status: "missing_permissions"`.
    fn code(&self) -> Option<&str> {
        match (self.code.as_deref(), self.status.as_deref()) {
            (Some("unauthorized"), Some(status)) if status != "unauthorized" => Some(status),
            (Some(code), _) => Some(code),
            (None, status) => status,
        }
    }

    fn lacks_a_permission(&self) -> bool {
        let code = self.code();
        matches!(
            code,
            Some("missing_permissions" | "insufficient_permissions")
        )
    }

    fn names_no_voice(&self) -> bool {
        matches!(
            self.code(),
            Some("voice_not_found" | "voice_does_not_exist")
        )
    }

    /// Whether this refusal is about the key itself rather than permissions,
    /// credit or the request.
    fn is_about_the_key(&self) -> bool {
        match self.code() {
            Some(
                "invalid_api_key"
                | "missing_api_key"
                | "invalid_authorization_header"
                | "unauthorized"
                | "sign_in_required",
            ) => true,
            _ if self.lacks_a_permission() => false,
            Some(_) => self.r#type.as_deref() == Some("authentication_error"),
            None => self.r#type.as_deref() != Some("authorization_error"),
        }
    }

    /// Whether this refusal explicitly says the error is about the key.
    /// ElevenLabs answers an invalid `sk_...` key with 400 in practice, both
    /// on `/v1/user` and on `/v1/sound-generation`.
    fn is_explicitly_about_the_key(&self) -> bool {
        self.is_about_the_key()
            && (self.code().is_some() || self.r#type.as_deref() == Some("authentication_error"))
    }

    /// Whether the prompt is refused for what it says, such as the name of an
    /// artist. `status` is where the documentation has this one.
    fn refuses_the_prompt(&self) -> bool {
        [&self.code, &self.status]
            .into_iter()
            .any(|code| code.as_deref() == Some("bad_prompt"))
    }

    /// The prompt that it would take in place of the one it refuses.
    /// <https://elevenlabs.io/docs/eleven-api/guides/cookbooks/music#prompts-with-copyrighted-material>
    fn suggested_prompt(&self) -> Option<&str> {
        self.data["prompt_suggestion"].as_str()
    }

    /// `ours`, and then ElevenLabs' own words, or at least its code, and the
    /// prompt that it suggests, if it does.
    fn words(&self, ours: &str, status: u16) -> String {
        let code = self.code();
        let mut words = match (&self.message, code) {
            (Some(message), _) => {
                let mut said: String = message.chars().take(LONGEST_MESSAGE).collect();
                if said.len() < message.len() {
                    said.push('…');
                }
                format!("{ours}. It says: {said}")
            }
            (None, Some(code)) if is_plain(code) => format!("{ours} ({code})"),
            (None, _) => format!("{ours} (status {status})"),
        };
        if let Some(suggested) = self.suggested_prompt() {
            // This is to be copied, so all of it is passed on.
            words.push_str(&format!(". It suggests this prompt: {suggested}"));
        }
        words
    }
}

/// What it means that a call failed with `error`. Only where ElevenLabs
/// certainly made nothing may this be anything but
/// [`ProviderError::Unanswered`]: the Job layer sends some of the others
/// again, and a sound made twice is paid for twice.
fn not_made(error: HttpError, action: &str) -> ProviderError {
    match error {
        HttpError::Refused(refusal) => refused(&refusal, action),
        // It never left this machine.
        HttpError::Unreachable { .. } => {
            ProviderError::Failed(JobFailure::new(FailureKind::Unavailable, error.to_string()))
        }
        _ => ProviderError::Unanswered {
            reason: error.to_string(),
        },
    }
}

/// Why something that isn't a Job wasn't done.
fn failure(error: HttpError, action: &str) -> JobFailure {
    match not_made(error, action) {
        ProviderError::Failed(failure) => failure,
        other => JobFailure::other(other.to_string()),
    }
}

/// What a refusal means, by its status and the codes of
/// <https://elevenlabs.io/docs/eleven-api/resources/errors> and
/// <https://elevenlabs.io/docs/help-center/technical/api-error-code-400-or-401>.
fn refused(refusal: &Refusal, action: &str) -> ProviderError {
    use FailureKind::{BadKey, InvalidRequest, NoCredit, Overloaded, RefusedContent, Unavailable};

    let detail = Detail::of(refusal);
    let status = refusal.status;
    let code = detail.code();
    let missing_perm = format!("the ElevenLabs Provider Key lacks the permission for {action}");
    let (kind, ours): (Option<FailureKind>, &str) = match (status, code) {
        (400..=403, Some("quota_exceeded" | "insufficient_credits")) | (402, _) => {
            (Some(NoCredit), "the ElevenLabs account has too few credits")
        }
        (
            403,
            Some(
                "feature_not_available"
                | "subscription_required"
                | "model_access_denied"
                | "output_format_not_allowed",
            ),
        ) => (
            Some(NoCredit),
            "the ElevenLabs account's plan doesn't include this",
        ),
        // No page lists these two, which others have been answered with:
        // <https://github.com/receptron/mulmocast-app> and
        // <https://github.com/mbhatt1/GhostLine>, read 2027-01-01.
        (400..=403, Some("can_not_use_instant_voice_cloning" | "paid_plan_required")) => (
            Some(NoCredit),
            "the ElevenLabs account's plan doesn't include this",
        ),
        (400 | 403 | 422, _) if detail.refuses_the_prompt() => {
            (Some(RefusedContent), "ElevenLabs refuses this prompt")
        }
        (401 | 403, _) if detail.lacks_a_permission() => (Some(BadKey), &missing_perm),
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
        (400 | 404, _) if detail.names_no_voice() => {
            (Some(InvalidRequest), "ElevenLabs doesn't have that voice")
        }
        (409, Some("voice_already_exists")) => (
            Some(InvalidRequest),
            "the ElevenLabs account has a voice with this name already",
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

/// The documentation gives 401 to a bad key and 403 to a key without the
/// permission. In practice a good key gets 401 too, with the status
/// `missing_permissions` or `detected_unusual_activity`
/// (<https://github.com/n8n-io/n8n/issues/17252> quotes one), and a bad
/// `sk_...` key gets 400 with `invalid_api_key`. So a 401 that names another
/// reason than the key doesn't reject it, and a 400 rejects it only when it
/// names the key.
///
/// Only a refusal that names the permission is put down to it. A 403 alone
/// isn't enough: a key used from an address it isn't allowed from gets one
/// too
/// (<https://elevenlabs.io/docs/overview/administration/workspaces/api-keys#ip-allowlisting>).
fn read_refusal(refusal: &Refusal) -> Option<KeyCheck> {
    let detail = Detail::of(refusal);
    let reason = match (refusal.status, detail.code()) {
        (400, _) if detail.is_explicitly_about_the_key() => return Some(KeyCheck::Rejected),
        (401, _) if detail.is_about_the_key() => return Some(KeyCheck::Rejected),
        (401 | 403, _) if detail.lacks_a_permission() => {
            "ElevenLabs knows this key but didn't allow it to be checked. It may still \
             generate; to check it, give it the User (read) permission at \
             elevenlabs.io/app/developers/api-keys"
                .to_owned()
        }
        (401 | 403, Some(code)) if is_plain(code) => format!(
            "ElevenLabs refused the check for another reason than a bad key: {code}. The key \
             may still generate"
        ),
        (401 | 403, _) => "ElevenLabs refused the check without a reason this app knows. The \
                           key may still generate"
            .to_owned(),
        _ => return None,
    };
    Some(KeyCheck::Restricted { reason })
}

/// Whether `code` is a short identifier like the documented ones, and so fit
/// to show. Those have no digits, and a key has some.
fn is_plain(code: &str) -> bool {
    (1..=40).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn read(status: u16, body: &str) -> Option<KeyCheck> {
        read_refusal(&Refusal {
            host: "api.elevenlabs.io".to_owned(),
            status,
            retry_after: None,
            headers: reqwest::header::HeaderMap::new(),
            body: body.to_owned(),
        })
    }

    fn refusal(status: u16, body: &str) -> ProviderError {
        refused(
            &Refusal {
                host: "api.elevenlabs.io".to_owned(),
                status,
                retry_after: None,
                headers: reqwest::header::HeaderMap::new(),
                body: body.to_owned(),
            },
            "sound effects",
        )
    }

    fn coded(status: u16, code: &str) -> ProviderError {
        refusal(status, &json!({ "detail": { "code": code } }).to_string())
    }

    #[test]
    fn a_401_rejects_the_key_unless_it_names_another_reason() {
        for bad_key in [
            r#"{"detail":{"type":"authentication_error","code":"invalid_api_key"}}"#,
            r#"{"detail":{"status":"invalid_api_key","message":"Invalid API key"}}"#,
            r#"{"detail":{"type":"authentication_error","code":"api_key_expired"}}"#,
            r#"{"detail":"Unauthorized"}"#,
            "",
        ] {
            assert_eq!(read(401, bad_key), Some(KeyCheck::Rejected), "{bad_key}");
        }
    }

    /// ElevenLabs answers an invalid `sk_...` key with 400 in practice, both
    /// on `/v1/user` and on `/v1/sound-generation`.
    #[test]
    fn a_400_rejects_the_key_only_when_it_names_the_key() {
        for bad_key in [
            r#"{"detail":{"type":"authentication_error","code":"invalid_api_key","message":"API key is invalid.","status":"invalid_api_key","param":"api_key"}}"#,
            r#"{"detail":{"status":"invalid_api_key"}}"#,
            r#"{"detail":{"type":"authentication_error"}}"#,
        ] {
            assert_eq!(read(400, bad_key), Some(KeyCheck::Rejected), "{bad_key}");
        }
        for other in [
            "",
            r#"{"detail":"Bad request"}"#,
            r#"{"detail":{"code":"quota_exceeded"}}"#,
            r#"{"detail":{"type":"authorization_error","code":"missing_permissions"}}"#,
        ] {
            assert_eq!(read(400, other), None, "{other}");
        }
    }

    /// Why the check was refused, if that doesn't reject the key.
    fn restricted(status: u16, body: &str) -> String {
        match read(status, body) {
            Some(KeyCheck::Restricted { reason }) => reason,
            other => panic!("expected Restricted for {status} {body}, got {other:?}"),
        }
    }

    #[test]
    fn a_missing_permission_is_what_the_user_is_told_to_add() {
        for (status, body) in [
            (
                401,
                r#"{"detail":{"status":"missing_permissions","message":"user_read"}}"#,
            ),
            (
                401,
                r#"{"detail":{"type":"authentication_error","code":"unauthorized","message":"The API key you used is missing the permission user_read to execute this operation.","status":"missing_permissions","request_id":"scrubbed0001"}}"#,
            ),
            (
                403,
                r#"{"detail":{"type":"authorization_error","code":"insufficient_permissions"}}"#,
            ),
        ] {
            let reason = restricted(status, body);
            assert!(
                reason.contains("give it the User (read) permission"),
                "{reason}"
            );
        }
    }

    #[test]
    fn another_reason_is_named_by_its_code_and_blames_no_permission() {
        for (status, code, body) in [
            (
                401,
                "detected_unusual_activity",
                r#"{"detail":{"status":"detected_unusual_activity","message":"Free text."}}"#,
            ),
            (
                403,
                "forbidden",
                r#"{"detail":{"type":"authorization_error","code":"forbidden","message":"Free text."}}"#,
            ),
        ] {
            let reason = restricted(status, body);
            assert!(reason.contains(code), "{reason}");
            assert!(!reason.contains("permission"), "{reason}");
            assert!(!reason.contains("Free text"), "{reason}");
        }
    }

    /// An address the key isn't allowed from gets a 403 as well.
    #[test]
    fn a_403_that_names_no_reason_blames_no_permission() {
        for body in [
            "",
            r#"{"detail":"Free text."}"#,
            r#"{"detail":{"type":"authorization_error"}}"#,
        ] {
            let reason = restricted(403, body);
            assert!(reason.contains("without a reason"), "{reason}");
            assert!(!reason.contains("permission"), "{reason}");
            assert!(!reason.contains("Free text"), "{reason}");
        }
    }

    #[test]
    fn a_code_that_is_no_plain_identifier_is_not_passed_on() {
        for code in [
            "Your address is not allowed",
            "not-a-real-key-4f1c9b",
            "sk_0f1e2d3c",
            "a_code_that_goes_on_for_longer_than_any_does",
        ] {
            let body = format!(r#"{{"detail":{{"code":"{code}"}}}}"#);
            let reason = restricted(403, &body);
            assert!(!reason.contains(code), "{reason}");
        }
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
            (403, "output_format_not_allowed", Some(NoCredit)),
            (400, "can_not_use_instant_voice_cloning", Some(NoCredit)),
            (409, "voice_already_exists", Some(InvalidRequest)),
            (400, "text_too_long", Some(InvalidRequest)),
            (404, "voice_not_found", Some(InvalidRequest)),
            (400, "voice_not_found", Some(InvalidRequest)),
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

    #[test]
    fn a_prompt_that_is_refused_comes_with_the_one_suggested() {
        let suggested = "An epic rock ballad. ".repeat(250);
        let detail = |told: Value| json!({ "detail": told }).to_string();
        let of_an_artist = json!({
            "status": "bad_prompt",
            "message": "It names an artist.",
            "data": { "prompt_suggestion": suggested },
        });
        let mut with_a_code = of_an_artist.clone();
        with_a_code["code"] = "invalid_request".into();
        for body in [detail(of_an_artist), detail(with_a_code)] {
            let ProviderError::Failed(failure) = refusal(400, &body) else {
                panic!("nothing was made");
            };
            assert_eq!(failure.kind, Some(FailureKind::RefusedContent));
            assert!(failure.reason.contains("It says: It names an artist."));
            assert!(failure.reason.ends_with(&suggested), "{failure}");
        }
        let without = detail(json!({ "status": "bad_prompt", "message": "No.", "data": {} }));
        let why = refusal(422, &without).to_string();
        assert!(!why.contains("suggests"), "{why}");
        // Nobody says what else may be there.
        for data in [json!("x"), json!(null), json!({ "prompt_suggestion": {} })] {
            let told = json!({ "status": "bad_prompt", "message": "No.", "data": data });
            let why = refusal(400, &detail(told)).to_string();
            assert!(why.ends_with("It says: No."), "{why}");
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
}
