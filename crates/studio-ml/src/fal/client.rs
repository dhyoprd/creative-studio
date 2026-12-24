//! Calls to fal on behalf of one Job, with the user's Provider Key.

use reqwest::Method;
use studio_core::{PhaseSink, ProviderKey};

use super::KEY;
use crate::http::{Answer, Call, Http, HttpError};

/// How to call fal, for one call or a few in a row.
pub(super) struct Client<'a> {
    pub http: &'a Http,
    pub key: ProviderKey,
    /// Who hears how long fal asks to be left alone. Then a "not now" is
    /// theirs at once, instead of being waited out here: it is about every
    /// Job at fal, and not this call alone.
    pub phases: Option<&'a dyn PhaseSink>,
}

impl Client<'_> {
    /// A call to `url`, which has to be fal's own: it gets the key.
    pub fn call(&self, method: Method, url: &str) -> Result<Call, HttpError> {
        Ok(Call::new(method, url)?.key(KEY, self.key.clone()))
    }

    pub async fn send(&self, call: Call) -> Result<Answer, HttpError> {
        let Some(phases) = self.phases else {
            return self.http.send(&call).await;
        };
        let answer = self.http.send(&call.busy_is_final()).await;
        if let Err(HttpError::Refused(refusal)) = &answer
            && refusal.status == 429
            && let Some(wait) = refusal.retry_after
        {
            phases.asked_to_wait(wait);
        }
        answer
    }
}
