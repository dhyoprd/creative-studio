//! Setting, clearing, checking and reporting Provider Keys (ADR-0034), and how
//! many Jobs each Provider is given at once. Both are per user, so no project
//! is involved, and each change is published to the engine-level subscribers.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::accounts::{AccountError, AccountHash, KeyAccount, KnownAccounts};
use crate::api::EngineEvent;
use crate::error::Error;
use crate::events::EventBus;
use crate::job_layer::JobLayer;
use crate::job_slots::{JobSlots, MOST_JOBS};
use crate::providers::{KeyedProvider, Provider, ProviderId, ProviderRegistry};
use crate::routing::KeyGap;
use crate::secrets::{
    KeyCheck, KeyChecker, KeyMark, KeySource, KeyStatus, ProviderKey, ProviderStatus, SecretError,
    SecretStore,
};

/// How many keys in a row it asks for the account of, if each is changed before
/// the answer is there.
const KEY_CHANGES: usize = 3;

pub(crate) struct ProviderKeys {
    providers: Arc<ProviderRegistry>,
    store: Arc<dyn SecretStore>,
    checker: Arc<dyn KeyChecker>,
    slots: Arc<JobSlots>,
    events: EventBus<EngineEvent>,
    /// Held over a change and its event, so the last event a subscriber sees
    /// is the state the store is in. Also held while the store is asked for
    /// what goes in `gaps`, so that no older answer replaces a newer one.
    /// Never held while a Provider is asked.
    changing: Mutex<()>,
    checks: Mutex<Checks>,
    /// What the store last said of each Provider it was asked about: why it has
    /// no key to use, or `None` if it has one that wasn't rejected. Compile
    /// goes by it, for it runs at every edit, and a store may be slow or ask
    /// the user to unlock it.
    ///
    /// None of it outlasts the next Run, not even a failure: `ask_again`
    /// forgets it all, so that Run hears of a store unlocked since, or of a key
    /// changed outside the engine. Setting, clearing or checking a key and
    /// listing the Providers ask again too.
    gaps: Mutex<BTreeMap<ProviderId, Option<KeyGap>>>,
    /// What is known of each Provider's account, and the key it was asked for
    /// with. One whose key is another by now is dropped as soon as that shows.
    accounts: Mutex<BTreeMap<ProviderId, (Identity, KeyAccount)>>,
}

/// What checks found, and what ties each to the key it was about.
#[derive(Default)]
struct Checks {
    last: BTreeMap<ProviderId, Checked>,
    /// How often each Provider's key was set or cleared.
    changes: BTreeMap<ProviderId, u64>,
}

/// A finished check, and the key it asked about.
struct Checked {
    key: Identity,
    found: KeyCheck,
}

/// Which key a Provider has, as far as the engine can tell without reading
/// it. Any change through the engine gives it another identity.
#[derive(PartialEq)]
struct Identity {
    source: KeySource,
    mark: Option<KeyMark>,
    changes: u64,
}

impl ProviderKeys {
    pub(crate) fn new(
        providers: Arc<ProviderRegistry>,
        store: Arc<dyn SecretStore>,
        checker: Arc<dyn KeyChecker>,
        slots: Arc<JobSlots>,
        events: EventBus<EngineEvent>,
    ) -> ProviderKeys {
        ProviderKeys {
            providers,
            store,
            checker,
            slots,
            events,
            changing: Mutex::new(()),
            checks: Mutex::default(),
            gaps: Mutex::default(),
            accounts: Mutex::default(),
        }
    }

    /// The Providers that take a key and have none to use, of those this
    /// engine has an Endpoint for that isn't on this machine. No key is read.
    pub(crate) fn gaps(&self) -> BTreeMap<ProviderId, KeyGap> {
        let endpoints = self.providers.endpoints();
        let needs_key = |provider: &&KeyedProvider| {
            let mut far = endpoints.iter().filter(|endpoint| !endpoint.local);
            far.any(|endpoint| endpoint.provider == provider.id)
        };
        let keyed = self.providers.keyed().iter().filter(needs_key);
        keyed
            .filter_map(|provider| Some((provider.id.clone(), self.gap(provider)?)))
            .collect()
    }

    /// Forgets what the store said, so that it is asked again. For when the
    /// user starts something that needs the keys, and so expects a prompt.
    ///
    /// It doesn't wait for `changing`: if the store is being asked right now,
    /// that answer is new enough, and the user isn't asked twice.
    pub(crate) fn ask_again(&self) {
        self.known_gaps().clear();
    }

    /// Why `provider` has no key to use, if it has none.
    fn gap(&self, provider: &KeyedProvider) -> Option<KeyGap> {
        let remembered = || match self.store.answers_at_once() {
            true => None,
            false => self.known_gaps().get(&provider.id).cloned(),
        };
        if let Some(gap) = remembered() {
            return gap;
        }
        let _changing = self.changing();
        // Another compile may have asked while this one waited to.
        if let Some(gap) = remembered() {
            return gap;
        }
        // What it finds is remembered, a failure included.
        let _ = self.identity(&provider.id);
        self.known_gaps().get(&provider.id).cloned().flatten()
    }

    /// Which accounts the Provider Keys are for, as far as that is known. Ask
    /// for the `gaps` first, which looks for keys that were changed.
    pub(crate) fn accounts(&self) -> KnownAccounts {
        let known = self.known_accounts();
        let accounts = known
            .iter()
            .map(|(id, (_, known))| (id.clone(), known.clone()));
        accounts.collect()
    }

    /// Learns which account the key of `provider` is for from what `ask` hears
    /// from it, and publishes the Provider if that is news. If the key changes
    /// meanwhile it asks again. `None` says that nobody waits for the answer
    /// any more. The error is why there was no answer.
    pub(crate) fn learn_account(
        &self,
        provider: &ProviderId,
        mut ask: impl FnMut(Arc<dyn Provider>) -> Option<Result<AccountHash, AccountError>>,
    ) -> Result<KeyAccount, String> {
        let unanswered = str::to_owned;
        let asked = self.providers.provider(provider);
        let asked = asked.ok_or_else(|| unanswered("this engine doesn't have the Provider"))?;
        let keyed = self.keyed(provider);
        let keyed = keyed.map_err(|_| unanswered("the Provider has no accounts"))?;
        for _ in 0..KEY_CHANGES {
            let key = {
                let _changing = self.changing();
                self.identity(provider)
            };
            let key = key.map_err(|error| unanswered(&error.to_string()))?;
            let key = key.ok_or_else(|| unanswered("it has no Provider Key"))?;
            let answer = ask(asked.clone());
            let account = match answer.ok_or_else(|| unanswered("the engine is closing"))? {
                Ok(account) => KeyAccount::As {
                    account,
                    clones_need: None,
                },
                Err(AccountError::NotAllowed { permission }) => {
                    KeyAccount::NotAllowed { permission }
                }
                Err(AccountError::Unanswered { reason }) => return Err(reason),
            };
            let _changing = self.changing();
            let now = self.identity(provider);
            if now.is_ok_and(|now| now.as_ref() == Some(&key)) {
                let learned = (key, account.clone());
                let before = self.known_accounts().insert(provider.clone(), learned);
                if before.is_none_or(|(_, before)| before != account) {
                    self.publish(self.status(keyed));
                }
                return Ok(account);
            }
        }
        Err(unanswered("its Provider Key keeps changing"))
    }

    /// Notes whether the key of `provider` may read how a clone in `account`
    /// stands, which `lacks` names the missing permission for, and publishes the
    /// Provider if that is news.
    pub(crate) fn may_read_clones(
        &self,
        provider: &ProviderId,
        account: AccountHash,
        lacks: Option<String>,
    ) {
        let Ok(keyed) = self.keyed(provider) else {
            return;
        };
        let _changing = self.changing();
        // The account of a key that was changed meanwhile is forgotten here.
        let _ = self.identity(provider);
        let is_news = match self.known_accounts().get_mut(provider) {
            Some((
                _,
                KeyAccount::As {
                    account: of,
                    clones_need,
                },
            )) => {
                let is_news = *of == account && *clones_need != lacks;
                if is_news {
                    *clones_need = lacks;
                }
                is_news
            }
            _ => false,
        };
        if is_news {
            self.publish(self.status(keyed));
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

    /// Asks `provider` whether it accepts its key, through `jobs`, and
    /// publishes its status with what the check found. If the key changed
    /// meanwhile, that is dropped, and the status is as the change left it.
    pub(crate) fn check(
        &self,
        provider: &ProviderId,
        jobs: &JobLayer,
    ) -> Result<ProviderStatus, Error> {
        let keyed = self.keyed(provider)?;
        // Taken between changes, so the checker can only read this key or,
        // after a later change, one with another identity.
        let asked = {
            let _changing = self.changing();
            self.identity(provider)
        };
        let missing = || Error::ProviderKeyMissing {
            provider: provider.clone(),
        };
        let asked = asked
            .map_err(|error| refused(provider, error))?
            .ok_or_else(missing)?;
        let (checker, id) = (self.checker.clone(), provider.clone());
        let found = jobs
            .call(async move { checker.check(&id).await })
            .ok_or_else(|| Error::Internal {
                message: "the check of a Provider Key stopped without a result".to_owned(),
            })?
            .map_err(|error| refused(provider, error))?
            .ok_or_else(missing)?;

        let _changing = self.changing();
        if !self
            .identity(provider)
            .is_ok_and(|now| now.as_ref() == Some(&asked))
        {
            return Ok(self.status(keyed));
        }
        let checked = Checked { key: asked, found };
        self.checks().last.insert(provider.clone(), checked);
        Ok(self.publish(self.status(keyed)))
    }

    /// Every Provider: those that take a key, then the others.
    pub(crate) fn list(&self) -> Vec<ProviderStatus> {
        let _changing = self.changing();
        let keyed = self.providers.keyed();
        let keyless = self
            .providers
            .providers()
            .iter()
            .map(|provider| provider.id())
            .filter(|id| !keyed.iter().any(|provider| provider.id == *id))
            .map(|id| self.keyless(id));
        keyed
            .iter()
            .map(|provider| self.status(provider))
            .chain(keyless)
            .collect()
    }

    /// Lets `provider` run `max` Jobs at once, or as many as it allows its
    /// smallest account, and publishes its new status.
    pub(crate) fn limit_jobs(
        &self,
        provider: &ProviderId,
        max: Option<u32>,
    ) -> Result<ProviderStatus, Error> {
        if let Some(max) = max.filter(|max| !(1..=MOST_JOBS).contains(max)) {
            return Err(Error::InvalidArgument {
                reason: format!("a Provider runs from 1 to {MOST_JOBS} Jobs at once, not {max}"),
            });
        }
        let keyed = self.keyed(provider).ok();
        let mut present = self.providers.providers().iter();
        if keyed.is_none() && !present.any(|known| known.id() == *provider) {
            return Err(Error::InvalidArgument {
                reason: format!("there is no Provider {}", provider.0),
            });
        }
        let _changing = self.changing();
        self.slots
            .choose(provider, max)
            .map_err(|error| Error::Storage {
                message: format!("cannot remember the Job limit: {error}"),
            })?;
        Ok(self.publish(match keyed {
            Some(keyed) => self.status(keyed),
            None => self.keyless(provider.clone()),
        }))
    }

    fn change(
        &self,
        provider: &ProviderId,
        change: impl FnOnce(&dyn SecretStore) -> Result<(), SecretError>,
    ) -> Result<ProviderStatus, Error> {
        let keyed = self.keyed(provider)?;
        let _changing = self.changing();
        // Gone before the key is, so nobody sees it beside another key.
        let checked = self.checks().last.remove(provider);
        if let Err(error) = change(&*self.store) {
            if let Some(checked) = checked {
                self.checks().last.insert(provider.clone(), checked);
            }
            return Err(refused(provider, error));
        }
        *self.checks().changes.entry(provider.clone()).or_default() += 1;
        Ok(self.publish(self.status(keyed)))
    }

    /// Publishes that what `provider` charges has changed, or which Endpoints
    /// it retires.
    pub(crate) fn announce(&self, provider: &ProviderId) {
        let _changing = self.changing();
        self.publish(match self.keyed(provider) {
            Ok(keyed) => self.status(keyed),
            Err(_) => self.keyless(provider.clone()),
        });
    }

    /// Publishes `status`, which is how its Provider stands now.
    fn publish(&self, status: ProviderStatus) -> ProviderStatus {
        self.events.publish(&EngineEvent::ProviderUpdated {
            status: status.clone(),
        });
        status
    }

    /// How `id`, a Provider that takes no key, stands.
    fn keyless(&self, id: ProviderId) -> ProviderStatus {
        ProviderStatus {
            name: id.0.clone(),
            key: KeyStatus::NotNeeded,
            job_limit: self.slots.limit(&id),
            provider: id,
        }
    }

    /// How `provider` stands now. Only called holding `changing`.
    fn status(&self, provider: &KeyedProvider) -> ProviderStatus {
        let key = match self.identity(&provider.id) {
            Ok(Some(key)) => KeyStatus::Set {
                last_check: self
                    .checks()
                    .last
                    .get(&provider.id)
                    .filter(|checked| checked.key == key)
                    .map(|checked| checked.found.clone()),
                source: key.source,
            },
            Ok(None) => KeyStatus::Missing,
            Err(error) => KeyStatus::Unavailable {
                reason: error.to_string(),
            },
        };
        ProviderStatus {
            provider: provider.id.clone(),
            name: provider.name.clone(),
            key,
            job_limit: self.slots.limit(&provider.id),
        }
    }

    /// Which key `provider` has now, if it has one. Compile then goes by what
    /// the store said too, and the account of another key is forgotten. Only
    /// called holding `changing`.
    fn identity(&self, provider: &ProviderId) -> Result<Option<Identity>, SecretError> {
        let key = self.store.has(provider).map(|source| {
            source.map(|source| Identity {
                source,
                mark: self.store.mark(provider),
                changes: self.checks().changes.get(provider).copied().unwrap_or(0),
            })
        });
        let gap = match &key {
            Ok(Some(key)) => {
                let checks = self.checks();
                let last = checks.last.get(provider);
                let rejected =
                    |last: &Checked| last.key == *key && last.found == KeyCheck::Rejected;
                last.is_some_and(rejected).then_some(KeyGap::Rejected)
            }
            Ok(None) => Some(KeyGap::Missing),
            Err(error) => Some(KeyGap::Unavailable {
                reason: error.to_string(),
            }),
        };
        self.known_gaps().insert(provider.clone(), gap);
        let mut accounts = self.known_accounts();
        if let Some((of, _)) = accounts.get(provider)
            && !matches!(&key, Ok(Some(now)) if now == of)
        {
            accounts.remove(provider);
        }
        drop(accounts);
        key
    }

    /// `provider`, if it takes a key.
    fn keyed(&self, provider: &ProviderId) -> Result<&KeyedProvider, Error> {
        self.providers
            .keyed()
            .iter()
            .find(|keyed| keyed.id == *provider)
            .ok_or_else(|| Error::ProviderTakesNoKey {
                provider: provider.clone(),
            })
    }

    fn changing(&self) -> MutexGuard<'_, ()> {
        // The lock guards no data, so a panic can't leave any half-changed.
        self.changing.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn known_gaps(&self) -> MutexGuard<'_, BTreeMap<ProviderId, Option<KeyGap>>> {
        // Every update is a single insert or a clear.
        self.gaps.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn known_accounts(&self) -> MutexGuard<'_, BTreeMap<ProviderId, (Identity, KeyAccount)>> {
        // Every update is a single insert or remove.
        self.accounts.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn checks(&self) -> MutexGuard<'_, Checks> {
        // Every update is a single insert, remove or addition.
        self.checks.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Why the store of `provider`'s key did not do as asked.
fn refused(provider: &ProviderId, error: SecretError) -> Error {
    match error {
        SecretError::Unavailable { reason } => Error::SecretStoreUnavailable { reason },
        SecretError::Overridden { variable } => Error::ProviderKeyOverridden {
            provider: provider.clone(),
            variable,
        },
    }
}
