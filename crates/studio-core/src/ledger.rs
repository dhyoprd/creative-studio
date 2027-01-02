//! The Job ledger (ADR-0004): one record per Job in the project's bundle, so
//! that a Job, and what it cost, outlives the engine that submitted it. It is
//! no part of the project's state: writing it bumps no revision, and undo
//! leaves it alone. It holds no Provider Key.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::analysis::JobAnalysis;
use crate::cloning::JobCloning;
use crate::compile::CacheKey;
use crate::error::Error;
use crate::exec::MediaRef;
use crate::fallback::{Fallback, Fallbacks};
use crate::graph::NodeId;
use crate::image_to_3d::ThreeDKind;
use crate::jobs::{JobFailure, JobHandle, JobId, JobRequest};
use crate::money::Usd;
use crate::node_types::PortDecl;
use crate::owner::{Owner, if_any};
use crate::pricing::Estimate;
use crate::providers::{EndpointDescriptor, EndpointId, ProviderId};

/// A Job's id in its project's ledger. The Job has it before any Provider
/// knows of it, and it is never handed out again.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct JobRecordId(pub u64);

impl fmt::Display for JobRecordId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A moment, in milliseconds since the start of 1970 in UTC.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct Timestamp(pub u64);

impl Timestamp {
    /// This machine's clock now.
    pub(crate) fn now() -> Timestamp {
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        // A clock set before 1970 can only be wrong.
        Timestamp(since.map_or(0, |since| since.as_millis() as u64))
    }
}

/// Where a Job stands, as its ledger records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    /// Written before the request is sent. After a restart it is `unknown`.
    Submitting,
    /// The Provider has the Job, and its handle is stored. After a restart
    /// the Job is picked up again. It stays so while the Provider is asked to
    /// cancel it, until the Provider says how it ended.
    Submitted,
    /// Its outputs are ingested and cached.
    Succeeded,
    /// The Provider or an executor said no.
    Failed,
    /// It was stopped, and the Provider confirmed it.
    Cancelled,
    /// It finished, but the Provider no longer has the output.
    Expired,
    /// It may have run and been billed, and nobody can tell. It stays so
    /// until the user runs it again or dismisses it.
    Unknown,
}

impl JobState {
    /// Whether the Job may still come to stand elsewhere.
    pub fn is_going(self) -> bool {
        matches!(self, JobState::Submitting | JobState::Submitted)
    }

    /// Whether a Job that stands here may come to stand at `next`. Only a Job
    /// that is still going moves.
    pub(crate) fn leads_to(self, next: JobState) -> bool {
        match self {
            JobState::Submitting => matches!(
                next,
                JobState::Submitted | JobState::Failed | JobState::Cancelled | JobState::Unknown
            ),
            JobState::Submitted => !matches!(next, JobState::Submitting | JobState::Submitted),
            JobState::Succeeded
            | JobState::Failed
            | JobState::Cancelled
            | JobState::Expired
            | JobState::Unknown => false,
        }
    }
}

impl fmt::Display for JobState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            JobState::Submitting => "submitting",
            JobState::Submitted => "submitted",
            JobState::Succeeded => "succeeded",
            JobState::Failed => "failed",
            JobState::Cancelled => "cancelled",
            JobState::Expired => "expired",
            JobState::Unknown => "unknown",
        })
    }
}

/// One Job of a project, as its ledger records it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JobRecord {
    pub id: JobRecordId,
    /// The Shot or Cue whose Run submitted it, which may be deleted by now. A
    /// Job outside any Run has none.
    #[serde(flatten, with = "if_any")]
    #[schemars(with = "if_any::OwnerIfAny")]
    pub owner: Option<Owner>,
    /// The Node it was submitted for. A Job outside any Run has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<NodeId>,
    /// The analysis it is part of, if it is of one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis: Option<JobAnalysis>,
    /// What it clones, if it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloning: Option<JobCloning>,
    /// What its outputs are cached under.
    pub key: CacheKey,
    /// The Endpoint Routing chose at compile.
    pub endpoint: EndpointId,
    /// The Endpoint the Job really went to: `endpoint`, unless it fell back.
    pub ran_on: EndpointId,
    /// Why it went to another Endpoint than `endpoint`, if it did. Each that
    /// failed before has a Job of its own in the ledger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<Fallback>,
    pub state: JobState,
    /// The Provider's own id for the Job, once it has taken it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<JobId>,
    /// What it was estimated to cost as of when it was submitted, on the
    /// Endpoint it went to.
    pub est_cost: Estimate,
    /// What the Provider reported it cost, in US dollars. Without it the
    /// estimate stands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_cost_usd: Option<Usd>,
    /// When it was recorded, just before its request was sent.
    pub created_at: Timestamp,
    /// When the Provider's handle was stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitted_at: Option<Timestamp>,
    /// When it was given up, because its Runs or the Job itself were
    /// cancelled. Its Provider is asked to cancel it from then on, also after
    /// a restart, and `state` says what came of that: a Job that is still
    /// `submitted` is being cancelled, and one that finished anyway
    /// `succeeded`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_requested_at: Option<Timestamp>,
    /// When its last state was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<Timestamp>,
    /// Why it ended without a result or, for a `submitted` Job, why its
    /// Provider can't be asked about it, or to cancel it, for now: it waits,
    /// and carries on once it can. For a `submitting` one it is why the
    /// Provider didn't take it, until it is sent again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<JobFailure>,
    /// Whether the user dismissed it: an `unknown` Job that asks for no more
    /// attention.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dismissed: bool,
}

impl JobRecord {
    /// Whether the Provider may have billed it, as far as anybody knows.
    ///
    /// A Job that was cancelled or failed after the Provider took it is
    /// assumed to be billed, and in full: Providers may charge for what ran
    /// until then, and none says what it charged. So the spend can be too high
    /// for such a Job, and never too low. One the Provider says it never took
    /// cost nothing.
    fn may_be_billed(&self) -> bool {
        match self.state {
            // Unless the Provider took it, there was no Job to bill.
            JobState::Failed | JobState::Cancelled => self.submitted_at.is_some(),
            _ => true,
        }
    }

    /// Applies `change`, made at `at`, or says that the Job's state allows
    /// no such change.
    pub(crate) fn apply(&mut self, change: &JobChange, at: Timestamp) -> bool {
        match change {
            JobChange::Submitted(handle) => {
                if !self.state.leads_to(JobState::Submitted) {
                    return false;
                }
                self.state = JobState::Submitted;
                self.job = Some(handle.id.clone());
                self.submitted_at = Some(at);
            }
            JobChange::Waiting(reason) => {
                if !self.state.is_going() {
                    return false;
                }
                self.error = reason.clone();
            }
            JobChange::CancelRequested => {
                if !self.state.is_going() || self.cancel_requested_at.is_some() {
                    return false;
                }
                self.cancel_requested_at = Some(at);
            }
            JobChange::Charged(usd) => {
                if !self.state.is_going() || self.actual_cost_usd == Some(*usd) {
                    return false;
                }
                self.actual_cost_usd = Some(*usd);
            }
            JobChange::Dismissed => {
                if self.state != JobState::Unknown || self.dismissed {
                    return false;
                }
                self.dismissed = true;
            }
            JobChange::Ended(end) => {
                if !self.state.leads_to(end.state()) {
                    return false;
                }
                self.state = end.state();
                self.finished_at = Some(at);
                self.error = end.error().cloned();
            }
        }
        true
    }
}

/// What a project has spent on Jobs, to the exact amount.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Spend {
    /// What Providers reported that Jobs cost, in US dollars.
    pub actual_usd: Usd,
    /// The estimates of the other Jobs that were or may yet be billed: those
    /// in flight or `unknown`, and those whose Provider took them and
    /// reported no cost, even if they were cancelled since. It is a minimum if
    /// any of theirs is.
    pub estimated: Estimate,
}

impl Spend {
    /// What `jobs` cost together. For all Jobs of a project, it is what the
    /// engine holds against the budget.
    pub fn of(jobs: &[JobRecord]) -> Spend {
        let mut spend = Spend::default();
        for job in jobs {
            match job.actual_cost_usd {
                Some(cost) => spend.actual_usd = spend.actual_usd + cost,
                None if job.may_be_billed() => spend.estimated = spend.estimated + job.est_cost,
                None => {}
            }
        }
        spend
    }

    /// The reported costs and the estimates together.
    pub fn total(&self) -> Estimate {
        Estimate::exactly(self.actual_usd) + self.estimated
    }

    /// Refuses to spend `new_cost` on top of this if that would pass
    /// `budget`, by the rules of [`RoutingPolicy::budget`].
    ///
    /// [`RoutingPolicy::budget`]: crate::RoutingPolicy::budget
    pub(crate) fn hold_to(self, budget: Usd, new_cost: Estimate) -> Result<(), Error> {
        let after = self.total().usd + new_cost.usd;
        let fits = if new_cost.minimum {
            after < budget
        } else {
            new_cost.usd == Usd::ZERO || after <= budget
        };
        if fits {
            return Ok(());
        }
        Err(Error::OverBudget {
            budget,
            spent: self,
            new_cost,
        })
    }
}

/// A Job about to be submitted, to be recorded as [`JobState::Submitting`].
#[derive(Debug, Clone)]
pub(crate) struct NewJob {
    pub(crate) owner: Option<Owner>,
    pub(crate) node: Option<NodeId>,
    pub(crate) analysis: Option<JobAnalysis>,
    pub(crate) cloning: Option<JobCloning>,
    pub(crate) key: CacheKey,
    /// The Endpoint the Job goes to.
    pub(crate) endpoint: EndpointDescriptor,
    /// Those behind its result, its own included, to be cached with it.
    pub(crate) fallbacks: Fallbacks,
    pub(crate) est_cost: Estimate,
    pub(crate) request: JobRequest,
    /// Where its Node puts its outputs, in order, so that they can be cached
    /// as the Node's without its executor.
    pub(crate) ports: Vec<PortDecl>,
}

impl NewJob {
    /// The Endpoint compiled, which the Job may have fallen back from.
    pub(crate) fn chosen(&self) -> &EndpointId {
        let fallback = self.fallbacks.get(&self.key);
        fallback.map_or(&self.endpoint.id, |fallback| &fallback.chosen)
    }
}

/// Where a Node's last result came from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LastResult {
    /// What the Node was asked to make then.
    pub(crate) key: CacheKey,
    pub(crate) ran_on: EndpointId,
    pub(crate) fallbacks: Fallbacks,
}

/// How a Job ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum JobEnd {
    Succeeded,
    Failed(JobFailure),
    Cancelled,
    Expired(JobFailure),
    Unknown(JobFailure),
}

impl JobEnd {
    fn state(&self) -> JobState {
        match self {
            JobEnd::Succeeded => JobState::Succeeded,
            JobEnd::Failed(_) => JobState::Failed,
            JobEnd::Cancelled => JobState::Cancelled,
            JobEnd::Expired(_) => JobState::Expired,
            JobEnd::Unknown(_) => JobState::Unknown,
        }
    }

    fn error(&self) -> Option<&JobFailure> {
        match self {
            JobEnd::Failed(error) | JobEnd::Expired(error) | JobEnd::Unknown(error) => Some(error),
            JobEnd::Succeeded | JobEnd::Cancelled => None,
        }
    }
}

/// What became of a recorded Job.
#[derive(Debug, Clone)]
pub(crate) enum JobChange {
    /// The Provider took it, and this handle finds it again.
    Submitted(JobHandle),
    /// Its Provider can't be asked about it, or to cancel it, for this reason
    /// or, with none, can be again. Of a Job not submitted yet, this says that
    /// the Provider certainly didn't take it and it isn't being sent or, with
    /// none, that it is about to be sent again.
    Waiting(Option<JobFailure>),
    /// It was given up, so its Provider is asked to cancel it.
    CancelRequested,
    /// Its Provider reported that it cost this much, all told. Written just
    /// before its end.
    Charged(Usd),
    /// The user dismissed it. Only an `unknown` Job can be.
    Dismissed,
    /// It is over.
    Ended(JobEnd),
}

/// A Job an earlier engine left unfinished.
#[derive(Debug, Clone)]
pub(crate) struct Unfinished {
    pub(crate) record: JobRecord,
    /// The Provider that has it, or was being sent it.
    pub(crate) provider: ProviderId,
    /// Whether its Endpoint runs on the engine's machine.
    pub(crate) local: bool,
    /// Set for a [`JobState::Submitted`] Job.
    pub(crate) handle: Option<JobHandle>,
    pub(crate) ports: Vec<PortDecl>,
    /// What its request passes on ([`JobRequest::passed_on`]).
    pub(crate) passed_on: Option<MediaRef>,
    /// The 3D media it is to make ([`JobRequest::three_d_kind`]).
    pub(crate) three_d_kind: Option<ThreeDKind>,
    /// Those behind its result, its own included.
    pub(crate) fallbacks: Fallbacks,
}

/// What to do about a Job an earlier engine left unfinished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AfterRestart {
    /// Poll it again, from this handle.
    Resume(JobHandle),
    /// Leave it `submitted`, for this reason.
    Wait(JobFailure),
    /// It is over.
    End(JobEnd),
}

impl Unfinished {
    /// What becomes of the Job. `can_resume` is what its Provider says of
    /// itself, or `None` if this engine doesn't have the Provider, and
    /// `cached` is whether its result reached the cache.
    pub(crate) fn after_restart(&self, can_resume: Option<bool>, cached: bool) -> AfterRestart {
        let closed = || JobFailure::other("the app closed");
        if self.local && can_resume != Some(true) {
            // It stopped with the engine, and cost nothing.
            return AfterRestart::End(JobEnd::Failed(closed()));
        }
        if self.record.state == JobState::Submitting && self.record.error.is_some() {
            // It was waiting to be sent again, so there is no Job.
            return AfterRestart::End(JobEnd::Failed(closed()));
        }
        let Some(handle) = self.handle.clone() else {
            return AfterRestart::End(JobEnd::Unknown(closed()));
        };
        match can_resume {
            Some(true) => AfterRestart::Resume(handle),
            Some(false) if cached => AfterRestart::End(JobEnd::Succeeded),
            Some(false) => AfterRestart::End(JobEnd::Unknown(closed())),
            None => AfterRestart::Wait(JobFailure::other(format!(
                "this engine has no Provider {}",
                self.provider.0
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blobs::BlobHash;
    use crate::jobs::FailureKind;
    use crate::storyboard::ShotId;

    const STATES: [JobState; 7] = [
        JobState::Submitting,
        JobState::Submitted,
        JobState::Succeeded,
        JobState::Failed,
        JobState::Cancelled,
        JobState::Expired,
        JobState::Unknown,
    ];

    fn record(state: JobState) -> JobRecord {
        JobRecord {
            analysis: None,
            cloning: None,
            id: JobRecordId(1),
            owner: Some(Owner::Shot(ShotId(1))),
            node: Some(NodeId(2)),
            key: CacheKey(BlobHash::of(b"a Node")),
            endpoint: EndpointId("fake/video".to_owned()),
            ran_on: EndpointId("fake/video".to_owned()),
            fallback: None,
            state,
            job: None,
            est_cost: Estimate::exactly(Usd::from_cents(10)),
            actual_cost_usd: None,
            created_at: Timestamp(1),
            submitted_at: None,
            cancel_requested_at: None,
            finished_at: None,
            error: None,
            dismissed: false,
        }
    }

    fn handle() -> JobHandle {
        JobHandle::new(JobId("job-1".to_owned()), "queue/1")
    }

    fn why() -> JobFailure {
        JobFailure::new(FailureKind::Unavailable, "503")
    }

    /// Every change that gives a Job a state.
    fn changes() -> [(JobChange, JobState); 6] {
        [
            (JobChange::Submitted(handle()), JobState::Submitted),
            (JobChange::Ended(JobEnd::Succeeded), JobState::Succeeded),
            (JobChange::Ended(JobEnd::Failed(why())), JobState::Failed),
            (JobChange::Ended(JobEnd::Cancelled), JobState::Cancelled),
            (JobChange::Ended(JobEnd::Expired(why())), JobState::Expired),
            (JobChange::Ended(JobEnd::Unknown(why())), JobState::Unknown),
        ]
    }

    #[test]
    fn a_job_moves_only_along_the_state_machine() {
        use JobState::*;
        let allowed = [
            (Submitting, Submitted),
            (Submitting, Failed),
            (Submitting, Cancelled),
            (Submitting, Unknown),
            (Submitted, Succeeded),
            (Submitted, Failed),
            (Submitted, Cancelled),
            (Submitted, Expired),
            (Submitted, Unknown),
        ];
        for from in STATES {
            for (change, to) in changes() {
                let mut job = record(from);

                let applied = job.apply(&change, Timestamp(9));

                assert_eq!(applied, allowed.contains(&(from, to)), "{from:?} to {to:?}");
                if applied {
                    assert_eq!(job.state, to);
                } else {
                    assert_eq!(job, record(from), "{from:?} is left as it was");
                }
            }
        }
    }

    #[test]
    fn each_change_records_its_time_and_reason() {
        let mut job = record(JobState::Submitting);

        assert!(job.apply(&JobChange::Submitted(handle()), Timestamp(5)));
        assert_eq!(job.job, Some(JobId("job-1".to_owned())));
        assert_eq!(
            (job.submitted_at, job.finished_at),
            (Some(Timestamp(5)), None)
        );
        assert!(job.apply(&JobChange::Ended(JobEnd::Failed(why())), Timestamp(8)));

        assert_eq!(job.submitted_at, Some(Timestamp(5)));
        assert_eq!(job.finished_at, Some(Timestamp(8)));
        assert_eq!(job.error, Some(why()));
    }

    #[test]
    fn only_a_job_that_is_going_waits_and_it_stays_as_it_is() {
        for state in STATES {
            let mut job = record(state);

            let waits = job.apply(&JobChange::Waiting(Some(why())), Timestamp(5));

            assert_eq!(waits, state.is_going(), "{state:?}");
            assert_eq!(job.state, state);
            assert_eq!(job.error.is_some(), waits);
        }
        let mut job = record(JobState::Submitted);
        job.apply(&JobChange::Waiting(Some(why())), Timestamp(5));
        assert!(job.apply(&JobChange::Waiting(None), Timestamp(6)));
        assert_eq!(job, record(JobState::Submitted), "it carries on as before");
    }

    #[test]
    fn a_cancel_request_is_noted_once_and_ends_nothing() {
        for state in STATES {
            let mut job = record(state);
            let is_going = state.is_going();

            let noted = job.apply(&JobChange::CancelRequested, Timestamp(5));

            assert_eq!(noted, is_going, "{state:?}");
            assert_eq!(job.state, state);
            assert_eq!(job.cancel_requested_at, is_going.then_some(Timestamp(5)));
            assert!(!job.apply(&JobChange::CancelRequested, Timestamp(6)));
            assert_eq!(job.cancel_requested_at, is_going.then_some(Timestamp(5)));
        }
        let mut finished_anyway = record(JobState::Submitted);
        finished_anyway.apply(&JobChange::CancelRequested, Timestamp(5));
        assert!(finished_anyway.apply(&JobChange::Ended(JobEnd::Succeeded), Timestamp(6)));
        assert_eq!(finished_anyway.state, JobState::Succeeded);
        assert_eq!(finished_anyway.cancel_requested_at, Some(Timestamp(5)));
    }

    #[test]
    fn only_an_unknown_job_is_dismissed_and_it_may_still_have_cost() {
        for state in STATES {
            let mut job = record(state);

            let dismissed = job.apply(&JobChange::Dismissed, Timestamp(5));

            assert_eq!(dismissed, state == JobState::Unknown, "{state:?}");
            let expected = JobRecord {
                dismissed,
                ..record(state)
            };
            assert_eq!(job, expected);
            assert_eq!(
                Spend::of(std::slice::from_ref(&job)),
                Spend::of(&[record(state)])
            );
        }
    }

    fn left(state: JobState, local: bool) -> Unfinished {
        Unfinished {
            passed_on: None,
            three_d_kind: None,
            record: record(state),
            provider: ProviderId("fake".to_owned()),
            local,
            handle: (state == JobState::Submitted).then(handle),
            ports: Vec::new(),
            fallbacks: Fallbacks::new(),
        }
    }

    #[test]
    fn a_restart_resumes_what_a_provider_has_and_admits_what_nobody_can_know() {
        let closed = JobFailure::other("the app closed");
        let unknown = AfterRestart::End(JobEnd::Unknown(closed.clone()));
        let failed = AfterRestart::End(JobEnd::Failed(closed));
        let resume = AfterRestart::Resume(handle());
        let cloud = |state, can_resume| left(state, false).after_restart(can_resume, false);
        let local = |state, can_resume| left(state, true).after_restart(can_resume, false);

        // The answer to the submission never arrived.
        assert_eq!(cloud(JobState::Submitting, Some(true)), unknown);
        assert_eq!(cloud(JobState::Submitting, Some(false)), unknown);
        assert_eq!(cloud(JobState::Submitting, None), unknown);
        assert_eq!(local(JobState::Submitting, Some(true)), unknown);
        // The Provider said no, and it was not sent again.
        let mut refused = left(JobState::Submitting, false);
        refused.record.error = Some(why());
        assert_eq!(refused.after_restart(Some(true), false), failed);
        // The Provider has the Job.
        assert_eq!(cloud(JobState::Submitted, Some(true)), resume);
        assert_eq!(local(JobState::Submitted, Some(true)), resume);
        // The Job ran in the engine that stopped: free on this machine,
        // perhaps billed elsewhere.
        assert_eq!(local(JobState::Submitting, Some(false)), failed);
        assert_eq!(local(JobState::Submitted, Some(false)), failed);
        assert_eq!(local(JobState::Submitted, None), failed);
        assert_eq!(cloud(JobState::Submitted, Some(false)), unknown);
        // Its Provider may be back in another build.
        assert!(matches!(
            cloud(JobState::Submitted, None),
            AfterRestart::Wait(why) if why.reason.contains("fake")
        ));
    }

    #[test]
    fn a_result_that_reached_the_cache_settles_a_job_that_cannot_be_resumed() {
        let job = left(JobState::Submitted, false);

        assert_eq!(
            job.after_restart(Some(false), true),
            AfterRestart::End(JobEnd::Succeeded)
        );
    }

    #[test]
    fn spend_keeps_reported_costs_apart_from_the_estimates_that_stand() {
        let billed = |state| JobRecord {
            submitted_at: Some(Timestamp(2)),
            ..record(state)
        };
        let reported = JobRecord {
            actual_cost_usd: Some(Usd::from_cents(25)),
            ..billed(JobState::Succeeded)
        };
        let jobs = [
            reported,
            record(JobState::Submitting),
            billed(JobState::Submitted),
            billed(JobState::Succeeded),
            billed(JobState::Cancelled),
            JobRecord {
                est_cost: Estimate {
                    minimum: true,
                    ..record(JobState::Unknown).est_cost
                },
                ..record(JobState::Unknown)
            },
            // The Provider never took these two.
            record(JobState::Failed),
            record(JobState::Cancelled),
        ];

        let spend = Spend::of(&jobs);

        assert_eq!(spend.actual_usd, Usd::from_cents(25));
        let estimated = Estimate {
            usd: Usd::from_cents(50),
            minimum: true,
        };
        assert_eq!(spend.estimated, estimated, "of five Jobs, one a minimum");
        assert!(!Spend::of(&jobs[..5]).estimated.minimum);
        assert_eq!(Spend::of(&[]), Spend::default());
        let total = Estimate {
            usd: Usd::from_cents(75),
            minimum: true,
        };
        assert_eq!(spend.total(), total);
    }

    #[test]
    fn a_budget_covers_reported_costs_and_estimates_up_to_the_last_cent() {
        let cents = |cents| Estimate::exactly(Usd::from_cents(cents));
        let at_least = |cents| Estimate {
            usd: Usd::from_cents(cents),
            minimum: true,
        };
        let spent = Spend {
            actual_usd: Usd::from_cents(30),
            estimated: cents(20),
        };
        let fits = |budget, new_cost| spent.hold_to(Usd::from_cents(budget), new_cost).is_ok();

        assert!(fits(60, cents(10)));
        assert!(!fits(59, cents(10)));
        // It may cost more than it says, so there must be more left.
        assert!(!fits(60, at_least(10)));
        assert!(fits(61, at_least(10)));
        assert!(!fits(50, at_least(0)));
        assert!(fits(51, at_least(0)));
        // What is free needs no room, even below what is spent.
        assert!(fits(0, cents(0)));
        assert!(!fits(0, at_least(0)));
        assert!(!fits(10, cents(1)));

        let refused = spent.hold_to(Usd::from_cents(55), cents(10)).unwrap_err();
        let expected = Error::OverBudget {
            budget: Usd::from_cents(55),
            spent,
            new_cost: cents(10),
        };
        assert_eq!(refused, expected);
        assert_eq!(
            refused.to_string(),
            "it would cost $0.10, and $0.50 of the project's budget of $0.55 is already spent"
        );
    }
}
