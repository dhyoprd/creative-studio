//! Where Provider Keys are kept, for each way `studio-app` runs (ADR-0034):
//! the operating system's credential store on a desktop, environment
//! variables and a user-only file when headless, and memory in tests.

mod headless;
mod keychain;
mod memory;

use std::sync::Arc;

use studio_core::{KeyReader, KeyedProvider, SecretStore};

use crate::config::KeyStorage;

pub use headless::HeadlessStore;
pub use keychain::{Keychain, SERVICE};
pub use memory::MemoryStore;

/// One store, as its two kinds of user see it.
pub(crate) struct Secrets {
    /// For the engine, which can't read a key.
    pub store: Arc<dyn SecretStore>,
    /// For the Provider adapters.
    pub keys: Arc<dyn KeyReader>,
}

/// The store `storage` asks for, for the keys of `keyed`.
pub(crate) fn open(storage: &KeyStorage, keyed: &[KeyedProvider]) -> Secrets {
    fn both(store: impl SecretStore + KeyReader + 'static) -> Secrets {
        let store = Arc::new(store);
        Secrets {
            store: store.clone(),
            keys: store,
        }
    }
    match storage {
        KeyStorage::CredentialStore => both(Keychain::new(SERVICE)),
        KeyStorage::EnvironmentThenFile(file) => {
            both(HeadlessStore::new(file.clone(), keyed, |variable| {
                std::env::var_os(variable)
            }))
        }
        KeyStorage::Memory => both(MemoryStore::default()),
    }
}
