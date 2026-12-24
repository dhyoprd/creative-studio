use std::collections::BTreeMap;
use std::ffi::OsString;
use std::hash::RandomState;
use std::io;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use studio_core::{
    InvalidProviderKey, KeyMark, KeyReader, KeySource, KeyedProvider, ProviderId, ProviderKey,
    SecretError, SecretStore,
};

use crate::private_file::{Draft, read_private};

/// A headless engine's keys: each Provider's environment variable if it is
/// set, otherwise a file only this user can read. The file is a JSON object
/// of Provider ids and keys, so an operator can write it by hand. It never
/// uses the operating system's store, which a headless session may not have.
#[derive(Debug)]
pub struct HeadlessStore {
    file: PathBuf,
    /// The variables that were set when the engine started.
    environment: BTreeMap<ProviderId, Variable>,
    /// Held while the file is read, changed and replaced.
    changing: Mutex<()>,
    /// What the marks of the file's keys are made with.
    marking: RandomState,
}

#[derive(Debug)]
struct Variable {
    name: String,
    key: Result<ProviderKey, InvalidProviderKey>,
}

/// What the file holds.
type Keys = BTreeMap<ProviderId, ProviderKey>;

impl HeadlessStore {
    /// Keeps keys in `file`, under the variables of `keyed` that
    /// `environment` has now. An empty variable counts as unset.
    pub fn new(
        file: PathBuf,
        keyed: &[KeyedProvider],
        environment: impl Fn(&str) -> Option<OsString>,
    ) -> HeadlessStore {
        let environment = keyed
            .iter()
            .filter_map(|provider| {
                let value = environment(&provider.key_variable).filter(|v| !v.is_empty())?;
                let variable = Variable {
                    name: provider.key_variable.clone(),
                    key: value
                        .to_str()
                        .ok_or(InvalidProviderKey)
                        .and_then(ProviderKey::parse),
                };
                Some((provider.id.clone(), variable))
            })
            .collect();
        HeadlessStore {
            file,
            environment,
            changing: Mutex::new(()),
            marking: RandomState::new(),
        }
    }

    /// Changes the file, unless a variable would win over the change.
    fn change(
        &self,
        provider: &ProviderId,
        change: impl FnOnce(&mut Keys) -> bool,
    ) -> Result<(), SecretError> {
        if let Some(variable) = self.environment.get(provider) {
            return Err(SecretError::Overridden {
                variable: variable.name.clone(),
            });
        }
        let _changing = self.lock();
        let mut keys = self.keys()?;
        if !change(&mut keys) {
            return Ok(());
        }
        let exposed: BTreeMap<&str, &str> = keys
            .iter()
            .map(|(provider, key)| (provider.0.as_str(), key.expose()))
            .collect();
        serde_json::to_string_pretty(&exposed)
            .map_err(io::Error::other)
            .and_then(|json| Draft::beside(&self.file, &json)?.replace(&self.file))
            .map_err(|error| SecretError::Unavailable {
                reason: format!(
                    "cannot write the Provider Key file {}: {error}",
                    self.file.display()
                ),
            })
    }

    /// The keys in the file: none if there is no file yet.
    fn keys(&self) -> Result<Keys, SecretError> {
        let unavailable = |reason: String| SecretError::Unavailable {
            reason: format!("the Provider Key file can't be used: {reason}"),
        };
        let contents = match read_private(&self.file, "delete it and set the keys again") {
            Ok(contents) => contents,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Keys::new()),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                return Err(unavailable(error.to_string()));
            }
            Err(error) => {
                return Err(unavailable(format!("{}: {error}", self.file.display())));
            }
        };
        // The parser's own message may quote the file, and so a key.
        serde_json::from_str(&contents).map_err(|error| {
            unavailable(format!(
                "{} is not a JSON object of Provider ids and keys (line {}, column {})",
                self.file.display(),
                error.line(),
                error.column()
            ))
        })
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        // It guards no data, so a panic can't leave any half-changed.
        self.changing.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Variable {
    fn key(&self) -> Result<&ProviderKey, SecretError> {
        self.key
            .as_ref()
            .map_err(|invalid| SecretError::Unavailable {
                reason: format!(
                    "the environment variable {} holds no usable key: {invalid}",
                    self.name
                ),
            })
    }
}

impl SecretStore for HeadlessStore {
    fn set(&self, provider: &ProviderId, key: &ProviderKey) -> Result<(), SecretError> {
        self.change(provider, |keys| {
            keys.insert(provider.clone(), key.clone());
            true
        })
    }

    fn clear(&self, provider: &ProviderId) -> Result<(), SecretError> {
        self.change(provider, |keys| keys.remove(provider).is_some())
    }

    fn has(&self, provider: &ProviderId) -> Result<Option<KeySource>, SecretError> {
        if let Some(variable) = self.environment.get(provider) {
            variable.key()?;
            return Ok(Some(KeySource::Environment {
                variable: variable.name.clone(),
            }));
        }
        let path = || KeySource::File {
            path: self.file.clone(),
        };
        Ok(self.keys()?.contains_key(provider).then(path))
    }

    /// It reads one small file, which the operator can edit while the engine
    /// runs.
    fn answers_at_once(&self) -> bool {
        true
    }

    /// The operator can edit the file while the engine runs. A variable stays
    /// as it was when the engine started, so it needs no mark.
    fn mark(&self, provider: &ProviderId) -> Option<KeyMark> {
        if self.environment.contains_key(provider) {
            return None;
        }
        let keys = self.keys().ok()?;
        Some(KeyMark::new(keys.get(provider)?, &self.marking))
    }
}

impl KeyReader for HeadlessStore {
    fn read(&self, provider: &ProviderId) -> Result<Option<ProviderKey>, SecretError> {
        match self.environment.get(provider) {
            Some(variable) => variable.key().cloned().map(Some),
            None => Ok(self.keys()?.remove(provider)),
        }
    }
}
