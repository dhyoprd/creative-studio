//! fal's queue: submitting a request to a Model, asking how it stands,
//! getting its result and cancelling it, and what each refusal means. It
//! knows nothing of any one Model.
//!
//! <https://fal.ai/docs/documentation/model-apis/inference/queue> and
//! <https://fal.ai/docs/api-reference/inference-api/queue/submit-path>, read
//! 2026-12-23.
//!
//! fal documents no idempotency key for a submission, so one whose answer is
//! lost is never sent again. Its queue does run a request again after a
//! failure of its own, up to 10 times. That is left on: they are attempts at
//! one request, with one result, and "server errors are never billed"
//! (<https://fal.ai/docs/documentation/model-apis/pricing>).

use reqwest::Method;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use studio_core::{CancelOutcome, FailureKind, JobFailure, JobHandle, JobId, ProviderError};

use super::client::Client;
use super::depth::Source;
use super::models::{Takes, model};
use super::unix_now;
use crate::http::{Answer, HttpError, Refusal};

const HOST: &str = "https://queue.fal.run";

/// By default fal may answer with an equivalent Model when one is down. The
/// Job, its price and its cache key are for this one.
/// <https://fal.ai/docs/documentation/model-apis/common-parameters>
const NO_FALLBACK: HeaderName = HeaderName::from_static("x-app-fal-disable-fallback");

/// The most of fal's words that are passed on.
const LONGEST_MESSAGE: usize = 500;

/// The queue, for one call or a few in a row.
pub(super) struct Queue<'a>(pub Client<'a>);

/// One request in fal's queue.
///
/// Its URLs are made from the Model and the request's id, as fal documents
/// them, and not taken from fal's answer: a handle comes back from a file,
/// and the Provider Key goes wherever these lead.
pub(super) struct Queued {
    /// The Model's id at fal.
    pub model: String,
    /// When it was submitted, in seconds since 1970, if the handle says so.
    pub submitted_at: Option<u64>,
    /// The video it makes the depth map of, if it does.
    pub source: Option<Source>,
    /// Its owner and app, without the rest of its path.
    app: String,
    id: String,
}

/// What a [`JobHandle`] keeps beside the request's id.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    /// The Model's id at fal, such as `fal-ai/z-image/turbo`.
    model: String,
    /// Seconds since 1970. What the request makes lives from then on at the
    /// earliest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    submitted_at: Option<u64>,
    /// For a depth map, what it is the map of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<Source>,
}

/// How a request stands.
pub(super) enum Standing {
    /// It waits for a runner.
    Waiting,
    Running,
    /// It is over, one way or another: only its result says which. This is
    /// the error the queue knows of, if there was one.
    Over(Option<Said>),
}

/// The answer about a request that is over.
pub(super) struct Outcome {
    pub ended: Ended,
    /// The answer's, which may say what was billed.
    pub headers: HeaderMap,
}

/// What came of a request.
pub(super) enum Ended {
    /// The Model's output, as JSON.
    Made(Vec<u8>),
    /// It isn't over after all.
    NotYet,
    Failed(JobFailure),
    Cancelled,
}

/// What fal says went wrong.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Said {
    /// The machine-readable kind, if fal gives one.
    kind: Option<String>,
    /// For people.
    message: Option<String>,
}

impl Queued {
    /// The request `handle` names, if it is one of fal's.
    pub fn of(handle: &JobHandle) -> Option<Queued> {
        let state: State = handle.state()?;
        let queued = Queued::new(&state.model, &handle.id.0)?;
        let most = match model(&state.model).map(|model| &model.takes) {
            Some(Takes::VideoToMap { frames, .. }) => Some(*frames),
            _ => None,
        };
        let is_sound = match (&state.source, most) {
            (Some(source), Some(most)) => source.is_sound(most),
            (source, most) => source.is_none() && most.is_none(),
        };
        if !is_sound {
            return None;
        }
        Some(Queued {
            submitted_at: state.submitted_at,
            source: state.source,
            ..queued
        })
    }

    fn new(model: &str, id: &str) -> Option<Queued> {
        let named = |part: &&str| {
            let mut bytes = part.bytes();
            !part.starts_with('.')
                && !part.is_empty()
                && bytes.all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        };
        let mut parts = model.split('/');
        let owner = parts.next().filter(named)?;
        let app = parts.next().filter(named)?;
        let id = Some(id).filter(named).filter(|id| id.len() <= 128)?;
        Some(Queued {
            model: model.to_owned(),
            submitted_at: None,
            source: None,
            app: format!("{owner}/{app}"),
            id: id.to_owned(),
        })
    }

    /// Where to ask about it. "These URLs use only the owner and the app, not
    /// the full model ID": with the whole path fal answers 405.
    fn url(&self, operation: &str) -> String {
        format!("{HOST}/{}/requests/{}{operation}", self.app, self.id)
    }

    fn unknown(&self) -> ProviderError {
        ProviderError::UnknownJob {
            job: JobId(self.id.clone()),
        }
    }
}

impl Queue<'_> {
    /// Submits a request for `model` to make something of `input`, once. Its
    /// handle keeps `source`, the video it is to make the depth map of.
    pub async fn submit(
        &self,
        model: &str,
        input: &Value,
        source: Option<Source>,
    ) -> Result<JobHandle, ProviderError> {
        #[derive(Deserialize)]
        struct Submitted {
            request_id: String,
        }
        let submitted_at = Some(unix_now());
        let call = self
            .0
            .call(Method::POST, &format!("{HOST}/{model}"))
            .map_err(not_submitted)?
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .header(NO_FALLBACK, HeaderValue::from_static("true"))
            .body(input.to_string().into_bytes());
        let answer = self.0.send(call).await.map_err(not_submitted)?;
        serde_json::from_slice(&answer.body)
            .ok()
            .filter(|Submitted { request_id }| Queued::new(model, request_id).is_some())
            .map(|Submitted { request_id }| {
                let state = State {
                    model: model.to_owned(),
                    submitted_at,
                    source,
                };
                JobHandle::new(JobId(request_id), state)
            })
            .ok_or_else(|| ProviderError::Unanswered {
                reason: "fal took the request, but its answer names none".to_owned(),
            })
    }

    /// Asks how `queued` stands.
    pub async fn standing(&self, queued: &Queued) -> Result<Standing, ProviderError> {
        #[derive(Deserialize)]
        struct Status {
            status: String,
            error: Option<String>,
            error_type: Option<String>,
        }
        let answer = match self.ask(Method::GET, &queued.url("/status")).await {
            Ok(answer) => answer,
            Err(error) if status(&error) == Some(404) => return Err(queued.unknown()),
            Err(error) => return Err(trouble(error)),
        };
        let unreadable = || {
            let reason = "fal's answer doesn't say how the request stands";
            ProviderError::Failed(JobFailure::other(reason))
        };
        let status: Status = serde_json::from_slice(&answer.body).map_err(|_| unreadable())?;
        match &*status.status {
            "IN_QUEUE" => Ok(Standing::Waiting),
            "IN_PROGRESS" => Ok(Standing::Running),
            "COMPLETED" => {
                let failed = status.error.is_some() || status.error_type.is_some();
                Ok(Standing::Over(failed.then_some(Said {
                    kind: status.error_type,
                    message: status.error,
                })))
            }
            _ => Err(unreadable()),
        }
    }

    /// Gets the result of `queued`, which is over, with the `error` its
    /// status gave. If the Model failed, fal answers as the Model did.
    pub async fn result(
        &self,
        queued: &Queued,
        error: Option<Said>,
    ) -> Result<Outcome, ProviderError> {
        let refused = match self.ask(Method::GET, &queued.url("")).await {
            Ok(Answer { headers, body, .. }) => {
                return Ok(Outcome {
                    ended: Ended::Made(body),
                    headers,
                });
            }
            Err(HttpError::Refused(refusal)) => refusal,
            Err(error @ (HttpError::TooLong { .. } | HttpError::Redirected { .. })) => {
                return Ok(Outcome {
                    ended: Ended::Failed(JobFailure::other(error.to_string())),
                    headers: HeaderMap::new(),
                });
            }
            Err(error) => return Err(trouble(error)),
        };
        let failed = error.is_some();
        let said = Said::of(&refused).or(error.unwrap_or_default());
        let ended = match refused.status {
            499 => Ended::Cancelled,
            _ if said.is_a_cancel() => Ended::Cancelled,
            400 if !failed && said.kind.is_none() => Ended::NotYet,
            404 if !failed => Ended::Failed(JobFailure::new(
                FailureKind::Expired,
                said.words("fal no longer has the result", 404),
            )),
            // These are about this call, whatever else they say: the Job is
            // over and paid for, and its result still there.
            401 | 403 | 429 => {
                return Err(trouble(HttpError::Refused(refused)));
            }
            500.. if !failed && said.kind.is_none() => {
                return Err(trouble(HttpError::Refused(refused)));
            }
            status => Ended::Failed(failure(&said, status)),
        };
        Ok(Outcome {
            ended,
            headers: refused.headers,
        })
    }

    /// Asks for `queued` to be stopped.
    ///
    /// fal says `OK` once the request is out of the queue, never to run. For
    /// one that is running it only passes the wish on, and "the request can
    /// still complete".
    /// <https://fal.ai/docs/api-reference/inference-api/queue/cancel>
    pub async fn cancel(&self, queued: &Queued) -> Result<CancelOutcome, ProviderError> {
        #[derive(Deserialize)]
        struct Cancelled {
            status: String,
        }
        let answer = match self.ask(Method::PUT, &queued.url("/cancel")).await {
            Ok(answer) => answer,
            // It is over already.
            Err(error) if status(&error) == Some(400) => return Ok(CancelOutcome::NotHonoured),
            Err(error) if status(&error) == Some(404) => return Err(queued.unknown()),
            Err(error) => return Err(trouble(error)),
        };
        let out = serde_json::from_slice(&answer.body)
            .is_ok_and(|Cancelled { status }| answer.status == 200 && status == "OK");
        Ok(match out {
            true => CancelOutcome::Honoured,
            false => CancelOutcome::NotHonoured,
        })
    }

    async fn ask(&self, method: Method, url: &str) -> Result<Answer, HttpError> {
        self.0.send(self.0.call(method, url)?).await
    }
}

impl Said {
    /// What the body of `refusal` says, in any of the forms fal documents:
    /// `{"detail": "...", "type": "..."}`, `{"detail": "...", "error_type":
    /// "..."}`, `{"detail": [{"loc": [...], "msg": "...", "type": "..."}]}`
    /// and `{"error": "..."}`.
    /// <https://fal.ai/docs/api-reference/inference-api/index#errors>
    fn of(refusal: &Refusal) -> Said {
        let Ok(body) = serde_json::from_str::<Value>(&refusal.body) else {
            return Said::default();
        };
        let text = |value: &Value| value.as_str().map(str::to_owned);
        if let Some(errors) = body["detail"].as_array() {
            let messages: Vec<String> = errors.iter().filter_map(model_error).collect();
            return Said {
                kind: errors.first().and_then(|error| text(&error["type"])),
                message: (!messages.is_empty()).then(|| messages.join("; ")),
            };
        }
        Said {
            kind: text(&body["error_type"]).or_else(|| text(&body["type"])),
            message: text(&body["detail"]).or_else(|| text(&body["error"])),
        }
    }

    /// This, with what it lacks from `other`.
    fn or(self, other: Said) -> Said {
        Said {
            kind: self.kind.or(other.kind),
            message: self.message.or(other.message),
        }
    }

    /// Whether what ended the request is that somebody cancelled it.
    /// <https://fal.ai/docs/documentation/model-apis/request-errors>
    fn is_a_cancel(&self) -> bool {
        matches!(
            self.kind.as_deref(),
            Some("client_cancelled" | "client_disconnected")
        )
    }

    /// `ours`, and then fal's own words, without any link in them: it may be
    /// to the user's media, for whoever has it to open.
    fn words(&self, ours: &str, status: u16) -> String {
        match &self.message {
            Some(message) => {
                let message = without_links(message);
                let mut said: String = message.chars().take(LONGEST_MESSAGE).collect();
                if said.len() < message.len() {
                    said.push('…');
                }
                format!("{ours}. It says: {said}")
            }
            None => format!("{ours} (status {status})"),
        }
    }
}

/// `text` with something else in place of each URL and each address on fal's
/// file servers.
fn without_links(text: &str) -> String {
    let ends = |c: char| c.is_whitespace() || "\"'`<>()[]{},".contains(c);
    text.split_inclusive(ends)
        .map(|piece| {
            let word = piece.trim_end_matches(ends);
            match word.contains("://") || word.contains("fal.media") {
                true => format!("[link]{}", &piece[word.len()..]),
                false => piece.to_owned(),
            }
        })
        .collect()
}

/// One of a Model's errors in a line: what it is about, unless that is the
/// whole input, and what is wrong.
fn model_error(error: &Value) -> Option<String> {
    let message = error["msg"].as_str()?;
    let place: Vec<String> = error["loc"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| *part != "body")
        .map(|part| match part {
            Value::String(name) => name.clone(),
            other => other.to_string(),
        })
        .collect();
    Some(match place.is_empty() {
        true => message.to_owned(),
        false => format!("{}: {message}", place.join(".")),
    })
}

/// Why a request that ended with `status` has no output. The kinds are those
/// of <https://fal.ai/docs/documentation/model-apis/errors> and
/// <https://fal.ai/docs/documentation/model-apis/request-errors>.
fn failure(said: &Said, status: u16) -> JobFailure {
    let kind = match said.kind.as_deref() {
        Some("content_policy_violation") => Some(FailureKind::RefusedContent),
        // "The generation completed successfully but the model did not
        // produce any media", which may have any reason.
        Some("no_media_generated") => None,
        Some(
            "request_timeout"
            | "startup_timeout"
            | "runner_scheduling_failure"
            | "runner_connection_timeout"
            | "runner_disconnected"
            | "runner_connection_refused"
            | "runner_connection_error"
            | "runner_incomplete_response"
            | "runner_server_error"
            | "internal_error"
            | "internal_server_error"
            | "generation_timeout"
            | "downstream_service_error"
            | "downstream_service_unavailable",
        ) => Some(FailureKind::Unavailable),
        // "Treat any type not listed on this page as a non-retryable 422
        // validation error."
        _ if status >= 500 => Some(FailureKind::Unavailable),
        _ => Some(FailureKind::InvalidRequest),
    };
    let ours = match kind {
        Some(FailureKind::RefusedContent) => "fal's content checker refused it",
        Some(FailureKind::InvalidRequest) => "fal can't take this input",
        Some(_) => "fal could not run it",
        None => "the Model made nothing",
    };
    JobFailure {
        kind,
        reason: said.words(ours, status),
    }
}

/// What it means that a submission failed with `error`. Only where fal
/// certainly made no request may this be anything but
/// [`ProviderError::Unanswered`]: the Job layer sends some of the others
/// again, and a request made twice is paid for twice.
fn not_submitted(error: HttpError) -> ProviderError {
    let failed = |kind, reason| ProviderError::Failed(JobFailure::new(kind, reason));
    let refusal = match error {
        HttpError::Refused(refusal) => refusal,
        // It never left this machine.
        HttpError::Unreachable { .. } => {
            return failed(FailureKind::Unavailable, error.to_string());
        }
        _ => {
            return ProviderError::Unanswered {
                reason: error.to_string(),
            };
        }
    };
    let said = Said::of(&refusal);
    let status = refusal.status;
    match status {
        400 | 413 | 422 => failed(
            FailureKind::InvalidRequest,
            said.words("fal can't take this input", status),
        ),
        401 | 403 => ProviderError::Failed(not_allowed(&said, status)),
        402 => failed(
            FailureKind::NoCredit,
            said.words("the fal account can't pay for it", status),
        ),
        404 => failed(
            FailureKind::Unavailable,
            said.words("fal doesn't have this Model", status),
        ),
        429 => failed(
            FailureKind::Overloaded,
            said.words("fal takes no more requests for now", status),
        ),
        // fal says of its 500 to send the request again, but not whether
        // the queue may already have it.
        _ => ProviderError::Unanswered {
            reason: said.words("fal had trouble of its own", status),
        },
    }
}

/// Why fal turned a call away with `status`, 401 or 403. It documents 401 for
/// a bad key, and 403 for a key without the permission or limited to other
/// Models, for a locked account and for a spending limit. The first two have
/// a kind of their own. An account is locked when its credit runs out
/// (<https://fal.ai/docs/documentation/model-apis/faq>).
fn not_allowed(said: &Said, status: u16) -> JobFailure {
    let about_the_key = matches!(
        said.kind.as_deref(),
        Some("rejected_key" | "permission_denied" | "resource_restricted")
    );
    let (kind, ours) = match (status, about_the_key) {
        (401, _) => (FailureKind::BadKey, "fal doesn't accept the Provider Key"),
        (_, true) => (
            FailureKind::BadKey,
            "the fal Provider Key doesn't allow this",
        ),
        (_, false) => (
            FailureKind::NoCredit,
            "fal doesn't allow this, most likely because the account is locked or at its \
             spending limit",
        ),
    };
    JobFailure::new(kind, said.words(ours, status))
}

/// What it means that a call about a submitted request failed with `error`,
/// which says nothing about the request itself.
pub(super) fn trouble(error: HttpError) -> ProviderError {
    let words = error.to_string();
    let failure = match &error {
        HttpError::Unreachable { .. } | HttpError::Unanswered { .. } => {
            JobFailure::new(FailureKind::Unavailable, words)
        }
        HttpError::Refused(refusal) => {
            let said = Said::of(refusal);
            match refusal.status {
                status @ (401 | 403) => not_allowed(&said, status),
                429 => JobFailure::new(FailureKind::Overloaded, said.words(&words, 429)),
                status @ 500.. => {
                    JobFailure::new(FailureKind::Unavailable, said.words(&words, status))
                }
                status => JobFailure::other(said.words(&words, status)),
            }
        }
        HttpError::Redirected { .. } | HttpError::TooLong { .. } | HttpError::NotHttps => {
            JobFailure::other(words)
        }
    };
    ProviderError::Failed(failure)
}

fn status(error: &HttpError) -> Option<u16> {
    match error {
        HttpError::Refused(refusal) => Some(refusal.status),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn handle(id: &str, state: Value) -> JobHandle {
        JobHandle::new(JobId(id.to_owned()), state)
    }

    #[test]
    fn a_request_is_asked_about_by_its_owner_and_app_alone() {
        let handle = handle("019a1b2c-3d4e", json!({ "model": "fal-ai/z-image/turbo" }));

        let queued = Queued::of(&handle).unwrap();

        assert_eq!(
            queued.url("/status"),
            "https://queue.fal.run/fal-ai/z-image/requests/019a1b2c-3d4e/status"
        );
    }

    /// The Provider Key goes where a handle leads, and anybody may have
    /// written the file it is from.
    #[test]
    fn a_handle_that_was_tampered_with_leads_nowhere() {
        let model = json!({ "model": "fal-ai/z-image/turbo" });
        for id in [
            "",
            "..",
            "a/../../b",
            "a?b",
            "a#b",
            "a b",
            "%2e%2e",
            &"a".repeat(129),
        ] {
            assert!(Queued::of(&handle(id, model.clone())).is_none(), "{id}");
        }
        for state in [
            json!(null),
            json!({}),
            json!({ "model": "fal-ai" }),
            json!({ "model": "../x" }),
            json!({ "model": "a/../x" }),
            json!({ "model": "a/b?c" }),
            json!({ "model": "@evil.example/x" }),
            json!({ "model": "a/b", "status_url": "https://evil.example" }),
        ] {
            assert!(Queued::of(&handle("a", state.clone())).is_none(), "{state}");
        }
    }

    fn refusal(status: u16, body: Value) -> Refusal {
        Refusal {
            host: "queue.fal.run".to_owned(),
            status,
            retry_after: None,
            headers: HeaderMap::new(),
            body: body.to_string(),
        }
    }

    /// Everything but the statuses fal gives instead of making a request.
    #[test]
    fn a_submission_that_may_have_got_through_is_never_called_a_failure() {
        let host = || "queue.fal.run".to_owned();
        let mut doubtful = vec![
            HttpError::Unanswered {
                host: host(),
                reason: "the connection was dropped",
            },
            HttpError::Redirected { host: host() },
            HttpError::TooLong {
                host: host(),
                limit: 1,
            },
        ];
        for status in [300, 405, 408, 409, 418, 499, 500, 502, 503, 504, 520] {
            let body = json!({ "detail": "An internal error occurred" });
            doubtful.push(HttpError::Refused(refusal(status, body)));
        }

        for error in doubtful {
            let read = not_submitted(error.clone());
            assert!(
                matches!(read, ProviderError::Unanswered { .. }),
                "{error:?}: {read:?}"
            );
        }
    }

    #[test]
    fn a_refused_submission_says_why_and_keeps_fals_words() {
        for (status, body, kind) in [
            (
                400,
                json!({ "error": "Invalid header" }),
                FailureKind::InvalidRequest,
            ),
            (
                401,
                json!({ "detail": "Invalid header" }),
                FailureKind::BadKey,
            ),
            (
                403,
                json!({ "detail": "Invalid header", "type": "resource_restricted" }),
                FailureKind::BadKey,
            ),
            (
                403,
                json!({ "detail": "Invalid header" }),
                FailureKind::NoCredit,
            ),
            (
                404,
                json!({ "detail": "Invalid header" }),
                FailureKind::Unavailable,
            ),
            (
                429,
                json!({ "error": "Invalid header" }),
                FailureKind::Overloaded,
            ),
        ] {
            let read = not_submitted(HttpError::Refused(refusal(status, body)));

            let ProviderError::Failed(failure) = read else {
                panic!("expected a failure for {status}, got {read:?}");
            };
            assert_eq!(failure.kind, Some(kind), "{status}");
            assert!(failure.reason.ends_with("It says: Invalid header"));
        }
        let read = not_submitted(HttpError::Unreachable {
            host: "queue.fal.run".to_owned(),
            reason: "it refused the connection",
        });
        assert_eq!(read.kind(), Some(FailureKind::Unavailable));
    }

    /// The errors of the two pages, as those give them.
    #[test]
    fn a_failed_request_goes_by_fals_type_and_never_by_its_words() {
        for (status, body, kind, words) in [
            (
                422,
                json!({ "detail": [{ "loc": ["body", "prompt"], "msg": "It was flagged.",
                    "type": "content_policy_violation", "url": "", "input": "a prompt" }] }),
                Some(FailureKind::RefusedContent),
                "prompt: It was flagged.",
            ),
            (
                422,
                json!({ "detail": [
                    { "loc": ["body", "width"], "msg": "Input should be a multiple of 8",
                      "type": "multiple_of", "ctx": { "multiple_of": 8 }, "input": 513 },
                    { "loc": ["body", "images", 0], "msg": "Too small", "type": "image_too_small" },
                ] }),
                Some(FailureKind::InvalidRequest),
                "width: Input should be a multiple of 8; images.0: Too small",
            ),
            (
                422,
                json!({ "detail": [{ "loc": ["body"], "msg": "Nothing came of it.",
                    "type": "no_media_generated" }] }),
                None,
                "Nothing came of it.",
            ),
            (
                504,
                json!({ "detail": [{ "loc": ["body"], "msg": "Generation timeout",
                    "type": "generation_timeout" }] }),
                Some(FailureKind::Unavailable),
                "Generation timeout",
            ),
            (
                503,
                json!({ "detail": "No runner", "error_type": "runner_scheduling_failure" }),
                Some(FailureKind::Unavailable),
                "No runner",
            ),
            (
                400,
                json!({ "detail": "content policy", "error_type": "bad_request" }),
                Some(FailureKind::InvalidRequest),
                "content policy",
            ),
        ] {
            let failure = failure(&Said::of(&refusal(status, body.clone())), status);

            assert_eq!(failure.kind, kind, "{body}");
            assert!(failure.reason.ends_with(words), "{failure}");
        }
    }

    /// fal may quote the input it was given.
    #[test]
    fn a_link_in_fals_words_is_never_passed_on() {
        for (said, passed_on) in [
            (
                "Could not load 'https://v3b.fal.media/files/b/a/image.png': timeout",
                "Could not load '[link]': timeout",
            ),
            (
                "(HTTPS://v3b.fal.media/files/b/a/image.png), v3b.fal.media/files/b/a",
                "([link]), [link]",
            ),
            (
                "Top up at fal.ai/dashboard/billing.",
                "Top up at fal.ai/dashboard/billing.",
            ),
        ] {
            assert_eq!(without_links(said), passed_on);
            let refused = refusal(422, json!({ "detail": said }));
            let words = Said::of(&refused).words("no", 422);
            assert_eq!(words, format!("no. It says: {passed_on}"));
        }
    }

    #[test]
    fn an_answer_in_no_known_form_is_not_quoted_and_a_long_one_is_cut() {
        let mut page = refusal(502, json!(null));
        page.body = "<html>Bad gateway</html>".to_owned();
        assert_eq!(Said::of(&page).words("no", 502), "no (status 502)");

        let long = refusal(400, json!({ "detail": "é".repeat(2000) }));
        let words = Said::of(&long).words("no", 400);
        assert!(words.ends_with('…'));
        assert!(words.chars().count() < 600);
    }
}
