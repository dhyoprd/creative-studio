//! The test Provider's accounts, and the clones in them. What the Provider Key
//! says decides which account it is for and what may be done there, so a test
//! changes accounts by setting another key.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use studio_core::{
    AccountError, AccountId, JobFailure, JobId, JobOutput, KeyReader, MadeClone, ProviderFuture,
    ProviderId, ProviderVoice, VoiceCloner,
};

use super::PROVIDER;
use crate::key_check::read_key;

/// How a key starts that may not read its account, for want of
/// [`ACCOUNT_PERMISSION`].
pub const BLIND_KEY: &str = "blind-";
/// How a key starts of whose account the Provider says nothing.
pub const UNREACHABLE_KEY: &str = "unreachable-";
/// How a key starts whose clones have to be verified. They are by the second
/// time that somebody asks.
pub const UNVERIFIED_KEY: &str = "unverified-";
/// What a [`BLIND_KEY`] lacks.
pub const ACCOUNT_PERMISSION: &str = "account_read";

/// The id of the account that a key is for which ends in `owner`, after what it
/// starts with.
pub fn account_of_key(owner: &str) -> String {
    format!("account-of-{owner}")
}

/// What looks after the clones in the accounts that keys are for.
pub(super) struct Clones {
    keys: Arc<dyn KeyReader>,
    /// Those that somebody asked about, which are verified from then on.
    asked_about: Mutex<BTreeSet<String>>,
    removed: Mutex<BTreeSet<String>>,
}

impl fmt::Debug for Clones {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Clones")
    }
}

impl Clones {
    pub(super) fn new(keys: Arc<dyn KeyReader>) -> Clones {
        Clones {
            keys,
            asked_about: Mutex::default(),
            removed: Mutex::default(),
        }
    }

    /// The clone that the Job `id` makes: another one for every Job.
    pub(super) fn made_by(id: &JobId, needs_proof: bool) -> JobOutput {
        JobOutput::Clone(MadeClone {
            voice_id: format!("clone-{id}"),
            verified: !needs_proof,
        })
    }

    /// Whether the clones of the account have to be verified.
    pub(super) async fn need_proof(&self) -> bool {
        let key = self.key().await;
        key.is_ok_and(|key| key.starts_with(UNVERIFIED_KEY))
    }

    /// Whether `voice_id` was a clone once.
    pub(super) fn is_removed(&self, voice_id: &str) -> bool {
        lock(&self.removed).contains(voice_id)
    }

    async fn key(&self) -> Result<String, String> {
        let key = read_key(&self.keys, &ProviderId(PROVIDER.to_owned())).await;
        let key = key.map_err(|error| error.to_string())?;
        let key = key.ok_or("there is no key")?;
        Ok(key.expose().to_owned())
    }
}

impl VoiceCloner for Clones {
    fn account(&self) -> ProviderFuture<'_, Result<AccountId, AccountError>> {
        Box::pin(async move {
            let unanswered = |reason| AccountError::Unanswered { reason };
            let key = self.key().await.map_err(unanswered)?;
            if key.starts_with(BLIND_KEY) {
                return Err(AccountError::NotAllowed {
                    permission: ACCOUNT_PERMISSION.to_owned(),
                });
            }
            if key.starts_with(UNREACHABLE_KEY) {
                return Err(unanswered("it can't be reached".to_owned()));
            }
            let owner = key.strip_prefix(UNVERIFIED_KEY).unwrap_or(&key);
            Ok(AccountId::new(account_of_key(owner)))
        })
    }

    fn is_verified<'a>(
        &'a self,
        voice: &'a ProviderVoice,
    ) -> ProviderFuture<'a, Result<bool, JobFailure>> {
        Box::pin(async move {
            let is_proven = !self.need_proof().await;
            let is_new = lock(&self.asked_about).insert(voice.voice_id.clone());
            Ok(is_proven || !is_new)
        })
    }

    fn remove<'a>(
        &'a self,
        voice: &'a ProviderVoice,
    ) -> ProviderFuture<'a, Result<(), JobFailure>> {
        Box::pin(async move {
            self.key().await.map_err(JobFailure::other)?;
            lock(&self.removed).insert(voice.voice_id.clone());
            Ok(())
        })
    }
}

fn lock(set: &Mutex<BTreeSet<String>>) -> MutexGuard<'_, BTreeSet<String>> {
    // Every update is a single insert.
    set.lock().unwrap_or_else(|e| e.into_inner())
}
