//! The headless engine's secret store (ADR-0034): what its environment
//! variables and its user-only file do that no other store does.

use std::ffi::OsString;
use std::path::PathBuf;

use studio_app::secrets::HeadlessStore;
use studio_core::{KeyReader, KeySource, ProviderId, ProviderKey, SecretError, SecretStore};
use tempfile::TempDir;

struct Place {
    dir: TempDir,
}

impl Place {
    fn new() -> Place {
        Place {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("provider-keys.json")
    }

    /// A store here, in an environment with `variables`.
    fn store(&self, variables: &[(&str, &str)]) -> HeadlessStore {
        HeadlessStore::new(
            self.file(),
            &studio_ml::keyed_providers(&Default::default()),
            |name| {
                let set = variables.iter().find(|(variable, _)| *variable == name);
                set.map(|(_, value)| OsString::from(value))
            },
        )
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

fn unavailable<T: std::fmt::Debug>(outcome: Result<T, SecretError>) -> String {
    match outcome {
        Err(SecretError::Unavailable { reason }) => reason,
        other => panic!("expected Unavailable, got {other:?}"),
    }
}

#[test]
fn a_variable_wins_over_the_file_and_leaves_the_other_providers_to_it() {
    let place = Place::new();
    let file_only = place.store(&[]);
    file_only.set(&fal(), &key("in-the-file")).unwrap();
    file_only.set(&elevenlabs(), &key("in-the-file")).unwrap();

    let store = place.store(&[("FAL_KEY", "in-the-environment\n")]);

    let from_variable = KeySource::Environment {
        variable: "FAL_KEY".to_owned(),
    };
    assert_eq!(store.has(&fal()), Ok(Some(from_variable)));
    assert_eq!(store.read(&fal()), Ok(Some(key("in-the-environment"))));
    let from_file = KeySource::File { path: place.file() };
    assert_eq!(store.has(&elevenlabs()), Ok(Some(from_file)));
    assert_eq!(store.read(&elevenlabs()), Ok(Some(key("in-the-file"))));
}

#[test]
fn elevenlabs_has_its_own_variable() {
    let place = Place::new();

    let store = place.store(&[("ELEVENLABS_API_KEY", "in-the-environment")]);

    assert_eq!(
        store.read(&elevenlabs()),
        Ok(Some(key("in-the-environment")))
    );
    assert_eq!(store.read(&fal()), Ok(None));
}

#[test]
fn a_key_a_variable_overrides_cannot_be_set_or_cleared() {
    let place = Place::new();
    let before = key("in-the-file");
    place.store(&[]).set(&fal(), &before).unwrap();
    let store = place.store(&[("FAL_KEY", "in-the-environment")]);

    let overridden = Err(SecretError::Overridden {
        variable: "FAL_KEY".to_owned(),
    });
    assert_eq!(store.set(&fal(), &key("another")), overridden);
    assert_eq!(store.clear(&fal()), overridden);

    assert_eq!(place.store(&[]).read(&fal()), Ok(Some(before)));
}

#[test]
fn an_empty_variable_counts_as_unset() {
    let place = Place::new();
    let store = place.store(&[("FAL_KEY", "")]);

    assert_eq!(store.has(&fal()), Ok(None));
    store.set(&fal(), &key("in-the-file")).unwrap();
    assert_eq!(store.read(&fal()), Ok(Some(key("in-the-file"))));
}

#[test]
fn a_variable_that_holds_no_key_is_named_without_quoting_it() {
    let place = Place::new();
    let store = place.store(&[("FAL_KEY", "two words")]);

    for reason in [
        unavailable(store.has(&fal())),
        unavailable(store.read(&fal())),
    ] {
        assert!(reason.contains("FAL_KEY"), "{reason}");
        assert!(!reason.contains("two words"), "{reason}");
    }
}

#[test]
fn keys_outlive_the_engine_that_wrote_them() {
    let place = Place::new();
    place.store(&[]).set(&fal(), &key("in-the-file")).unwrap();

    assert_eq!(place.store(&[]).read(&fal()), Ok(Some(key("in-the-file"))));
    let files = std::fs::read_dir(place.dir.path()).unwrap().count();
    assert_eq!(files, 1, "only the key file is left");
}

/// By its mark, the engine tells that a key it checked was changed in the
/// file since.
#[test]
fn a_key_changed_in_the_file_has_another_mark() {
    let place = Place::new();
    let store = place.store(&[]);
    assert_eq!(store.mark(&fal()), None);
    store.set(&fal(), &key("not-a-real-key")).unwrap();
    let before = store.mark(&fal());
    assert!(before.is_some());
    assert_eq!(store.mark(&fal()), before);

    write_private(&place, r#"{"fal": "nor-is-this-one"}"#);
    assert_ne!(store.mark(&fal()), before);

    write_private(&place, r#"{"fal": "not-a-real-key"}"#);
    assert_eq!(store.mark(&fal()), before);
}

#[test]
fn providers_whose_keys_are_set_together_all_keep_theirs() {
    let place = Place::new();
    let store = place.store(&[]);
    let providers: Vec<_> = (0..8).map(|n| ProviderId(format!("cloud-{n}"))).collect();

    std::thread::scope(|scope| {
        for provider in &providers {
            scope.spawn(|| store.set(provider, &key("not-a-real-key")).unwrap());
        }
    });

    for provider in &providers {
        assert!(store.has(provider).unwrap().is_some(), "{provider:?}");
    }
}

#[test]
fn a_file_that_holds_no_keys_is_refused_without_quoting_it() {
    let place = Place::new();
    for contents in [
        "not-a-real-key",
        r#"{"fal": ["not-a-real-key"]}"#,
        r#""not-a-real-key""#,
    ] {
        write_private(&place, contents);
        let store = place.store(&[]);

        for reason in [
            unavailable(store.has(&fal())),
            unavailable(store.read(&fal())),
            unavailable(store.set(&fal(), &key("another"))),
        ] {
            assert!(reason.contains("provider-keys.json"), "{reason}");
            assert!(!reason.contains("not-a-real-key"), "{reason}");
        }
        assert_eq!(std::fs::read_to_string(place.file()).unwrap(), contents);
    }
}

#[cfg(unix)]
#[test]
fn the_file_and_its_folder_are_for_this_user_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("private").join("provider-keys.json");
    let store = HeadlessStore::new(
        file.clone(),
        &studio_ml::keyed_providers(&Default::default()),
        |_| None,
    );

    store.set(&fal(), &key("not-a-real-key")).unwrap();
    store.set(&fal(), &key("nor-is-this-one")).unwrap();

    let mode = |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(mode(&file) & 0o777, 0o600);
    assert_eq!(mode(file.parent().unwrap()) & 0o777, 0o700);
}

#[cfg(unix)]
#[test]
fn a_file_others_can_read_is_refused_and_left_alone() {
    use std::os::unix::fs::PermissionsExt;
    let place = Place::new();
    let store = place.store(&[]);
    store.set(&fal(), &key("in-the-file")).unwrap();
    let before = std::fs::read(place.file()).unwrap();
    for mode in [0o640, 0o604] {
        std::fs::set_permissions(place.file(), PermissionsExt::from_mode(mode)).unwrap();

        for reason in [
            unavailable(store.has(&fal())),
            unavailable(store.read(&fal())),
            unavailable(store.set(&fal(), &key("another"))),
            unavailable(store.clear(&fal())),
        ] {
            assert!(reason.contains("can be read by other users"), "{reason}");
            assert!(reason.contains("chmod 600"), "{reason}");
        }
    }

    assert_eq!(std::fs::read(place.file()).unwrap(), before);
    let with_variable = place.store(&[("FAL_KEY", "in-the-environment")]);
    assert!(with_variable.read(&fal()).unwrap().is_some());
}

fn write_private(place: &Place, contents: &str) {
    std::fs::write(place.file(), contents).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(place.file(), PermissionsExt::from_mode(0o600)).unwrap();
    }
}
