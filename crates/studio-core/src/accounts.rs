//! Which account of a Provider the user's Provider Key is for (ADR-0027): a
//! clone exists only in the one that made it. The Provider is asked in the
//! background, and nothing waits for it but a command that can't do without.
//! Its answer leaves this module only as a hash.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::blobs::BlobHash;
use crate::cloning::VoiceClone;
use crate::jobs::JobFailure;
use crate::provider_keys::ProviderKeys;
use crate::providers::{Provider, ProviderFuture, ProviderId, ProviderRegistry};
use crate::routing::{Circumstances, Reach, RoutingPolicy};
use crate::voice::ProviderVoice;
use crate::writer::WriterClient;

/// How long a question that got no answer, or not the one hoped for, isn't
/// asked again.
const AGAIN_AFTER: Duration = Duration::from_secs(2);

/// An account as its Provider knows it. It is the user's, so like a Provider
/// Key it can't be serialized, and its `Debug` form hides it.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountId(String);

impl AccountId {
    pub fn new(id: impl Into<String>) -> AccountId {
        AccountId(id.into())
    }

    /// What is kept of it, as an account with `provider`.
    pub(crate) fn hash(&self, provider: &ProviderId) -> AccountHash {
        let keyed = serde_json::to_vec(&("account", 1, provider, &self.0));
        AccountHash(BlobHash::of(&keyed.expect("plain data serialises")))
    }
}

impl fmt::Debug for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccountId(..)")
    }
}

/// Tells one account with a Provider from another without naming either.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct AccountHash(pub BlobHash);

/// Why a Provider didn't say which account the Provider Key is for.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccountError {
    /// The key may not read that: it lacks `permission`, as the Provider
    /// calls it.
    #[error("the Provider Key lacks the permission {permission:?}")]
    NotAllowed { permission: String },
    /// There was no answer that says, for `reason`.
    #[error("{reason}")]
    Unanswered { reason: String },
}

/// What is known of the account that a Provider Key is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "known", rename_all = "snake_case")]
pub enum KeyAccount {
    /// It is this one.
    As { account: AccountHash },
    /// The key may not read which one it is: it lacks `permission`.
    NotAllowed { permission: String },
}

/// What is known of each Provider's. One that isn't here is yet to be learned.
pub type KnownAccounts = BTreeMap<ProviderId, KeyAccount>;

/// The clones that a Provider keeps in the user's account with it. Nothing it
/// does is a Job or costs anything.
pub trait VoiceCloner: Send + Sync {
    /// The account that the Provider Key is for, as of now.
    fn account(&self) -> ProviderFuture<'_, Result<AccountId, AccountError>>;
    /// Whether `voice`, a clone that had to be verified, may be used by now.
    fn is_verified<'a>(
        &'a self,
        voice: &'a ProviderVoice,
    ) -> ProviderFuture<'a, Result<bool, JobFailure>>;
    /// Deletes `voice`, a clone, from the account for good. One that isn't
    /// there any more counts as deleted.
    fn remove<'a>(&'a self, voice: &'a ProviderVoice)
    -> ProviderFuture<'a, Result<(), JobFailure>>;
}

/// Asks Providers about accounts and clones, on a thread of its own.
pub(crate) struct AccountWatch {
    asker: Arc<Asker>,
    stop: Arc<Notify>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

struct Asker {
    providers: Arc<ProviderRegistry>,
    keys: Arc<ProviderKeys>,
    questions: Mutex<Questions>,
}

#[derive(Default)]
struct Questions {
    /// Those yet to be asked, the first one being asked right now.
    open: VecDeque<Question>,
    /// Those asked in vain, and when.
    in_vain: Vec<(Question, Instant)>,
}

#[derive(Clone)]
enum Question {
    /// Which account this Provider's key is for.
    Account(ProviderId),
    /// Whether a clone is verified by now, for the project that has it.
    Verified(ProviderVoice, WriterClient),
}

impl Question {
    fn is(&self, other: &Question) -> bool {
        match (self, other) {
            (Question::Account(one), Question::Account(other)) => one == other,
            (Question::Verified(one, of), Question::Verified(other, its)) => {
                one == other && of.is_of(its)
            }
            _ => false,
        }
    }
}

impl AccountWatch {
    pub(crate) fn new(providers: Arc<ProviderRegistry>, keys: Arc<ProviderKeys>) -> AccountWatch {
        AccountWatch {
            asker: Arc::new(Asker {
                providers,
                keys,
                questions: Mutex::default(),
            }),
            stop: Arc::default(),
            thread: Mutex::default(),
        }
    }

    /// Starts asking what isn't known of `clones`, those of the project of
    /// `writer`, if its `policy` lets anybody be asked. It returns at once.
    pub(crate) fn look(
        &self,
        clones: &[VoiceClone],
        policy: &RoutingPolicy,
        circumstances: &Circumstances,
        writer: &WriterClient,
    ) {
        if policy.reach != Reach::Any {
            return;
        }
        let questions = clones.iter().filter_map(|clone| {
            let provider = &clone.voice.provider;
            if circumstances.without_key.contains_key(provider) {
                return None;
            }
            match circumstances.accounts.get(provider) {
                None => Some(Question::Account(provider.clone())),
                Some(KeyAccount::As { account })
                    if !clone.verified && *account == clone.account =>
                {
                    Some(Question::Verified(clone.voice.clone(), writer.clone()))
                }
                Some(_) => None,
            }
        });
        if self.asker.note(questions.collect()) {
            self.start();
        }
    }

    /// Starts the thread, which has ended or never was.
    fn start(&self) {
        let (asker, stop) = (self.asker.clone(), self.stop.clone());
        let spawned = std::thread::Builder::new()
            .name("studio-accounts".to_owned())
            .spawn(move || asker.ask(&stop));
        match spawned {
            Ok(thread) => *lock(&self.thread) = Some(thread),
            // Until the next look they stay unknown.
            Err(_) => lock(&self.asker.questions).open.clear(),
        }
    }
}

impl Drop for AccountWatch {
    fn drop(&mut self) {
        self.stop.notify_one();
        if let Some(thread) = lock(&self.thread).take() {
            let _ = thread.join();
        }
    }
}

impl Asker {
    /// Adds `new` questions to the open ones. Says whether nobody is asking
    /// any, so that somebody has to start.
    fn note(&self, new: Vec<Question>) -> bool {
        let mut questions = lock(&self.questions);
        let is_idle = questions.open.is_empty();
        let in_vain = &mut questions.in_vain;
        in_vain.retain(|(_, since)| since.elapsed() < AGAIN_AFTER);
        for question in new {
            let asked = questions.in_vain.iter().map(|(asked, _)| asked);
            if !asked
                .chain(&questions.open)
                .any(|asked| asked.is(&question))
            {
                questions.open.push_back(question);
            }
        }
        is_idle && !questions.open.is_empty()
    }

    /// Asks the open questions until there are none left, or until told to
    /// `stop`.
    fn ask(&self, stop: &Notify) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let Ok(runtime) = runtime else {
            lock(&self.questions).open.clear();
            return;
        };
        let mut is_stopped = false;
        loop {
            let first = lock(&self.questions).open.front().cloned();
            let Some(question) = first.filter(|_| !is_stopped) else {
                break;
            };
            let found = self.answer(&question, |asking| {
                runtime.block_on(async {
                    tokio::select! {
                        biased;
                        () = stop.notified() => {
                            is_stopped = true;
                            None
                        }
                        answer = asking => Some(answer),
                    }
                })
            });
            let mut questions = lock(&self.questions);
            questions.open.pop_front();
            if !found {
                questions.in_vain.push((question, Instant::now()));
            }
            if questions.open.is_empty() {
                // Held, so that whoever adds one next knows to start again.
                break;
            }
        }
        // A store that is waiting for the user to unlock it isn't waited for.
        runtime.shutdown_background();
    }

    /// Has `question` answered by what `wait` waits for, and passes it on.
    /// Says whether that was of any use.
    fn answer(&self, question: &Question, mut wait: impl FnMut(Asking) -> Option<Answer>) -> bool {
        match question {
            Question::Account(provider) => self
                .keys
                .learn_account(provider, |provider| {
                    match wait(Box::pin(async move {
                        Answer::Account(account_of(&*provider).await)
                    })) {
                        Some(Answer::Account(answer)) => Some(answer),
                        _ => None,
                    }
                })
                .is_ok(),
            Question::Verified(voice, writer) => {
                let Some(provider) = self.providers.provider(&voice.provider) else {
                    return false;
                };
                let asked = voice.clone();
                let answer = wait(Box::pin(async move {
                    Answer::Verified(match provider.cloner() {
                        Some(cloner) => cloner.is_verified(&asked).await.unwrap_or(false),
                        None => false,
                    })
                }));
                // A project that has closed asks again once it is open.
                matches!(answer, Some(Answer::Verified(true)))
                    && writer.clone_is_verified(voice.clone()).is_ok()
            }
        }
    }
}

/// A question on its way.
type Asking = ProviderFuture<'static, Answer>;

enum Answer {
    Account(Result<AccountId, AccountError>),
    Verified(bool),
}

/// Which account the key of `provider` is for, if it has any.
pub(crate) async fn account_of(provider: &dyn Provider) -> Result<AccountId, AccountError> {
    match provider.cloner() {
        Some(cloner) => cloner.account().await,
        None => Err(AccountError::Unanswered {
            reason: "the Provider clones no voices".to_owned(),
        }),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every update is a single insert, remove or take.
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hash_tells_accounts_apart_and_names_none() {
        let (one, other) = (ProviderId("one".to_owned()), ProviderId("other".to_owned()));
        let hash = |id: &str, provider: &ProviderId| AccountId::new(id).hash(provider);

        assert_eq!(hash("ada", &one), hash("ada", &one));
        assert_ne!(hash("ada", &one), hash("bo", &one));
        assert_ne!(hash("ada", &one), hash("ada", &other));
        assert!(!format!("{:?}", hash("ada", &one)).contains("ada"));
        assert_eq!(format!("{:?}", AccountId::new("ada")), "AccountId(..)");
    }
}
