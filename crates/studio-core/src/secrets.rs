//! Provider Keys and the store that keeps them (ADR-0034). `studio-app`
//! implements the store for each platform and injects it (ADR-0018). The
//! engine gets a [`SecretStore`], which has no way to read a key; only the
//! Provider adapters get the [`KeyReader`].

use std::fmt;
use std::hash::{BuildHasher, RandomState};
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::job_slots::JobLimit;
use crate::providers::{ProviderFuture, ProviderId};

/// A user's secret credential for their own account with a Provider.
///
/// It is write-only: a client sends one, and nothing hands it back. Its
/// `Debug` form hides it, and it can't be displayed or serialized:
///
/// ```compile_fail,E0277
/// let key = studio_core::ProviderKey::parse("not-a-real-key").unwrap();
/// println!("{key}");
/// ```
///
/// ```compile_fail,E0277
/// let key = studio_core::ProviderKey::parse("not-a-real-key").unwrap();
/// serde_json::to_string(&key);
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct ProviderKey(String);

impl ProviderKey {
    /// The longest key every platform's store can hold. Windows Credential
    /// Manager's limit, 1280 characters, is the lowest.
    pub const MAX_LEN: usize = 1024;

    /// The key in `text`, without the whitespace a paste may have around it.
    /// A key goes into an HTTP header, so it must be visible ASCII.
    pub fn parse(text: &str) -> Result<ProviderKey, InvalidProviderKey> {
        let key = text.trim();
        let fits = (1..=Self::MAX_LEN).contains(&key.len());
        if fits && key.bytes().all(|byte| byte.is_ascii_graphic()) {
            Ok(ProviderKey(key.to_owned()))
        } else {
            Err(InvalidProviderKey)
        }
    }

    /// The key itself, to put into a request to its Provider or into a
    /// store. It must never reach a log, an error or a client.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ProviderKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProviderKey(..)")
    }
}

/// The text is no Provider Key. It doesn't say what the text was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "a Provider Key is 1 to {} visible ASCII characters, with no spaces",
    ProviderKey::MAX_LEN
)]
pub struct InvalidProviderKey;

impl<'de> Deserialize<'de> for ProviderKey {
    /// Its errors never quote what was sent instead of a key.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)
            .ok()
            .and_then(|text| ProviderKey::parse(&text).ok())
            .ok_or_else(|| serde::de::Error::custom(InvalidProviderKey))
    }
}

impl JsonSchema for ProviderKey {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ProviderKey".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "A user's secret credential for their own account with a Provider. \
                            It is only ever sent to the engine, which never sends one back.",
            "type": "string",
            "writeOnly": true,
            "minLength": 1,
            "maxLength": ProviderKey::MAX_LEN
        })
    }
}

/// Where the engine finds a Provider Key it has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum KeySource {
    /// The operating system's credential store, for this user.
    CredentialStore,
    /// An environment variable of the engine's process. A client can't
    /// change it.
    Environment { variable: String },
    /// A file on the engine's machine that only its user can read.
    File { path: PathBuf },
    /// The engine's memory, until it stops: only in tests and demos.
    Memory,
}

/// Whether the engine has a Provider's key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum KeyStatus {
    /// The Provider takes no key.
    NotNeeded,
    /// The Provider takes a key and none is set.
    Missing,
    /// A key is set.
    Set {
        source: KeySource,
        /// What the last check of this key found, if it was checked since the
        /// engine started. It goes when the key changes. A key changed behind
        /// the engine's back is only noticed if its store can tell: a
        /// headless engine's file can, an operating system's store can't.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_check: Option<KeyCheck>,
    },
    /// The store can't say, for `reason`.
    Unavailable { reason: String },
}

/// What a check of a Provider Key found: how the Provider answered a call
/// that costs nothing. Only [`KeyCheck::Rejected`] says that the key is bad.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum KeyCheck {
    /// The Provider accepts the key. That says nothing of the account's
    /// credit, or of which Models the key may use.
    Works,
    /// The Provider doesn't accept the key: it is mistyped, revoked or
    /// expired.
    Rejected,
    /// The Provider knows the key but refused it this call, for `reason`. A
    /// key limited to some uses can fail the check and still generate.
    Restricted { reason: String },
    /// The Provider could not be reached, for `reason`. That says nothing
    /// about the key.
    NoConnection { reason: String },
    /// The Provider was reached, but its answer says nothing about the key,
    /// for `reason`: it is too busy, say.
    Undecided { reason: String },
}

/// A Provider as clients see it: which one, whether its key is set, and how
/// many Jobs it is given at once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProviderStatus {
    pub provider: ProviderId,
    /// The Provider's name, to show.
    pub name: String,
    pub key: KeyStatus,
    /// How many of its Jobs run at once. Without it there is no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_limit: Option<JobLimit>,
}

/// Why a store could not do as asked. No reason ever holds a key.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SecretError {
    /// The store can't be used. `reason` says what to do about it.
    #[error("{reason}")]
    Unavailable { reason: String },
    /// An environment variable holds this Provider's key and wins over what
    /// the store would keep, so changing that would do nothing.
    #[error("the environment variable {variable} holds this Provider's key")]
    Overridden { variable: String },
}

/// Keeps the user's Provider Keys, one for each Provider, outside every
/// project. It can say whether it has a key, but not read one back. Its calls
/// block, and an operating system's store may ask the user to unlock it.
pub trait SecretStore: Send + Sync {
    /// Keeps `key` as `provider`'s, in place of any earlier one.
    fn set(&self, provider: &ProviderId, key: &ProviderKey) -> Result<(), SecretError>;
    /// Forgets `provider`'s key, if there is one.
    fn clear(&self, provider: &ProviderId) -> Result<(), SecretError>;
    /// Where `provider`'s key is, if there is one.
    fn has(&self, provider: &ProviderId) -> Result<Option<KeySource>, SecretError>;
    /// Whether [`SecretStore::has`] is quick and never asks the user for
    /// anything, so that the engine may call it at every compile and hears
    /// of a key that was changed other than through this store. Otherwise it
    /// asks once and remembers the answer until a Run starts, the key changes
    /// through this store, or a client checks it or lists the Providers.
    fn answers_at_once(&self) -> bool {
        false
    }
    /// A mark of the key `provider` has now, if the store can make one
    /// without asking the user for anything. By it the engine notices a key
    /// that was changed other than through this store.
    fn mark(&self, provider: &ProviderId) -> Option<KeyMark> {
        let _ = provider;
        None
    }
}

/// Tells one key from another without telling anything about either. It
/// never leaves the engine's memory.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct KeyMark(u64);

impl KeyMark {
    /// The mark of `key` under `secret`, which the store draws at random when
    /// it is made. Marks under different secrets can't be compared.
    pub fn new(key: &ProviderKey, secret: &RandomState) -> KeyMark {
        KeyMark(secret.hash_one(key.expose()))
    }
}

impl fmt::Debug for KeyMark {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeyMark(..)")
    }
}

/// Reads the keys a [`SecretStore`] keeps. The composition root hands it to
/// the Provider adapters alone. They read a key only when they make a call, so
/// a new one takes effect at once. Reading blocks, so an async adapter does it
/// on its runtime's blocking pool.
pub trait KeyReader: Send + Sync {
    /// `provider`'s key, if there is one.
    fn read(&self, provider: &ProviderId) -> Result<Option<ProviderKey>, SecretError>;
}

/// Asks Providers whether they accept the user's keys: `studio-ml`'s, which
/// reads each key through a [`KeyReader`].
pub trait KeyChecker: Send + Sync {
    /// Asks `provider` whether it accepts the user's key, with a call that
    /// costs nothing. `None` if there is no key to ask about. The Job layer
    /// drives it, and it gives up by itself within half a minute.
    fn check<'a>(
        &'a self,
        provider: &'a ProviderId,
    ) -> ProviderFuture<'a, Result<Option<KeyCheck>, SecretError>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_visible_ascii_without_the_whitespace_around_it() {
        let pasted = ProviderKey::parse("  not-a-real-key:42\r\n").unwrap();

        assert_eq!(pasted.expose(), "not-a-real-key:42");
        for refused in ["", " \n", "two words", "line\nbreak", "clé"] {
            assert_eq!(ProviderKey::parse(refused), Err(InvalidProviderKey));
        }
        assert!(ProviderKey::parse(&"k".repeat(1024)).is_ok());
        assert!(ProviderKey::parse(&"k".repeat(1025)).is_err());
    }

    #[test]
    fn a_keys_debug_form_hides_it() {
        let key = ProviderKey::parse("not-a-real-key").unwrap();

        assert_eq!(format!("{key:?}"), "ProviderKey(..)");
    }

    #[test]
    fn a_value_that_is_no_key_is_refused_without_quoting_it() {
        for sent in [
            serde_json::json!("not a real key"),
            serde_json::json!(8675309),
            serde_json::json!(["not-a-real-key"]),
        ] {
            let error = serde_json::from_value::<ProviderKey>(sent).unwrap_err();
            assert_eq!(error.to_string(), InvalidProviderKey.to_string());
        }
    }
}
