//! fal, a cloud Provider (ADR-0004). [`queue`] speaks its queue API and
//! [`models`] has what it offers.
//!
//! What a Job has made is fal's to keep, so this holds nothing about any Job:
//! every poll and cancel goes by the handle alone, in this engine or the next.

mod models;
mod queue;

use std::sync::Arc;

use reqwest::header::HeaderMap;
use serde_json::Value;
use studio_core::{
    CancelOutcome, EndpointDescriptor, FailureKind, JobFailure, JobHandle, JobOutput, JobPhase,
    JobRequest, JobStatus, JobWorkspace, KeyCheck, KeyReader, Price, Provider, ProviderError,
    ProviderFuture, ProviderId,
};

use crate::FAL;
use crate::fetch::{FetchError, fetch};
use crate::http::{Http, KeyHeader, Refusal};
use crate::key_check::{KeyQuestion, read_key};
use queue::{Ended, Outcome, Queue, Queued, Standing};

/// How fal takes a key.
/// <https://fal.ai/docs/api-reference/platform-apis/authentication>
pub(crate) const KEY: KeyHeader = KeyHeader {
    name: "authorization",
    scheme: "Key ",
};

/// The price of one Model. fal says of this call that it takes "Required
/// permissions: none. Any authenticated caller can use this API", so a key
/// limited to some Models or uses passes too, and that it answers a request
/// without a valid key with 401. It only reads a price list; nothing is
/// generated, and generations are what fal bills.
/// <https://fal.ai/docs/platform-apis/v1/models/pricing>, read 2026-12-23.
pub(crate) const KEY_QUESTION: KeyQuestion = KeyQuestion {
    provider: FAL,
    name: "fal",
    url: "https://api.fal.ai/v1/models/pricing?endpoint_id=fal-ai/flux/dev",
    key: KEY,
    read: read_refusal,
};

/// fal documents 401 for a key that is wrong or revoked, and 403 for one that
/// "does not carry the permission the endpoint requires".
/// <https://fal.ai/docs/api-reference/platform-apis/authentication#troubleshooting>
fn read_refusal(refusal: &Refusal) -> Option<KeyCheck> {
    match refusal.status {
        401 => Some(KeyCheck::Rejected),
        403 => Some(KeyCheck::Restricted {
            reason: "fal knows this key but didn't allow it to be checked. It may still \
                     generate; see its permissions at fal.ai/dashboard/keys"
                .to_owned(),
        }),
        _ => None,
    }
}

/// The largest file taken from fal. A PNG of 4 megapixels, the most any of
/// its Models here makes, has at most 32 million bytes of pixels, at 16 bits
/// a channel.
const LARGEST_OUTPUT: u64 = 64 << 20;

/// The adapter.
pub(crate) struct Fal {
    http: Http,
    keys: Arc<dyn KeyReader>,
}

impl Fal {
    pub fn new(http: Http, keys: Arc<dyn KeyReader>) -> Fal {
        Fal { http, keys }
    }

    /// fal's queue, with the key as it is now. fal lets some Models be used
    /// without one, which is not for a Job: it would be nobody's.
    async fn queue(&self) -> Result<Queue<'_>, ProviderError> {
        let no_key = |reason| ProviderError::Failed(JobFailure::new(FailureKind::BadKey, reason));
        let key = read_key(&self.keys, &self.id())
            .await
            .map_err(|error| no_key(format!("the fal Provider Key can't be read: {error}")))?
            .ok_or_else(|| no_key("no fal Provider Key is set".to_owned()))?;
        Ok(Queue {
            http: &self.http,
            key,
        })
    }

    async fn submit_job(
        &self,
        endpoint: &EndpointDescriptor,
        request: &JobRequest,
        workspace: &JobWorkspace,
    ) -> Result<JobHandle, ProviderError> {
        let id = &endpoint.id;
        let model = models::model(&id.0).ok_or_else(|| ProviderError::UnknownEndpoint {
            endpoint: id.clone(),
        })?;
        let input = (model.input)(request)?;
        let queue = self.queue().await?;
        if workspace.cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        queue.submit(&id.0, &input).await
    }

    async fn poll_job(
        &self,
        handle: &JobHandle,
        workspace: &JobWorkspace,
    ) -> Result<JobStatus, ProviderError> {
        // fal doesn't say how far a request is.
        let running = |phase| {
            workspace.phases.enter(phase);
            Ok(JobStatus::Running { progress: 0.0 })
        };
        let queued = known(handle)?;
        let queue = self.queue().await?;
        let error = match queue.standing(&queued).await? {
            Standing::Waiting => return running(JobPhase::Queued),
            Standing::Running => return running(JobPhase::Running),
            Standing::Over(error) => error,
        };
        let Outcome { ended, headers } = queue.result(&queued, error).await?;
        let price = models::model(&queued.model).and_then(|model| (model.endpoint)().price);
        if let Some(usd) = price.and_then(|price| billed(&headers, &price)) {
            workspace.phases.charged(usd);
        }
        match ended {
            Ended::NotYet => running(JobPhase::Running),
            Ended::Failed(failure) => Ok(JobStatus::Failed(failure)),
            Ended::Cancelled => Ok(JobStatus::Cancelled),
            Ended::Made(output) => self.save(handle, &output, workspace).await,
        }
    }

    /// Fetches the file that `made`, a Model's output, names into `workspace`.
    async fn save(
        &self,
        handle: &JobHandle,
        made: &[u8],
        workspace: &JobWorkspace,
    ) -> Result<JobStatus, ProviderError> {
        let url = match output(made) {
            Ok(url) => url,
            Err(failure) => return Ok(JobStatus::Failed(failure)),
        };
        workspace.phases.enter(JobPhase::Saving);
        let file = workspace.dir.join(&handle.id.0);
        let words = |error: &FetchError| format!("the output can't be fetched: {error}");
        match fetch(&self.http, &url, &file, LARGEST_OUTPUT).await {
            Ok(()) => Ok(JobStatus::Succeeded {
                outputs: vec![JobOutput::File(file)],
            }),
            // The Job is paid for, and its output still there.
            Err(error @ FetchError::Interrupted(_)) => Err(ProviderError::Failed(JobFailure::new(
                FailureKind::Unavailable,
                words(&error),
            ))),
            Err(error @ FetchError::Disk(_)) => {
                Err(ProviderError::Failed(JobFailure::other(words(&error))))
            }
            Err(error @ FetchError::Gone(_)) => Ok(JobStatus::Failed(JobFailure::new(
                FailureKind::Expired,
                words(&error),
            ))),
            Err(error @ FetchError::Refused(_)) => {
                Ok(JobStatus::Failed(JobFailure::other(words(&error))))
            }
        }
    }
}

impl Provider for Fal {
    fn id(&self) -> ProviderId {
        ProviderId(FAL.to_owned())
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        let models = models::MODELS.iter();
        models.map(|model| (model.endpoint)()).collect()
    }

    fn can_resume(&self) -> bool {
        true
    }

    fn submit<'a>(
        &'a self,
        endpoint: &'a EndpointDescriptor,
        request: &'a JobRequest,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobHandle, ProviderError>> {
        Box::pin(self.submit_job(endpoint, request, workspace))
    }

    fn poll<'a>(
        &'a self,
        job: &'a JobHandle,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobStatus, ProviderError>> {
        Box::pin(self.poll_job(job, workspace))
    }

    fn cancel<'a>(
        &'a self,
        job: &'a JobHandle,
    ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>> {
        Box::pin(async move {
            let queued = known(job)?;
            self.queue().await?.cancel(&queued).await
        })
    }
}

/// The request in fal's queue that `handle` names.
fn known(handle: &JobHandle) -> Result<Queued, ProviderError> {
    Queued::of(handle).ok_or_else(|| ProviderError::UnknownJob {
        job: handle.id.clone(),
    })
}

/// The URL of the picture in `body`, the output of one of fal's image
/// Models, or why it is none to use.
fn output(body: &[u8]) -> Result<String, JobFailure> {
    let output: Value = serde_json::from_slice(body).unwrap_or_default();
    // "Images flagged as unsafe are returned as black images."
    if output["has_nsfw_concepts"][0] == true {
        return Err(JobFailure::new(
            FailureKind::RefusedContent,
            "fal's safety checker blacked the picture out",
        ));
    }
    let url = output["images"][0]["url"].as_str();
    url.map(str::to_owned)
        .ok_or_else(|| JobFailure::other("fal's answer names no picture"))
}

/// What a request cost in US dollars by `headers`, those of its result, at
/// `price`: "Billing units charged for this request", in the unit of the
/// Model's price. Not every Model reports them.
/// <https://fal.ai/docs/documentation/model-apis/common-parameters>, read
/// 2026-12-23.
fn billed(headers: &HeaderMap, price: &Price) -> Option<f64> {
    let units = headers.get("x-fal-billable-units")?.to_str().ok()?;
    let units: f64 = units.trim().parse().ok()?;
    Some(units * (price.amount.as_nanos() as f64 / 1e9))
}

#[cfg(test)]
mod tests {
    use reqwest::header::HeaderValue;

    use super::*;

    #[test]
    fn what_a_request_cost_is_its_billable_units_at_the_models_price() {
        let price = models::model("fal-ai/z-image/turbo")
            .and_then(|model| (model.endpoint)().price)
            .unwrap();
        let cost = |units: Option<&'static str>| {
            let units = units.map(HeaderValue::from_static);
            let name = |value| ("x-fal-billable-units".parse().unwrap(), value);
            billed(&units.map(name).into_iter().collect(), &price)
        };

        assert_eq!(cost(Some("3")), Some(0.015));
        assert_eq!(cost(Some("0")), Some(0.0));
        let part = cost(Some("0.065536")).unwrap();
        assert!((part - 0.000_327_68).abs() < 1e-12, "{part}");
        assert_eq!(cost(Some("-1")), Some(-0.005), "core judges it");
        for nothing in [None, Some(""), Some("two")] {
            assert_eq!(cost(nothing), None, "{nothing:?}");
        }
    }

    #[test]
    fn a_picture_that_was_blacked_out_is_refused_content() {
        let made = |flagged: &str| {
            let body = format!(
                r#"{{ "images": [{{ "url": "https://v3b.fal.media/files/a.png" }}],
                      "has_nsfw_concepts": {flagged} }}"#
            );
            output(body.as_bytes()).map_err(|failure| failure.kind)
        };
        let url = "https://v3b.fal.media/files/a.png".to_owned();

        assert_eq!(made("[false]"), Ok(url.clone()));
        assert_eq!(made("[]"), Ok(url));
        assert_eq!(made("[true]"), Err(Some(FailureKind::RefusedContent)));
        for body in ["", "{}", r#"{ "images": [] }"#] {
            assert!(output(body.as_bytes()).is_err(), "{body}");
        }
    }
}
