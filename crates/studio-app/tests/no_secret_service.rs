//! A Linux desktop with no Secret Service (ADR-0034): setting a Provider Key
//! fails and says what to install, and nothing falls back to a file.

#![cfg(target_os = "linux")]

mod common;

use std::process::Command as Process;

use common::{TestRoot, files_under};
use studio_app::KeyStorage;
use studio_core::api::{Command, Reply};
use studio_core::{Error, KeyStatus, ProviderId, ProviderKey};

/// `keyring` finds the Secret Service through this process's environment,
/// and only once, so the check runs in a process of its own with no D-Bus.
#[test]
fn setting_a_key_without_a_secret_service_says_what_to_install() {
    let output = Process::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "without_a_session_bus"])
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus")
        .output()
        .unwrap();

    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{printed}");
    assert!(printed.contains("1 passed"), "{printed}");
}

#[test]
#[ignore = "run by the test above, in an environment with no D-Bus"]
fn without_a_session_bus() {
    let bus = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default();
    assert!(
        bus.contains("nonexistent"),
        "never on a real Secret Service"
    );
    let root = TestRoot::with_config(|config| config.keys = KeyStorage::CredentialStore);

    let refused = root.send(Command::SetProviderKey {
        provider: ProviderId("fal".to_owned()),
        key: ProviderKey::parse("not-a-real-key").unwrap(),
    });

    let Err(Error::SecretStoreUnavailable { reason }) = refused else {
        panic!("expected SecretStoreUnavailable, got {refused:?}");
    };
    assert!(reason.contains("Install a Secret Service"), "{reason}");
    let listed = root.send(Command::ListProviders).unwrap();
    let Reply::Providers { providers } = listed else {
        panic!("expected Providers, got {listed:?}");
    };
    assert_eq!(providers[0].key, KeyStatus::Unavailable { reason });
    assert_eq!(
        files_under(root.bundles()),
        Vec::<std::path::PathBuf>::new()
    );
}
