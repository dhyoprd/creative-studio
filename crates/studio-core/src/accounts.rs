//! Which account of a Provider the user's Provider Key is for (ADR-0027): a
//! clone exists only in the one that made it. The Provider is asked in the
//! background, and nothing waits for it but a command that can't do without.
//! Its adapter says it as a hash, so the core never has the account's id.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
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
use crate::voice::{ProviderVoice, ReadyMadeVoice};
use crate::writer::WriterClient;

/// How long a question is left alone after an answer that didn't settle it,
/// whoever wants to know. By itself it is asked again after this at first, and
/// after twice as long each time.
const AGAIN_AFTER: Duration = Duration::from_secs(2);
/// The longest it waits between two times.
const LONGEST_WAIT: Duration = Duration::from_secs(60);
/// How often in a row it is asked with nobody looking.
const MOST_TRIES: u32 = 10;
/// How long a clone that may be used counts as such before its Provider is
/// asked again. The user can delete it there at any time.
const READY_FOR: Duration = Duration::from_secs(60);

/// Tells one account with a Provider from another without naming either.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct AccountHash(pub BlobHash);

impl AccountHash {
    /// That of the account that `provider` calls `id`. An adapter makes it as
    /// soon as it reads the id, which is the user's and goes no further: into
    /// no error, log or handle.
    pub fn of(provider: &ProviderId, id: &str) -> AccountHash {
        let keyed = serde_json::to_vec(&("account", 1, provider, id));
        AccountHash(BlobHash::of(&keyed.expect("plain data serialises")))
    }
}

/// Why a Provider didn't say which account the Provider Key is for, or how a
/// clone in it stands.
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
    As {
        account: AccountHash,
        /// The permission that the key lacks to read how a clone stands in it,
        /// as far as anybody asked.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clones_need: Option<String>,
    },
    /// The key may not read which one it is: it lacks `permission`.
    NotAllowed { permission: String },
}

/// What is known of each Provider's. One that isn't here is yet to be learned.
pub type KnownAccounts = BTreeMap<ProviderId, KeyAccount>;

/// How a clone stands in the account that has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloneState {
    /// It may be used.
    Ready,
    /// The Provider wants the user to prove first that they may use it.
    Unverified,
    /// It isn't there any more: somebody deleted it at the Provider.
    Gone,
}

/// The clones that a Provider keeps in the user's account with it. Nothing it
/// does is a Job or costs anything.
pub trait VoiceCloner: Send + Sync {
    /// The account that the Provider Key is for, as of now.
    fn account(&self) -> ProviderFuture<'_, Result<AccountHash, AccountError>>;
    /// How `voice`, a clone in `account`, stands by now. That has to be the
    /// account that the key it asks with is for.
    fn state<'a>(
        &'a self,
        voice: &'a ProviderVoice,
        account: AccountHash,
    ) -> ProviderFuture<'a, Result<CloneState, AccountError>>;
    /// Deletes `voice`, a clone, for good from `account`, which has to be the
    /// one that the key it does so with is for. One that isn't there any more
    /// counts as deleted.
    fn remove<'a>(
        &'a self,
        voice: &'a ProviderVoice,
        account: AccountHash,
    ) -> ProviderFuture<'a, Result<(), JobFailure>>;
}

/// The ready-made voices a Provider offers and their preview samples. Nothing
/// it does is a Job or costs anything.
pub trait VoiceDirectory: Send + Sync {
    /// Lists the ready-made voices the current key can use.
    fn list_voices(&self) -> ProviderFuture<'_, Result<Vec<ReadyMadeVoice>, JobFailure>>;
    /// Fetches the preview sample of `voice` into `dir` (never an Asset in any
    /// project), returning the written file path.
    fn fetch_sample<'a>(
        &'a self,
        voice: &'a ProviderVoice,
        dir: &'a Path,
    ) -> ProviderFuture<'a, Result<PathBuf, JobFailure>>;
}

/// Asks Providers about accounts and clones, on a thread of its own.
pub(crate) struct AccountWatch {
    asker: Arc<Asker>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

struct Asker {
    providers: Arc<ProviderRegistry>,
    keys: Arc<ProviderKeys>,
    open: Mutex<Open>,
    /// Woken when a question may be due sooner than it was, or when the engine
    /// closes.
    woken: Notify,
}

#[derive(Default)]
struct Open {
    questions: Vec<Pending>,
    /// The clones that may be used, and since when that is known.
    ready: HashMap<ProviderVoice, Instant>,
    /// The clones that weren't there the last time. One that was only just made
    /// may not show yet, so that is asked twice.
    missing: HashSet<ProviderVoice>,
    /// Whether the thread runs that asks them.
    is_asking: bool,
    /// Whether the engine closes.
    is_closed: bool,
}

struct Pending {
    question: Question,
    due: Instant,
    tries: u32,
}

#[derive(Clone)]
enum Question {
    /// Which account this Provider's key is for.
    Account(ProviderId),
    /// How a clone in this account stands, for the project that has it.
    Clone(ProviderVoice, AccountHash, WriterClient),
}

impl Question {
    fn is(&self, other: &Question) -> bool {
        match (self, other) {
            (Question::Account(one), Question::Account(other)) => one == other,
            (Question::Clone(one, _, of), Question::Clone(other, _, its)) => {
                one == other && of.is_of(its)
            }
            _ => false,
        }
    }
}

impl Open {
    /// Adds `question`, or has it asked soon if it waits already.
    fn add(&mut self, question: Question, now: Instant) {
        let waiting = self.questions.iter_mut();
        match waiting.into_iter().find(|p| p.question.is(&question)) {
            Some(pending) => {
                pending.due = pending.due.min(now + AGAIN_AFTER);
                pending.tries = pending.tries.min(1);
            }
            None => self.questions.push(Pending {
                question,
                due: now,
                tries: 0,
            }),
        }
    }

    /// Whether `clone`, which was of use the last time, has to be asked about.
    fn is_stale(&self, clone: &ProviderVoice, now: Instant) -> bool {
        let known = self.ready.get(clone);
        known.is_none_or(|&since| now.saturating_duration_since(since) >= READY_FOR)
    }

    /// Notes the `state` of `clone`, and says whether that settles it.
    fn heard(&mut self, clone: &ProviderVoice, state: CloneState, now: Instant) -> bool {
        let was_missing = self.missing.remove(clone);
        self.ready.remove(clone);
        match state {
            CloneState::Ready => {
                self.ready.insert(clone.clone(), now);
                true
            }
            CloneState::Unverified => false,
            CloneState::Gone => {
                if !was_missing {
                    self.missing.insert(clone.clone());
                }
                was_missing
            }
        }
    }

    /// The question to ask next, and when.
    fn next(&self) -> Option<(Question, Instant)> {
        let first = self.questions.iter().min_by_key(|pending| pending.due)?;
        Some((first.question.clone(), first.due))
    }

    /// `question` was asked, which may have `settled` it.
    fn asked(&mut self, question: &Question, settled: bool, now: Instant) {
        self.questions.retain_mut(|pending| {
            if !pending.question.is(question) {
                return true;
            }
            let wait = AGAIN_AFTER * 2_u32.saturating_pow(pending.tries);
            pending.due = now + wait.min(LONGEST_WAIT);
            pending.tries += 1;
            !settled && pending.tries < MOST_TRIES
        });
    }
}

impl AccountWatch {
    pub(crate) fn new(providers: Arc<ProviderRegistry>, keys: Arc<ProviderKeys>) -> AccountWatch {
        AccountWatch {
            asker: Arc::new(Asker {
                providers,
                keys,
                open: Mutex::default(),
                woken: Notify::new(),
            }),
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
        let now = Instant::now();
        let mut open = lock(&self.asker.open);
        let questions = clones.iter().filter_map(|clone| {
            let provider = &clone.voice.provider;
            if circumstances.without_key.contains_key(provider) {
                return None;
            }
            match circumstances.accounts.get(provider) {
                // What a key may do can be changed at its Provider.
                None | Some(KeyAccount::NotAllowed { .. }) => {
                    Some(Question::Account(provider.clone()))
                }
                Some(KeyAccount::As { account, .. }) => {
                    let asks = *account == clone.account
                        && (!clone.verified || open.is_stale(&clone.voice, now));
                    asks.then(|| Question::Clone(clone.voice.clone(), *account, writer.clone()))
                }
            }
        });
        let questions = Vec::from_iter(questions);
        if questions.is_empty() {
            return;
        }
        for question in questions {
            open.add(question, now);
        }
        if open.is_asking {
            self.asker.woken.notify_one();
            return;
        }
        let asker = self.asker.clone();
        let spawned = std::thread::Builder::new()
            .name("studio-accounts".to_owned())
            .spawn(move || asker.ask());
        // Without a thread they stay open until the next look.
        if let Ok(thread) = spawned {
            open.is_asking = true;
            drop(open);
            *lock(&self.thread) = Some(thread);
        }
    }
}

impl Drop for AccountWatch {
    fn drop(&mut self) {
        lock(&self.asker.open).is_closed = true;
        self.asker.woken.notify_one();
        if let Some(thread) = lock(&self.thread).take() {
            let _ = thread.join();
        }
    }
}

impl Asker {
    /// Asks the open questions, each when it is due, until there are none left
    /// or the engine closes.
    fn ask(&self) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let Ok(runtime) = runtime else {
            lock(&self.open).is_asking = false;
            return;
        };
        loop {
            let (question, due) = {
                let mut open = lock(&self.open);
                let next = open.next().filter(|_| !open.is_closed);
                let Some(next) = next else {
                    // Held, so that whoever adds one next knows to start again.
                    open.is_asking = false;
                    break;
                };
                next
            };
            if due > Instant::now() {
                runtime.block_on(async {
                    tokio::select! {
                        () = self.woken.notified() => {}
                        () = tokio::time::sleep_until(due.into()) => {}
                    }
                });
                continue;
            }
            let settled = self.is_settled(&question, &runtime);
            lock(&self.open).asked(&question, settled, Instant::now());
        }
        // A store that is waiting for the user to unlock it isn't waited for.
        runtime.shutdown_background();
    }

    /// Asks `question` and passes the answer on. Says whether there is no more
    /// to ask.
    fn is_settled(&self, question: &Question, runtime: &tokio::runtime::Runtime) -> bool {
        match question {
            Question::Account(provider) => {
                let learned = self.keys.learn_account(provider, |provider| {
                    self.wait(runtime, async move { account_of(&*provider).await })
                });
                matches!(learned, Ok(KeyAccount::As { .. }))
            }
            Question::Clone(voice, account, writer) => {
                let Some(provider) = self.providers.provider(&voice.provider) else {
                    return true;
                };
                let asked = async { Some(provider.cloner()?.state(voice, *account).await) };
                let state = match self.wait(runtime, asked).flatten() {
                    Some(Ok(state)) => {
                        self.keys.may_read_clones(&voice.provider, *account, None);
                        state
                    }
                    Some(Err(AccountError::NotAllowed { permission })) => {
                        let lacks = Some(permission);
                        self.keys.may_read_clones(&voice.provider, *account, lacks);
                        return false;
                    }
                    Some(Err(AccountError::Unanswered { .. })) | None => return false,
                };
                let is_settled = lock(&self.open).heard(voice, state, Instant::now());
                // A project that has closed asks again once it is open.
                let _ = match state {
                    CloneState::Ready => writer.clone_is_verified(voice.clone(), true),
                    CloneState::Unverified => writer.clone_is_verified(voice.clone(), false),
                    CloneState::Gone if is_settled => writer.clone_is_gone(voice.clone()),
                    CloneState::Gone => Ok(()),
                };
                is_settled
            }
        }
    }

    /// What comes of `asking`, or `None` if the engine closes first.
    fn wait<T>(
        &self,
        runtime: &tokio::runtime::Runtime,
        asking: impl Future<Output = T>,
    ) -> Option<T> {
        runtime.block_on(async {
            let closed = async {
                while !lock(&self.open).is_closed {
                    self.woken.notified().await;
                }
            };
            tokio::select! {
                biased;
                () = closed => None,
                answer = asking => Some(answer),
            }
        })
    }
}

/// Which account the key of `provider` is for, if it has any.
pub(crate) async fn account_of(provider: &dyn Provider) -> Result<AccountHash, AccountError> {
    match provider.cloner() {
        Some(cloner) => cloner.account().await,
        None => Err(AccountError::Unanswered {
            reason: "the Provider clones no voices".to_owned(),
        }),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // No update can panic half-way.
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(id: &str) -> ProviderId {
        ProviderId(id.to_owned())
    }

    #[test]
    fn a_hash_tells_accounts_apart_and_names_none() {
        let (one, other) = (provider("one"), provider("other"));

        assert_eq!(AccountHash::of(&one, "ada"), AccountHash::of(&one, "ada"));
        assert_ne!(AccountHash::of(&one, "ada"), AccountHash::of(&one, "bo"));
        assert_ne!(AccountHash::of(&one, "ada"), AccountHash::of(&other, "ada"));
        assert!(!format!("{:?}", AccountHash::of(&one, "ada")).contains("ada"));
    }

    #[test]
    fn a_clone_is_gone_only_once_it_is_missing_twice_in_a_row() {
        let mut open = Open::default();
        let clone = ProviderVoice {
            provider: provider("one"),
            set: None,
            voice_id: "ada".to_owned(),
        };
        let now = Instant::now();

        assert!(!open.heard(&clone, CloneState::Gone, now));
        assert!(open.heard(&clone, CloneState::Ready, now));
        assert!(!open.is_stale(&clone, now));
        assert!(!open.heard(&clone, CloneState::Gone, now));
        assert!(open.is_stale(&clone, now));
        assert!(open.heard(&clone, CloneState::Gone, now));
    }

    #[test]
    fn a_question_is_asked_ever_less_often_until_somebody_looks_again() {
        let mut open = Open::default();
        let question = Question::Account(provider("one"));
        let mut now = Instant::now();
        open.add(question.clone(), now);

        let mut waits = Vec::new();
        while let Some((_, due)) = open.next() {
            waits.push((due - now).as_secs());
            now = due;
            open.asked(&question, false, now);
        }
        assert_eq!(waits, [0, 2, 4, 8, 16, 32, 60, 60, 60, 60]);

        // Somebody who looks needn't wait out the longest wait.
        open.add(question.clone(), now);
        for _ in 0..6 {
            open.asked(&question, false, now);
        }
        open.add(question.clone(), now);
        assert_eq!(open.next().unwrap().1, now + AGAIN_AFTER);
        open.add(Question::Account(provider("other")), now);
        assert_eq!(open.next().unwrap().1, now, "another is asked at once");
        open.asked(&question, true, now);
        assert_eq!(open.questions.len(), 1);
    }
}
