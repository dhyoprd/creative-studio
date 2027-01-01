//! The secret-store contract suite (ADR-0034): what every implementation of
//! core's `SecretStore` and `KeyReader` must do, checked through the traits
//! alone. Each check is a function over a [`Subject`]; `contract_suite!` runs
//! them all against one.
//!
//! The operating system's store holds the user's real keys, may ask them to
//! unlock it, and isn't there in every session. Its suite is ignored by
//! default, and uses entries under a service name of its own that it removes.
//! CI runs it on each runner:
//!
//! ```text
//! cargo test -p studio-app --test secret_store_contract -- --ignored
//! ```

use std::any::Any;
use std::sync::Arc;

use studio_app::secrets::{HeadlessStore, Keychain, MemoryStore};
use studio_core::{KeyReader, KeySource, ProviderId, ProviderKey, SecretStore};

/// A store under test, with no key in it.
struct Subject {
    store: Arc<dyn SecretStore>,
    keys: Arc<dyn KeyReader>,
    /// Where it says a key it keeps is.
    source: KeySource,
    /// Removes what the store keeps, once the check is over.
    _cleanup: Box<dyn Any>,
}

impl Subject {
    fn new(
        store: impl SecretStore + KeyReader + 'static,
        source: KeySource,
        cleanup: impl Any,
    ) -> Subject {
        let store = Arc::new(store);
        Subject {
            store: store.clone(),
            keys: store,
            source,
            _cleanup: Box::new(cleanup),
        }
    }
}

fn fal() -> ProviderId {
    ProviderId("fal".to_owned())
}

fn elevenlabs() -> ProviderId {
    ProviderId("elevenlabs".to_owned())
}

fn key(text: &str) -> ProviderKey {
    ProviderKey::parse(text).unwrap()
}

fn has_nothing_until_a_key_is_set(subject: Subject) {
    assert_eq!(subject.store.has(&fal()), Ok(None));
    assert_eq!(subject.keys.read(&fal()), Ok(None));
}

fn keeps_a_key_and_says_where(subject: Subject) {
    subject.store.set(&fal(), &key("not-a-real-key")).unwrap();

    assert_eq!(subject.store.has(&fal()), Ok(Some(subject.source)));
    assert_eq!(subject.keys.read(&fal()), Ok(Some(key("not-a-real-key"))));
}

fn a_new_key_replaces_the_old_one(subject: Subject) {
    subject.store.set(&fal(), &key("not-a-real-key")).unwrap();
    subject.store.set(&fal(), &key("nor-is-this-one")).unwrap();

    assert_eq!(subject.keys.read(&fal()), Ok(Some(key("nor-is-this-one"))));
}

fn keeps_each_providers_key_apart(subject: Subject) {
    subject.store.set(&fal(), &key("not-a-real-key")).unwrap();
    assert_eq!(subject.store.has(&elevenlabs()), Ok(None));
    subject
        .store
        .set(&elevenlabs(), &key("nor-is-this-one"))
        .unwrap();

    subject.store.clear(&fal()).unwrap();

    assert_eq!(subject.store.has(&fal()), Ok(None));
    assert_eq!(subject.keys.read(&fal()), Ok(None));
    assert_eq!(
        subject.keys.read(&elevenlabs()),
        Ok(Some(key("nor-is-this-one")))
    );
}

fn clearing_a_key_that_is_not_there_is_no_error(subject: Subject) {
    assert_eq!(subject.store.clear(&fal()), Ok(()));
    subject.store.set(&fal(), &key("not-a-real-key")).unwrap();
    assert_eq!(subject.store.clear(&fal()), Ok(()));
    assert_eq!(subject.store.clear(&fal()), Ok(()));
    assert_eq!(subject.store.has(&fal()), Ok(None));
}

fn holds_the_longest_key_there_is(subject: Subject) {
    let longest = key(&"k".repeat(ProviderKey::MAX_LEN));

    subject.store.set(&fal(), &longest).unwrap();

    assert!(subject.keys.read(&fal()) == Ok(Some(longest)));
}

macro_rules! contract_suite {
    ($store:ident, $subject:expr $(, #[$attribute:meta])?) => {
        mod $store {
            use super::*;

            contract_suite!(@checks $subject, $(#[$attribute])?;
                has_nothing_until_a_key_is_set,
                keeps_a_key_and_says_where,
                a_new_key_replaces_the_old_one,
                keeps_each_providers_key_apart,
                clearing_a_key_that_is_not_there_is_no_error,
                holds_the_longest_key_there_is,
            );
        }
    };
    (@checks $subject:expr, $(#[$attribute:meta])?; ) => {};
    (@checks $subject:expr, $(#[$attribute:meta])?; $check:ident, $($rest:ident,)*) => {
        #[test]
        $(#[$attribute])?
        fn $check() {
            super::$check($subject);
        }

        contract_suite!(@checks $subject, $(#[$attribute])?; $($rest,)*);
    };
}

contract_suite!(
    memory,
    Subject::new(MemoryStore::default(), KeySource::Memory, ())
);
contract_suite!(headless, headless_subject());
contract_suite!(
    credential_store,
    credential_store_subject(),
    #[ignore = "uses this user's OS credential store, which may ask them to unlock it"]
);

fn headless_subject() -> Subject {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private").join("provider-keys.json");
    let store = HeadlessStore::new(
        path.clone(),
        &studio_ml::keyed_providers(&Default::default()),
        |_| None,
    );
    Subject::new(store, KeySource::File { path }, dir)
}

fn credential_store_subject() -> Subject {
    let mut unique = [0u8; 8];
    getrandom::fill(&mut unique).unwrap();
    let service = format!(
        "creative-studio-automated-test-{:016x}",
        u64::from_ne_bytes(unique)
    );
    let cleanup = RemoveEntries(Keychain::new(&service));
    Subject::new(Keychain::new(&service), KeySource::CredentialStore, cleanup)
}

/// Removes a check's entries, even if the check failed.
struct RemoveEntries(Keychain);

impl Drop for RemoveEntries {
    fn drop(&mut self) {
        for provider in [fal(), elevenlabs()] {
            if let Err(error) = self.0.clear(&provider) {
                eprintln!("a test entry may be left in the credential store: {error}");
            }
        }
    }
}
