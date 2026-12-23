//! Setting, clearing and reporting Provider Keys (ADR-0034). They are per
//! user, so no project is involved, and each change is published to the
//! engine-level subscribers.

use std::sync::{Arc, Mutex};

use crate::api::EngineEvent;
use crate::error::Error;
use crate::events::EventBus;
use crate::providers::{KeyedProvider, ProviderId, ProviderRegistry};
use crate::secrets::{KeyStatus, ProviderKey, ProviderStatus, SecretError, SecretStore};

pub(crate) struct ProviderKeys {
    providers: Arc<ProviderRegistry>,
    store: Arc<dyn SecretStore>,
    events: EventBus<EngineEvent>,
    /// Held over a change and its event, so the last event a subscriber sees
    /// is the state the store is in.
    changing: Mutex<()>,
}

impl ProviderKeys {
    pub(crate) fn new(
        providers: Arc<ProviderRegistry>,
        store: Arc<dyn SecretStore>,
        events: EventBus<EngineEvent>,
    ) -> ProviderKeys {
        ProviderKeys {
            providers,
            store,
            events,
            changing: Mutex::new(()),
        }
    }

    /// Keeps `key` as `provider`'s and publishes its new status.
    pub(crate) fn set(
        &self,
        provider: &ProviderId,
        key: &ProviderKey,
    ) -> Result<ProviderStatus, Error> {
        self.change(provider, |store| store.set(provider, key))
    }

    /// Forgets `provider`'s key and publishes its new status.
    pub(crate) fn clear(&self, provider: &ProviderId) -> Result<ProviderStatus, Error> {
        self.change(provider, |store| store.clear(provider))
    }

    /// Every Provider: those that take a key, then the others.
    pub(crate) fn list(&self) -> Vec<ProviderStatus> {
        let keyed = self.providers.keyed();
        let keyless = self
            .providers
            .providers()
            .iter()
            .map(|provider| provider.id())
            .filter(|id| !keyed.iter().any(|provider| provider.id == *id))
            .map(|id| ProviderStatus {
                name: id.0.clone(),
                provider: id,
                key: KeyStatus::NotNeeded,
            });
        keyed
            .iter()
            .map(|provider| self.status(provider))
            .chain(keyless)
            .collect()
    }

    fn change(
        &self,
        provider: &ProviderId,
        change: impl FnOnce(&dyn SecretStore) -> Result<(), SecretError>,
    ) -> Result<ProviderStatus, Error> {
        let keyed = self
            .providers
            .keyed()
            .iter()
            .find(|keyed| keyed.id == *provider)
            .ok_or_else(|| Error::ProviderTakesNoKey {
                provider: provider.clone(),
            })?;
        // The lock guards no data, so a panic can't leave any half-changed.
        let _changing = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        change(&*self.store).map_err(|error| match error {
            SecretError::Unavailable { reason } => Error::SecretStoreUnavailable { reason },
            SecretError::Overridden { variable } => Error::ProviderKeyOverridden {
                provider: provider.clone(),
                variable,
            },
        })?;
        let status = self.status(keyed);
        self.events.publish(&EngineEvent::ProviderUpdated {
            status: status.clone(),
        });
        Ok(status)
    }

    fn status(&self, provider: &KeyedProvider) -> ProviderStatus {
        let key = match self.store.has(&provider.id) {
            Ok(Some(source)) => KeyStatus::Set { source },
            Ok(None) => KeyStatus::Missing,
            Err(error) => KeyStatus::Unavailable {
                reason: error.to_string(),
            },
        };
        ProviderStatus {
            provider: provider.id.clone(),
            name: provider.name.clone(),
            key,
        }
    }
}
