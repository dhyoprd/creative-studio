//! Cloning a Voice (ADR-0027): a Job outside any Run has a Provider make a
//! voice of its own from the sounds of one. What it makes is a clone, which
//! stays in the user's account with the Provider, and a binding of the Voice
//! to it, which is the user's to undo. A clone is of use only with the account
//! it was made in, and only once its Provider lets it be used.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::accounts::{AccountHash, KeyAccount, KnownAccounts};
use crate::api::Event;
use crate::compile::{CacheKey, CompileWarning, DagNode};
use crate::error::Error;
use crate::events::EventBus;
use crate::exec::{ExecError, GivesUp, Supervisor};
use crate::fallback::{Ask, Asks, Fallbacks};
use crate::fitting::Wishes;
use crate::in_flight::{StopFlag, Stopped};
use crate::job_layer::JobOrder;
use crate::jobs::{FailureKind, JobRequest, VoiceSource};
use crate::ledger::{JobRecord, JobState};
use crate::model::{Project, ProjectId};
use crate::pricing::{Estimate, Extent};
use crate::providers::{Capability, EndpointDescriptor, ProviderId};
use crate::routing::{Circumstances, Rejection, Router, RoutingError};
use crate::run::NodeEnv;
use crate::speech::SpeechWish;
use crate::voice::{ProviderVoice, VoiceBinding, VoiceId, VoiceMade};

/// How long a project that closes waits for those who submit its clones. They
/// only have to notice.
const CLOSING_PATIENCE: Duration = Duration::from_secs(10);

/// A voice that a Provider made for one of the project's Voices, as long as the
/// user's account with it has it. Neither undo nor deleting the Voice takes it
/// from there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VoiceClone {
    #[serde(flatten)]
    pub voice: ProviderVoice,
    /// The account that has it.
    pub account: AccountHash,
    /// What the Voice was called when it was cloned, which is also the clone's
    /// name at its Provider.
    pub name: String,
    /// Whether the Provider lets it be used. Some want the user to prove first
    /// that they may.
    pub verified: bool,
    /// The Voice whose sounds it was made from, which may be deleted by now.
    pub cloned_from: VoiceId,
}

/// A [`VoiceClone`], and whether it can be used now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloneStanding {
    #[serde(flatten)]
    pub clone: VoiceClone,
    /// Why it can't be. `None` if it can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<CloneGap>,
}

/// Why a clone counts as if there were none.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "gap", rename_all = "snake_case")]
pub enum CloneGap {
    /// The Provider Key is for another account than the one that has it.
    #[error("it was made in another account than the one the Provider Key is for")]
    OtherAccount,
    /// Nobody knows yet which account the Provider Key is for.
    #[error("it isn't known yet which account the Provider Key is for")]
    AccountUnknown,
    /// The Provider Key may not read which account it is for.
    #[error(
        "the Provider Key may not read which account it is for, as it lacks the permission \
         {permission:?}"
    )]
    AccountNotAllowed { permission: String },
    /// The Provider wants it verified before it is used.
    #[error("the Provider wants it verified first")]
    Unverified,
    /// The Provider wants it verified, and the Provider Key may not read whether
    /// it is by now.
    #[error(
        "the Provider wants it verified first, and the Provider Key may not read whether it is, \
         as it lacks the permission {permission:?}"
    )]
    VerificationNotAllowed { permission: String },
    /// It was removed from the account, by the user here or at the Provider.
    #[error("it was removed from the account")]
    Removed,
}

impl CloneGap {
    /// Whether only another clone helps.
    pub fn needs_another_clone(&self) -> bool {
        matches!(self, CloneGap::OtherAccount | CloneGap::Removed)
    }

    /// Why the clone that a Voice is bound to by `binding` can't be used, going
    /// by the project's `clones` and by what is known of the `accounts`. `None`
    /// if it can, as every ready-made voice can.
    pub(crate) fn of(
        binding: &VoiceBinding,
        clones: &[VoiceClone],
        accounts: &KnownAccounts,
    ) -> Option<CloneGap> {
        if binding.made == VoiceMade::ReadyMade {
            return None;
        }
        let clone = clones.iter().find(|clone| clone.voice == binding.voice);
        clone.map_or(Some(CloneGap::Removed), |clone| clone.gap(accounts))
    }
}

impl VoiceClone {
    fn gap(&self, accounts: &KnownAccounts) -> Option<CloneGap> {
        match accounts.get(&self.voice.provider) {
            None => Some(CloneGap::AccountUnknown),
            Some(KeyAccount::NotAllowed { permission }) => Some(CloneGap::AccountNotAllowed {
                permission: permission.clone(),
            }),
            Some(KeyAccount::As { account, .. }) if *account != self.account => {
                Some(CloneGap::OtherAccount)
            }
            Some(KeyAccount::As { .. }) if self.verified => None,
            Some(KeyAccount::As { clones_need, .. }) => Some(match clones_need.clone() {
                Some(permission) => CloneGap::VerificationNotAllowed { permission },
                None => CloneGap::Unverified,
            }),
        }
    }

    pub(crate) fn standing(&self, accounts: &KnownAccounts) -> CloneStanding {
        CloneStanding {
            clone: self.clone(),
            gap: self.gap(accounts),
        }
    }
}

/// What a Provider says it made of a Voice's sounds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MadeClone {
    /// Its own id of the clone.
    pub voice_id: String,
    /// The account it is in: that of the very key that the request was sent
    /// with, as the user may have set another since.
    pub account: AccountHash,
    /// Whether it may be used right away. If not,
    /// [`VoiceCloner::state`](crate::VoiceCloner::state) says when.
    pub verified: bool,
}

/// What a Job clones, as its ledger has it: all there is to know of the clone
/// before its Provider has made it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobCloning {
    /// The Voice to bind to it, which may be deleted by now.
    pub voice: VoiceId,
    /// What the Voice was called.
    pub name: String,
    pub provider: ProviderId,
    /// Which of the Provider's sets of voices it goes into.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set: Option<String>,
}

impl JobCloning {
    pub(crate) fn made(self, made: MadeClone) -> VoiceClone {
        VoiceClone {
            voice: ProviderVoice {
                provider: self.provider,
                set: self.set,
                voice_id: made.voice_id,
            },
            account: made.account,
            name: self.name,
            verified: made.verified,
            cloned_from: self.voice,
        }
    }
}

/// How cloning a Voice ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum CloningOutcome {
    /// The project has the clone, and the Voice is bound to it if it is still
    /// there and nobody cancelled the Job.
    Succeeded,
    /// There is no clone that the project knows of, for `reason`. `failure` is
    /// what went wrong with the Job, if that is why and a kind fits.
    Failed {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failure: Option<FailureKind>,
    },
    /// Its Job was cancelled, and the Provider made none.
    Cancelled,
}

impl CloningOutcome {
    /// How cloning a Voice ended by `job`, if that did and is over.
    pub(crate) fn of(job: &JobRecord) -> Option<CloningOutcome> {
        job.cloning.as_ref()?;
        match job.state {
            JobState::Submitting | JobState::Submitted => None,
            JobState::Succeeded => Some(CloningOutcome::Succeeded),
            JobState::Cancelled => Some(CloningOutcome::Cancelled),
            JobState::Failed | JobState::Expired | JobState::Unknown => {
                let why = job.error.as_ref();
                let untold = || "nobody knows what became of its Job".to_owned();
                Some(CloningOutcome::Failed {
                    reason: why.map_or_else(untold, ToString::to_string),
                    failure: why.and_then(|why| why.kind),
                })
            }
        }
    }
}

/// Why a Voice can't be cloned, or a clone not be removed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "why", rename_all = "snake_case")]
pub enum CloneRefusal {
    #[error("the Voice has no recording to clone: add one")]
    NoReferences,
    #[error("the Voice is being cloned already")]
    UnderWay,
    /// No Endpoint can. `rejected` says why of each that clones voices.
    #[error("{}", no_endpoint(rejected))]
    NoEndpoint { rejected: Vec<Rejection> },
    /// The Provider Key may not read which account it is for, and a clone is
    /// of no use to who doesn't know that.
    #[error(
        "the Provider Key of {} may not read which account it is for: give it the permission \
         {permission:?}",
        provider.0
    )]
    AccountNotAllowed {
        provider: ProviderId,
        permission: String,
    },
    /// The Provider didn't say which account the Provider Key is for.
    #[error("{} doesn't say which account the Provider Key is for: {reason}", provider.0)]
    AccountUnknown {
        provider: ProviderId,
        reason: String,
    },
    /// The clone is in another account than the one the Provider Key is for.
    #[error("the clone is in another account than the one the Provider Key is for")]
    OtherAccount,
    /// The project keeps to this machine, by its Routing Policy.
    #[error("the project's Routing Policy lets nothing go to a Provider")]
    Offline,
    /// The Provider didn't remove the clone.
    #[error("the Provider didn't remove the clone: {reason}")]
    NotRemoved { reason: String },
}

fn no_endpoint(rejected: &[Rejection]) -> String {
    let why = rejected
        .iter()
        .map(|r| format!("{}: {}", r.endpoint, r.reason));
    let why: Vec<String> = why.collect();
    match why.is_empty() {
        true => "there is no Endpoint that clones voices".to_owned(),
        false => format!("no Endpoint can clone the Voice: {}", why.join("; ")),
    }
}

impl From<CloneRefusal> for Error {
    fn from(why: CloneRefusal) -> Error {
        Error::CloneRefused { why }
    }
}

/// All that there is to do to clone a Voice, at the Endpoint chosen for it.
pub(crate) struct Plan {
    /// The Job as Run acceptance and the Job layer know Jobs: by a Node, which
    /// no Node Graph has.
    pub(crate) node: DagNode,
    pub(crate) endpoint: EndpointDescriptor,
    /// What Routing was asked for, in case the price changes.
    ask: Ask,
    pub(crate) of: JobCloning,
}

impl Plan {
    /// Chooses among `endpoints`, or only those of `provider`, for the Voice
    /// `id` of `project`.
    pub(crate) fn new(
        project: &Project,
        id: VoiceId,
        provider: Option<&ProviderId>,
        mut endpoints: Vec<EndpointDescriptor>,
        circumstances: &Circumstances,
    ) -> Result<Plan, Error> {
        let voice = project.voice(id)?;
        if voice.references.is_empty() {
            return Err(CloneRefusal::NoReferences.into());
        }
        let mut offered = project
            .voice_on_offer(voice, &circumstances.accounts)
            .map_err(|asset| Error::AssetNotFound { asset })?;
        // It isn't to speak, so what it speaks with by now doesn't matter.
        (offered.bindings, offered.absent) = (Vec::new(), Vec::new());
        endpoints.retain(|endpoint| provider.is_none_or(|only| endpoint.provider == *only));
        let wishes = Wishes {
            speech: Some(SpeechWish {
                voice: Some(offered.wish()),
                ..SpeechWish::default()
            }),
            ..Wishes::default()
        };
        let router = Router {
            policy: &project.routing_policy,
            endpoints: &endpoints,
            circumstances,
        };
        let routed = router.route(Capability::VoiceClone, None, false, &wishes);
        let routed = routed.map_err(|error| CloneRefusal::NoEndpoint {
            rejected: match error {
                RoutingError::NoEligibleEndpoint(rejected) => rejected,
                // Only a pinned Node can come to these.
                RoutingError::UnknownEndpoint(_)
                | RoutingError::PinLacksCapability(_)
                | RoutingError::PinRuledOut(..)
                | RoutingError::PinnedModelRuledOut(..) => Vec::new(),
            },
        })?;
        let fitted = routed.quote.fitted.voice.as_ref();
        let fitted = fitted.expect("a Voice was wished for");
        let (told, mut warnings) = offered.told(fitted);
        warnings.extend(routed.warnings);
        let media = told
            .sent()
            .iter()
            .filter_map(|sent| project.asset(sent.asset).ok());
        let is_users = media.into_iter().any(|asset| asset.user_media);
        let (endpoint, cost) = (routed.endpoint.clone(), routed.quote.cost);
        // By its key the ledger knows an earlier Job that came to the same, and
        // nothing else: no two clones are one.
        let heard = told.sent().iter().map(|sent| (sent.media.blob, sent.range));
        let heard = Vec::from_iter(heard);
        let key = CacheKey::of(&("clone", 1, &endpoint.id, &voice.name, heard));
        let node = DagNode {
            voice: Some(told),
            takes_user_media: is_users,
            makes_user_media: is_users,
            warnings,
            rejected: routed.rejected,
            ..DagNode::outside_a_graph("clone_voice", endpoint, cost, key)
        };
        let ask = Ask {
            key,
            capability: Capability::VoiceClone,
            pin: None,
            allow_other_models: false,
            wishes,
            made: Extent::default(),
            feeds: None,
        };
        let own_voices = routed.endpoint.limits.speech.own_voices.as_ref();
        Ok(Plan {
            of: JobCloning {
                voice: id,
                name: voice.name.clone(),
                provider: routed.endpoint.provider.clone(),
                set: own_voices.and_then(|set| set.name.clone()),
            },
            endpoint: routed.endpoint,
            node,
            ask,
        })
    }

    pub(crate) fn cost(&self) -> Estimate {
        self.node.cost.unwrap_or_default()
    }

    pub(crate) fn warnings(&self) -> &[CompileWarning] {
        &self.node.warnings
    }

    /// Submits the Job. `supervisor` leaves it once the ledger has it.
    fn submit(&self, env: &NodeEnv, supervisor: &Submitter) -> Result<(), ExecError> {
        let (voice, endpoint) = (self.node.voice.as_ref(), &self.endpoint);
        let voice = voice.ok_or_else(|| ExecError::failed("there is no Voice"))?;
        let VoiceSource::References(references) = env.told_voice(voice, supervisor)? else {
            return Err(ExecError::failed("the Voice has no sounds to clone"));
        };
        let asks = Asks([(self.node.id, self.ask.clone())].into());
        let order = JobOrder {
            node: &self.node,
            endpoint,
            fallbacks: &Fallbacks::new(),
            asks: Some(&asks),
            request: JobRequest::VoiceClone {
                name: self.of.name.clone(),
                references,
            },
            ports: Vec::new(),
            live: None,
        };
        let submitted = env.run_job(order, Estimate::default(), supervisor);
        submitted.map(drop).map_err(|error| error.error)
    }
}

/// The Voices whose cloning is being submitted, each on a thread of its own.
/// From then on the ledger has the Job, and says how it ends.
#[derive(Default)]
pub(crate) struct Clonings {
    /// Each is told by its flag that it was cancelled, or its project closes.
    live: Mutex<BTreeMap<(ProjectId, VoiceId), StopFlag>>,
    ended: Condvar,
}

/// Whoever submits the Job of a clone. It waits for a slot and the like, but
/// not for the Job.
struct Submitter {
    stopped: StopFlag,
    /// Whether the ledger has the Job.
    is_recorded: AtomicBool,
}

impl Submitter {
    fn is_recorded(&self) -> bool {
        self.is_recorded.load(Ordering::SeqCst)
    }
}

impl Supervisor for Submitter {
    fn is_cancelled(&self) -> bool {
        self.is_recorded() || self.stopped.get().is_some()
    }

    fn gives_up_its_job(&self) -> bool {
        false
    }

    fn gives_up(&self) -> GivesUp {
        Box::new(|| false)
    }

    fn recorded(&self) {
        self.is_recorded.store(true, Ordering::SeqCst);
    }
}

impl Clonings {
    fn live(&self) -> MutexGuard<'_, BTreeMap<(ProjectId, VoiceId), StopFlag>> {
        // Every update is a single insert, remove or flag.
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether the Job that clones `voice` of `project` is yet to be in the
    /// ledger.
    pub(crate) fn is_submitting(&self, project: ProjectId, voice: VoiceId) -> bool {
        self.live().contains_key(&(project, voice))
    }

    /// Submits the Job of `plan`, for a Voice of `project`, on a thread of its
    /// own, working with `env`. Refused if that is being done already. If it
    /// doesn't come to a Job, `voice_cloning_finished` says so.
    pub(crate) fn start(
        self: &Arc<Self>,
        project: ProjectId,
        plan: Plan,
        env: NodeEnv,
        events: EventBus,
    ) -> Result<(), Error> {
        let voice = plan.of.voice;
        let stopped = StopFlag::default();
        match self.live().entry((project, voice)) {
            Entry::Occupied(_) => return Err(CloneRefusal::UnderWay.into()),
            Entry::Vacant(free) => free.insert(stopped.clone()),
        };
        let all = self.clone();
        let spawned = std::thread::Builder::new()
            .name("studio-clone".to_owned())
            .spawn(move || {
                let submitter = Submitter {
                    stopped,
                    is_recorded: AtomicBool::new(false),
                };
                let submitted = catch_unwind(AssertUnwindSafe(|| plan.submit(&env, &submitter)));
                all.forget((project, voice));
                if submitter.is_recorded() {
                    return;
                }
                let failed = |reason: &str, failure| CloningOutcome::Failed {
                    reason: reason.to_owned(),
                    failure,
                };
                let is_cancelled = submitter.stopped.get() == Some(&Stopped::Cancelled);
                let outcome = match submitted {
                    Ok(Err(ExecError::Failed { reason, failure })) => failed(&reason, failure),
                    Ok(Err(ExecError::Cancelled)) if is_cancelled => CloningOutcome::Cancelled,
                    Ok(Err(ExecError::Cancelled)) => failed("the project was closed", None),
                    Ok(Ok(())) | Err(_) => failed("its Job was never submitted", None),
                };
                events.publish(&Event::VoiceCloningFinished {
                    project,
                    voice,
                    outcome,
                });
            });
        spawned.map(drop).map_err(|error| {
            self.forget((project, voice));
            Error::Internal {
                message: format!("cannot start cloning the Voice: {error}"),
            }
        })
    }

    fn forget(&self, of: (ProjectId, VoiceId)) {
        self.live().remove(&of);
        self.ended.notify_all();
    }

    /// Stops submitting for `project`, which is closing, and waits until that
    /// has stopped.
    pub(crate) fn close_project(&self, project: ProjectId) {
        self.stop(project, |(of, _)| *of == project, Stopped::ProjectClosed);
    }

    /// Stops submitting the Job that clones `voice` of `project`, and waits
    /// until that has stopped. From then on the ledger says whether there is
    /// one. Returns whether it was being submitted.
    pub(crate) fn cancel(&self, project: ProjectId, voice: VoiceId) -> bool {
        self.stop(project, |of| *of == (project, voice), Stopped::Cancelled)
    }

    /// Stops those of `project` that `is_it` picks, for the reason `why`, and
    /// waits until they have. Returns whether there was any.
    fn stop(
        &self,
        project: ProjectId,
        is_it: impl Fn(&(ProjectId, VoiceId)) -> bool,
        why: Stopped,
    ) -> bool {
        let live = self.live();
        let mut was_any = false;
        for (_, stopped) in live.iter().filter(|(of, _)| is_it(of)) {
            was_any = true;
            let _ = stopped.set(why);
        }
        let is_going =
            |live: &mut BTreeMap<(ProjectId, VoiceId), StopFlag>| live.keys().any(&is_it);
        let waited = (self.ended).wait_timeout_while(live, CLOSING_PATIENCE, is_going);
        if waited.is_ok_and(|(_, waited)| waited.timed_out()) {
            tracing::warn!(%project, "a Job that clones a Voice is still being submitted");
        }
        was_any
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADA: &str = "ada";

    fn provider() -> ProviderId {
        ProviderId("test".to_owned())
    }

    fn account(id: &str) -> KeyAccount {
        KeyAccount::As {
            account: AccountHash::of(&provider(), id),
            clones_need: None,
        }
    }

    fn clone_of(id: &str, verified: bool) -> VoiceClone {
        VoiceClone {
            voice: ProviderVoice {
                provider: provider(),
                set: None,
                voice_id: "clone-1".to_owned(),
            },
            account: AccountHash::of(&provider(), id),
            name: "Mara".to_owned(),
            verified,
            cloned_from: VoiceId(1),
        }
    }

    fn binding(clone: &VoiceClone) -> VoiceBinding {
        VoiceBinding {
            voice: clone.voice.clone(),
            made: VoiceMade::Cloned {
                account: clone.account,
            },
        }
    }

    #[test]
    fn a_clone_is_of_use_only_in_its_account_and_once_it_is_verified() {
        let gap = |clone: VoiceClone, known: Option<KeyAccount>| {
            let accounts = known.map(|known| (provider(), known)).into_iter().collect();
            CloneGap::of(&binding(&clone), &[clone], &accounts)
        };
        let no_permission = KeyAccount::NotAllowed {
            permission: "user_read".to_owned(),
        };
        let not_allowed = CloneGap::AccountNotAllowed {
            permission: "user_read".to_owned(),
        };
        let ada = || Some(account(ADA));

        assert_eq!(gap(clone_of(ADA, true), ada()), None);
        assert_eq!(gap(clone_of(ADA, false), ada()), Some(CloneGap::Unverified));
        let blind = KeyAccount::As {
            account: AccountHash::of(&provider(), ADA),
            clones_need: Some("voices_read".to_owned()),
        };
        assert_eq!(gap(clone_of(ADA, true), Some(blind.clone())), None);
        assert_eq!(
            gap(clone_of(ADA, false), Some(blind)),
            Some(CloneGap::VerificationNotAllowed {
                permission: "voices_read".to_owned(),
            })
        );
        assert_eq!(
            gap(clone_of("bo", true), ada()),
            Some(CloneGap::OtherAccount)
        );
        assert_eq!(
            gap(clone_of("bo", false), ada()),
            Some(CloneGap::OtherAccount)
        );
        assert_eq!(
            gap(clone_of(ADA, true), None),
            Some(CloneGap::AccountUnknown)
        );
        assert_eq!(
            gap(clone_of(ADA, true), Some(no_permission)),
            Some(not_allowed)
        );
    }

    #[test]
    fn a_clone_that_was_removed_is_gone_and_a_ready_made_voice_needs_no_account() {
        let clone = clone_of(ADA, true);
        let accounts = [(provider(), account(ADA))].into();
        let gone = CloneGap::of(&binding(&clone), &[], &accounts);
        assert_eq!(gone, Some(CloneGap::Removed));

        let ready_made = VoiceBinding {
            made: VoiceMade::ReadyMade,
            ..binding(&clone)
        };
        assert_eq!(CloneGap::of(&ready_made, &[], &KnownAccounts::new()), None);
    }
}
