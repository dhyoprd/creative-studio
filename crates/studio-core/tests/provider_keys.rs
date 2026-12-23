//! Provider Keys through the engine's public API, with a small fake store
//! injected as the composition root injects a platform's (ADR-0034).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use studio_core::api::{Command, EngineEvent, Reply, Request, json_schema};
use studio_core::{
    Engine, Error, KeySource, KeyStatus, KeyedProvider, ProviderId, ProviderKey, ProviderRegistry,
    ProviderStatus, Revision, SecretError, SecretStore, Services,
};

/// Keeps keys in memory, or refuses everything with `broken`.
#[derive(Default)]
struct FakeStore {
    keys: Mutex<BTreeMap<ProviderId, ProviderKey>>,
    broken: Option<SecretError>,
}

impl FakeStore {
    fn usable(&self) -> Result<(), SecretError> {
        self.broken.clone().map_or(Ok(()), Err)
    }
}

impl SecretStore for FakeStore {
    fn set(&self, provider: &ProviderId, key: &ProviderKey) -> Result<(), SecretError> {
        self.usable()?;
        let mut keys = self.keys.lock().unwrap();
        keys.insert(provider.clone(), key.clone());
        Ok(())
    }

    fn clear(&self, provider: &ProviderId) -> Result<(), SecretError> {
        self.usable()?;
        self.keys.lock().unwrap().remove(provider);
        Ok(())
    }

    fn has(&self, provider: &ProviderId) -> Result<Option<KeySource>, SecretError> {
        self.usable()?;
        let keys = self.keys.lock().unwrap();
        Ok(keys.contains_key(provider).then_some(KeySource::Memory))
    }
}

struct Root {
    engine: Engine,
    store: Arc<FakeStore>,
    _cache: tempfile::TempDir,
}

fn root(broken: Option<SecretError>) -> Root {
    let cache = tempfile::tempdir().unwrap();
    let store = Arc::new(FakeStore {
        broken,
        ..FakeStore::default()
    });
    let keyed = vec![KeyedProvider {
        id: cloud(),
        name: "Cloud".to_owned(),
        key_variable: "CLOUD_KEY".to_owned(),
    }];
    let engine = Engine::new(Services {
        providers: Arc::new(ProviderRegistry::new(Vec::new()).with_keyed(keyed)),
        secrets: store.clone(),
        ..Services::bare(cache.path().to_owned())
    });
    Root {
        engine,
        store,
        _cache: cache,
    }
}

fn cloud() -> ProviderId {
    ProviderId("cloud".to_owned())
}

fn key(text: &str) -> ProviderKey {
    ProviderKey::parse(text).unwrap()
}

fn status(key: KeyStatus) -> ProviderStatus {
    ProviderStatus {
        provider: cloud(),
        name: "Cloud".to_owned(),
        key,
    }
}

fn set(text: &str) -> Command {
    Command::SetProviderKey {
        provider: cloud(),
        key: key(text),
    }
}

#[test]
fn setting_and_clearing_a_key_replies_and_publishes_the_new_status() {
    let root = root(None);
    let events = root.engine.subscribe_engine();
    let is_set = status(KeyStatus::Set {
        source: KeySource::Memory,
    });
    let missing = status(KeyStatus::Missing);
    let clear = Command::ClearProviderKey { provider: cloud() };

    for (command, expected) in [
        (set("not-a-real-key"), is_set.clone()),
        (set("not-a-real-key-either"), is_set),
        (clear.clone(), missing.clone()),
        (clear, missing),
    ] {
        let reply = root.engine.request(Request::new(command)).unwrap();
        assert_eq!(
            reply,
            Reply::ProviderUpdated {
                status: expected.clone()
            }
        );
        assert_eq!(
            events.try_recv(),
            Ok(EngineEvent::ProviderUpdated { status: expected }),
            "its event was published before the reply"
        );
        let listed = root.engine.request(Request::new(Command::ListProviders));
        let Reply::ProviderUpdated { status } = reply else {
            unreachable!()
        };
        assert_eq!(
            listed,
            Ok(Reply::Providers {
                providers: vec![status]
            })
        );
    }
}

#[test]
fn a_provider_that_takes_no_key_is_refused_one() {
    let root = root(None);
    let events = root.engine.subscribe_engine();
    let provider = ProviderId("nobody".to_owned());

    for command in [
        Command::SetProviderKey {
            provider: provider.clone(),
            key: key("not-a-real-key"),
        },
        Command::ClearProviderKey {
            provider: provider.clone(),
        },
    ] {
        assert_eq!(
            root.engine.request(Request::new(command)),
            Err(Error::ProviderTakesNoKey {
                provider: provider.clone()
            })
        );
    }

    assert!(root.store.keys.lock().unwrap().is_empty());
    assert!(events.try_recv().is_err(), "nothing changed");
}

#[test]
fn a_store_that_cannot_be_used_refuses_a_key_and_is_listed_with_its_reason() {
    let reason = "install a Secret Service".to_owned();
    let root = root(Some(SecretError::Unavailable {
        reason: reason.clone(),
    }));
    let events = root.engine.subscribe_engine();

    let refused = root.engine.request(Request::new(set("not-a-real-key")));
    let listed = root.engine.request(Request::new(Command::ListProviders));

    assert_eq!(
        refused,
        Err(Error::SecretStoreUnavailable {
            reason: reason.clone()
        })
    );
    assert_eq!(
        listed,
        Ok(Reply::Providers {
            providers: vec![status(KeyStatus::Unavailable { reason })]
        })
    );
    assert!(events.try_recv().is_err(), "nothing changed");
}

#[test]
fn provider_key_commands_are_about_the_engine_so_they_expect_no_revision() {
    let root = root(None);

    for command in [
        Command::ListProviders,
        set("not-a-real-key"),
        Command::ClearProviderKey { provider: cloud() },
    ] {
        let refused = root
            .engine
            .request(Request::new(command).expecting(Revision(1)));
        assert!(
            matches!(refused, Err(Error::InvalidRequest { .. })),
            "{refused:?}"
        );
    }
    assert!(root.store.keys.lock().unwrap().is_empty());
}

#[test]
fn a_command_that_holds_a_key_neither_prints_nor_serializes_it() {
    let request = Request::new(set("not-a-real-key"));

    let printed = format!("{request:?}");
    let serialized = serde_json::to_string(&request).unwrap();

    assert!(!printed.contains("not-a-real-key"), "{printed}");
    assert_eq!(
        serialized,
        r#"{"method":"set_provider_key","params":{"provider":"cloud"}}"#
    );
}

#[test]
fn the_schema_takes_a_key_only_from_a_client() {
    let schema = json_schema();
    let definitions = schema["$defs"].as_object().unwrap();

    assert_eq!(definitions["ProviderKey"]["writeOnly"], true);
    let holders: Vec<_> = definitions
        .iter()
        .filter(|(_, definition)| definition.to_string().contains("#/$defs/ProviderKey\""))
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(holders, ["Request"], "only a request may hold a key");
}
