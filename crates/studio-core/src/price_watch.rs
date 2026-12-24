//! Has Providers say what their Endpoints cost now and which of them they
//! retire. Prices change under a release, and an old one would have the user
//! agree to less than they are billed.
//!
//! It happens on a thread of its own and nothing waits for it: until a
//! Provider has answered, or if it doesn't, compile goes by what was last
//! known.

use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use tokio::sync::Notify;

use crate::provider_keys::ProviderKeys;
use crate::providers::{Provider, ProviderRegistry};
use crate::routing::Circumstances;

pub(crate) struct PriceWatch {
    providers: Arc<ProviderRegistry>,
    keys: Arc<ProviderKeys>,
    /// The latest round of questions.
    asking: Mutex<Option<JoinHandle<()>>>,
    stop: Arc<Notify>,
}

impl PriceWatch {
    pub(crate) fn new(providers: Arc<ProviderRegistry>, keys: Arc<ProviderKeys>) -> PriceWatch {
        PriceWatch {
            providers,
            keys,
            asking: Mutex::default(),
            stop: Arc::default(),
        }
    }

    /// Starts asking every Provider that is due and has its key, unless some
    /// are being asked already. It returns at once.
    pub(crate) fn look(&self, circumstances: &Circumstances) {
        let is_due = |provider: &&Arc<dyn Provider>| {
            provider.is_refresh_due() && !circumstances.without_key.contains_key(&provider.id())
        };
        let due = self.providers.providers().iter().filter(is_due);
        let due: Vec<_> = due.cloned().collect();
        if due.is_empty() {
            return;
        }
        let mut asking = self.asking.lock().unwrap_or_else(PoisonError::into_inner);
        if asking.as_ref().is_some_and(|thread| !thread.is_finished()) {
            return;
        }
        let (providers, keys, stop) =
            (self.providers.clone(), self.keys.clone(), self.stop.clone());
        // Without a thread to spare the known prices do, until the next look.
        *asking = std::thread::Builder::new()
            .name("studio-prices".to_owned())
            .spawn(move || ask(&due, &providers, &keys, &stop))
            .ok();
    }
}

impl Drop for PriceWatch {
    fn drop(&mut self) {
        self.stop.notify_one();
        let asking = self.asking.get_mut();
        if let Some(thread) = asking.unwrap_or_else(PoisonError::into_inner).take() {
            let _ = thread.join();
        }
    }
}

/// Asks each of `due`, and has compile go by what it says from then on, until
/// told to `stop`.
fn ask(
    due: &[Arc<dyn Provider>],
    providers: &ProviderRegistry,
    keys: &ProviderKeys,
    stop: &Notify,
) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let Ok(runtime) = runtime else { return };
    runtime.block_on(async {
        for provider in due {
            let changed = tokio::select! {
                biased;
                () = stop.notified() => return,
                changed = provider.refresh() => changed,
            };
            if changed {
                providers.take_terms_of(&**provider);
                keys.announce(&provider.id());
            }
        }
    });
    // A store that is waiting for the user to unlock it isn't waited for.
    runtime.shutdown_background();
}
