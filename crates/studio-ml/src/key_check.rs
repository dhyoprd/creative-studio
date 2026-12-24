//! Asks Providers whether they accept the user's keys. Each keyed Provider
//! declares its [`KeyQuestion`]: a call that costs nothing, and how to read a
//! refusal of it.

use std::sync::Arc;
use std::time::Duration;

use studio_core::{
    KeyCheck, KeyChecker, KeyReader, ProviderFuture, ProviderId, ProviderKey, SecretError,
};

use crate::http::{Call, Http, HttpError, KeyHeader, Refusal};

/// How long a check may take, short enough for somebody to wait for.
const TIMEOUT: Duration = Duration::from_secs(20);

/// The call that tells a good key from a bad one at one Provider.
pub(crate) struct KeyQuestion {
    pub provider: &'static str,
    /// The Provider's name, to show.
    pub name: &'static str,
    /// What to `GET`. It must need a key, and cost nothing.
    pub url: &'static str,
    pub key: KeyHeader,
    /// What a refusal says about the key: `None` if nothing.
    pub read: fn(&Refusal) -> Option<KeyCheck>,
}

/// The checker of every keyed Provider.
pub(crate) struct KeyChecks {
    pub http: Http,
    pub keys: Arc<dyn KeyReader>,
    pub questions: &'static [KeyQuestion],
}

impl KeyChecker for KeyChecks {
    fn check<'a>(
        &'a self,
        provider: &'a ProviderId,
    ) -> ProviderFuture<'a, Result<Option<KeyCheck>, SecretError>> {
        Box::pin(async move {
            let Some(question) = self.questions.iter().find(|q| q.provider == provider.0) else {
                return Ok(Some(KeyCheck::Undecided {
                    reason: format!("this build can't check a key of {}", provider.0),
                }));
            };
            match read_key(&self.keys, provider).await? {
                Some(key) => Ok(Some(question.ask(&self.http, key).await)),
                None => Ok(None),
            }
        })
    }
}

/// `provider`'s key, if there is one. Read it for each call, and not before.
pub(crate) async fn read_key(
    keys: &Arc<dyn KeyReader>,
    provider: &ProviderId,
) -> Result<Option<ProviderKey>, SecretError> {
    let (keys, id) = (keys.clone(), provider.clone());
    // Reading may ask the user to unlock their credential store.
    tokio::task::spawn_blocking(move || keys.read(&id))
        .await
        .unwrap_or_else(|_| {
            Err(SecretError::Unavailable {
                reason: "reading the Provider Key failed".to_owned(),
            })
        })
}

impl KeyQuestion {
    async fn ask(&self, http: &Http, key: ProviderKey) -> KeyCheck {
        let answer = match Call::get(self.url) {
            Ok(call) => http.send(&call.key(self.key, key).timeout(TIMEOUT)).await,
            Err(error) => Err(error),
        };
        let error = match answer {
            Ok(_) => return KeyCheck::Works,
            Err(error) => error,
        };
        match &error {
            HttpError::Unreachable { .. } | HttpError::Unanswered { .. } => {
                KeyCheck::NoConnection {
                    reason: error.to_string(),
                }
            }
            HttpError::Refused(refusal) => (self.read)(refusal).unwrap_or_else(|| {
                let reason = match refusal.status {
                    429 => format!("{} is too busy; try again in a while", self.name),
                    500.. => format!("{} has trouble of its own; try again later", self.name),
                    status => format!("{} gave an unexpected answer (status {status})", self.name),
                };
                KeyCheck::Undecided { reason }
            }),
            HttpError::Redirected { .. } | HttpError::TooLong { .. } | HttpError::NotHttps => {
                KeyCheck::Undecided {
                    reason: error.to_string(),
                }
            }
        }
    }
}
