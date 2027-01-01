//! The test Provider's accounts, and the clones in them. What the Provider Key
//! says decides which account it is for and what may be done there, so a test
//! changes accounts by setting another key.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use studio_core::{
    AccountError, AccountHash, CloneState, FailureKind, JobFailure, JobId, JobOutput, KeyReader,
    MadeClone, ProviderFuture, ProviderId, ProviderVoice, VoiceCloner,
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

/// Whose a clone is.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Holder {
    account: AccountHash,
    /// Whether the clones of the account have to be verified.
    needs_proof: bool,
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

    /// The clone that the Job `id` makes in `of`: another one for every Job.
    pub(super) fn made_by(id: &JobId, of: &Holder) -> JobOutput {
        JobOutput::Clone(MadeClone {
            voice_id: format!("clone-{id}"),
            account: of.account,
            verified: !of.needs_proof,
        })
    }

    /// Whose account the key is for right now.
    pub(super) async fn holder(&self) -> Result<Holder, AccountError> {
        let key = self.key().await;
        let key = key.map_err(|reason| AccountError::Unanswered { reason })?;
        if key.starts_with(BLIND_KEY) {
            return Err(AccountError::NotAllowed {
                permission: ACCOUNT_PERMISSION.to_owned(),
            });
        }
        if key.starts_with(UNREACHABLE_KEY) {
            return Err(AccountError::Unanswered {
                reason: "it can't be reached".to_owned(),
            });
        }
        let owner = key.strip_prefix(UNVERIFIED_KEY);
        let id = account_of_key(owner.unwrap_or(&key));
        Ok(Holder {
            account: AccountHash::of(&ProviderId(PROVIDER.to_owned()), &id),
            needs_proof: owner.is_some(),
        })
    }

    /// [`Clones::holder`], if the key is for `account`.
    async fn holder_of(&self, account: AccountHash) -> Result<Holder, JobFailure> {
        let holder = self.holder().await;
        let holder = holder.map_err(|why| JobFailure::other(why.to_string()))?;
        match holder.account == account {
            true => Ok(holder),
            false => Err(JobFailure::new(
                FailureKind::BadKey,
                "the key is for another account",
            )),
        }
    }

    /// Whether `voice_id` is a clone that was removed.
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
    fn account(&self) -> ProviderFuture<'_, Result<AccountHash, AccountError>> {
        Box::pin(async move { Ok(self.holder().await?.account) })
    }

    fn state<'a>(
        &'a self,
        voice: &'a ProviderVoice,
        account: AccountHash,
    ) -> ProviderFuture<'a, Result<CloneState, AccountError>> {
        Box::pin(async move {
            let holder = self.holder_of(account).await;
            let holder = holder.map_err(|why| AccountError::Unanswered { reason: why.reason })?;
            if self.is_removed(&voice.voice_id) {
                return Ok(CloneState::Gone);
            }
            let is_new = lock(&self.asked_about).insert(voice.voice_id.clone());
            Ok(match holder.needs_proof && is_new {
                true => CloneState::Unverified,
                false => CloneState::Ready,
            })
        })
    }

    fn remove<'a>(
        &'a self,
        voice: &'a ProviderVoice,
        account: AccountHash,
    ) -> ProviderFuture<'a, Result<(), JobFailure>> {
        Box::pin(async move {
            self.holder_of(account).await?;
            lock(&self.removed).insert(voice.voice_id.clone());
            Ok(())
        })
    }
}

fn lock(set: &Mutex<BTreeSet<String>>) -> MutexGuard<'_, BTreeSet<String>> {
    // Every update is a single insert.
    set.lock().unwrap_or_else(|e| e.into_inner())
}
