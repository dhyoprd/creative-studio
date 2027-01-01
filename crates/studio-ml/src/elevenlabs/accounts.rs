//! Which ElevenLabs account a key is for.
//!
//! It is the account of one user in one workspace. A voice is in a workspace,
//! but only who made it can use and delete it there, until they share it with
//! others: "When you create a resource, you have admin permissions on it."
//! Nobody can tell from a key whether that was done, so another's clone counts
//! as one in another account.
//! <https://elevenlabs.io/docs/api-reference/user/get> and
//! <https://elevenlabs.io/docs/overview/administration/workspaces/sharing-resources>,
//! read 2027-01-01.

use serde::Deserialize;
use studio_core::{AccountError, AccountHash, JobFailure, Provider, ProviderKey};

use super::{Detail, ElevenLabs, KEY, KEY_QUESTION, failure};
use crate::http::{Call, HttpError};

/// The permission that a key needs to read its account, as ElevenLabs calls it.
/// <https://elevenlabs.io/docs/overview/administration/workspaces/api-keys>
const PERMISSION: &str = "user_read";

/// What a key needs that permission for, in our words.
const ACTION: &str = "reading the account";

impl ElevenLabs {
    /// The account that `key` is for.
    pub(super) async fn account_of(&self, key: &ProviderKey) -> Result<AccountHash, AccountError> {
        /// The rest is the user's own, and isn't even read.
        #[derive(Deserialize)]
        struct User {
            user_id: String,
            workspace_id: String,
        }
        let unanswered = |reason: String| AccountError::Unanswered { reason };
        let call = Call::get(KEY_QUESTION.url).map_err(|error| unanswered(error.to_string()))?;
        let answer = self.http.send(&call.key(KEY, key.clone())).await;
        let answer = answer.map_err(|error| match &error {
            HttpError::Refused(refusal) if Detail::of(refusal).lacks_a_permission() => {
                AccountError::NotAllowed {
                    permission: PERMISSION.to_owned(),
                }
            }
            _ => unanswered(failure(error, ACTION).to_string()),
        })?;
        // An error of serde's may quote what it read.
        let user = serde_json::from_slice::<User>(&answer.body).ok();
        let is_named = |user: &User| {
            [&user.user_id, &user.workspace_id]
                .iter()
                .all(|id| !id.trim().is_empty())
        };
        let user = user.filter(is_named).ok_or_else(|| {
            unanswered("ElevenLabs didn't say whose key it is, and in which workspace".to_owned())
        })?;
        let id = format!("{}/{}", user.workspace_id, user.user_id);
        Ok(AccountHash::of(&self.id(), &id))
    }

    /// The key, if it is for `account`.
    pub(super) async fn key_of(&self, account: AccountHash) -> Result<ProviderKey, JobFailure> {
        let key = self.key().await?;
        match self.account_of(&key).await {
            Ok(its) if its == account => Ok(key),
            Ok(_) => Err(JobFailure::new(
                studio_core::FailureKind::BadKey,
                "the ElevenLabs Provider Key is for another account",
            )),
            Err(error) => Err(no_account(error)),
        }
    }
}

/// Why nothing can be done with an account that isn't known.
pub(super) fn no_account(error: AccountError) -> JobFailure {
    match error {
        AccountError::NotAllowed { permission } => JobFailure::new(
            studio_core::FailureKind::BadKey,
            format!(
                "the ElevenLabs Provider Key may not read which account it is for: give it the \
                 User (read) permission ({permission}) at elevenlabs.io/app/developers/api-keys"
            ),
        ),
        AccountError::Unanswered { reason } => JobFailure::new(
            studio_core::FailureKind::Unavailable,
            format!("it isn't known which ElevenLabs account the Provider Key is for: {reason}"),
        ),
    }
}
