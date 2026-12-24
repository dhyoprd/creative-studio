use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

use studio_core::{KeyReader, KeySource, ProviderId, ProviderKey, SecretError, SecretStore};

/// Keeps keys only as long as it lives: for tests and demos, which must
/// never touch the user's own.
#[derive(Debug, Default)]
pub struct MemoryStore {
    keys: Mutex<BTreeMap<ProviderId, ProviderKey>>,
}

impl MemoryStore {
    fn keys(&self) -> MutexGuard<'_, BTreeMap<ProviderId, ProviderKey>> {
        // Every update is a single insert or remove.
        self.keys.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl SecretStore for MemoryStore {
    fn set(&self, provider: &ProviderId, key: &ProviderKey) -> Result<(), SecretError> {
        self.keys().insert(provider.clone(), key.clone());
        Ok(())
    }

    fn clear(&self, provider: &ProviderId) -> Result<(), SecretError> {
        self.keys().remove(provider);
        Ok(())
    }

    fn has(&self, provider: &ProviderId) -> Result<Option<KeySource>, SecretError> {
        Ok(self
            .keys()
            .contains_key(provider)
            .then_some(KeySource::Memory))
    }

    fn answers_at_once(&self) -> bool {
        true
    }
}

impl KeyReader for MemoryStore {
    fn read(&self, provider: &ProviderId) -> Result<Option<ProviderKey>, SecretError> {
        Ok(self.keys().get(provider).cloned())
    }
}
