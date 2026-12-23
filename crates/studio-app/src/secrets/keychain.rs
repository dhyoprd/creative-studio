use keyring::Entry;
use studio_core::{KeyReader, KeySource, ProviderId, ProviderKey, SecretError, SecretStore};

/// The service name the desktop app files its keys under.
pub const SERVICE: &str = "creative-studio";

/// The operating system's credential store: macOS Keychain, Windows
/// Credential Manager or, on Linux, a Secret Service. Each Provider's key is
/// one entry, under the account `provider-key/<Provider id>`.
///
/// `keyring` opens the store once for the whole process. One that could not
/// be opened stays unavailable until the app restarts, which is why a
/// headless engine never uses this.
#[derive(Debug)]
pub struct Keychain {
    service: String,
}

impl Keychain {
    /// Files keys under `service`: [`SERVICE`] in the app, a name of its own
    /// in a test. Nothing is opened until the first use.
    pub fn new(service: &str) -> Keychain {
        Keychain {
            service: service.to_owned(),
        }
    }

    fn entry(&self, provider: &ProviderId) -> Result<Entry, SecretError> {
        if let Err(error) = Entry::store_status() {
            return Err(unavailable(error));
        }
        Entry::new(&self.service, &account(provider)).map_err(|error| unavailable(&error))
    }

    /// Whether `provider` has an entry, by its attributes alone. Reading the
    /// key as well would have macOS ask the user again after each update of
    /// an app that isn't signed.
    #[cfg(target_os = "macos")]
    fn exists(&self, provider: &ProviderId) -> Result<bool, SecretError> {
        self.entry(provider)?;
        let account = account(provider);
        let entry = [("service", self.service.as_str()), ("user", &account)];
        keyring_core::Entry::search(&entry.into())
            .map(|found| !found.is_empty())
            .map_err(|error| unavailable(&error))
    }

    /// Whether `provider` has an entry.
    #[cfg(not(target_os = "macos"))]
    fn exists(&self, provider: &ProviderId) -> Result<bool, SecretError> {
        found(self.entry(provider)?.inner.get_credential()).map(|entry| entry.is_some())
    }
}

impl SecretStore for Keychain {
    fn set(&self, provider: &ProviderId, key: &ProviderKey) -> Result<(), SecretError> {
        self.entry(provider)?
            .set_password(key.expose())
            .map_err(|error| unavailable(&error))
    }

    fn clear(&self, provider: &ProviderId) -> Result<(), SecretError> {
        found(self.entry(provider)?.delete_credential()).map(|_| ())
    }

    fn has(&self, provider: &ProviderId) -> Result<Option<KeySource>, SecretError> {
        let exists = self.exists(provider)?;
        Ok(exists.then_some(KeySource::CredentialStore))
    }
}

impl KeyReader for Keychain {
    fn read(&self, provider: &ProviderId) -> Result<Option<ProviderKey>, SecretError> {
        let Some(text) = found(self.entry(provider)?.get_password())? else {
            return Ok(None);
        };
        ProviderKey::parse(&text)
            .map(Some)
            .map_err(|invalid| SecretError::Unavailable {
                reason: format!("{STORE} holds no usable key for {}: {invalid}", provider.0),
            })
    }
}

fn account(provider: &ProviderId) -> String {
    format!("provider-key/{}", provider.0)
}

/// `outcome`, or none if there is no such entry.
fn found<T>(outcome: keyring::Result<T>) -> Result<Option<T>, SecretError> {
    match outcome {
        Ok(value) => Ok(Some(value)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(unavailable(&error)),
    }
}

const STORE: &str = if cfg!(target_os = "macos") {
    "the macOS Keychain"
} else if cfg!(target_os = "windows") {
    "Windows Credential Manager"
} else {
    "the Secret Service"
};

/// What the user can do about a store that can't be used.
const REMEDY: &str = if cfg!(target_os = "macos") {
    "Unlock your login keychain in Keychain Access, then try again"
} else if cfg!(target_os = "windows") {
    "Check that the Credential Manager service is running, then try again"
} else {
    "Install a Secret Service such as GNOME Keyring (package gnome-keyring) or KWallet \
     (package kwalletmanager), unlock it, then restart Creative Studio"
};

/// `error` as the user reads it. Some of `keyring`'s errors carry what they
/// read from the store, so only those that can't are quoted.
fn unavailable(error: &keyring::Error) -> SecretError {
    use keyring::Error;
    let cause = match error {
        Error::PlatformFailure(_)
        | Error::NoStorageAccess(_)
        | Error::NoDefaultStore
        | Error::TooLong(..) => error.to_string(),
        Error::BadEncoding(_) | Error::BadDataFormat(..) => "its entry is damaged".to_owned(),
        Error::Ambiguous(_) => "it has several entries for this key".to_owned(),
        _ => "it refused the request".to_owned(),
    };
    SecretError::Unavailable {
        reason: format!("{STORE} can't be used: {cause}. {REMEDY}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unavailable_store_says_what_to_do_and_never_quotes_what_it_read() {
        let refused = unavailable(&keyring::Error::NoDefaultStore).to_string();
        let damaged = keyring::Error::BadEncoding(b"not-a-real-key".to_vec());

        let expected = if cfg!(target_os = "macos") {
            "Unlock your login keychain"
        } else if cfg!(target_os = "windows") {
            "Credential Manager service"
        } else {
            "Install a Secret Service such as GNOME Keyring"
        };
        assert!(refused.contains(expected), "{refused}");
        assert!(!unavailable(&damaged).to_string().contains("not-a-real-key"));
    }
}
