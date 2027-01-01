//! The Jobs this engine waits on. A Run doesn't own its Job: it listens to
//! it, and so may a later Run that needs the same key. A Job picked up again
//! after a restart is waited on with nobody listening.
//!
//! A Job is given up, to be cancelled at its Provider, once the last Run
//! listening to it is cancelled. That is decided with its audience locked, as
//! joining is, so a Run either keeps the Job alive or is turned away from it
//! and submits one of its own.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use tokio::sync::{Notify, watch};

use crate::blobs::BlobStore;
use crate::compile::CacheKey;
use crate::error::Error;
use crate::exec::{ExecError, GivesUp, Values};
use crate::fallback::{Fallback, Fallbacks, JobError, NodeOutputs};
use crate::jobs::{CancelSignal, JobFailure, JobId, JobPhase};
use crate::ledger::{JobRecord, JobRecordId, JobState};
use crate::made_with::MadeWith;
use crate::model::ProjectId;
use crate::money::Usd;
use crate::preview::FrameStreamId;
use crate::pricing::Estimate;
use crate::providers::EndpointId;
use crate::time::Rational;

/// What a worker waiting on a Job is told.
pub(crate) enum Update {
    /// The Provider took the Job, and the ledger has its handle.
    Submitted(JobId),
    /// How far through the Job is, and its phase if its Provider said so.
    Progress(f32, Option<JobPhase>),
    Previewed(FrameStreamId, Rational),
    /// There is nothing more to wait for: the Node's outputs, or why there
    /// are none. The Job itself may still be going.
    Over(Result<Values, JobError>),
}

/// How far a Job is, as last told.
#[derive(Clone, Copy, Default, PartialEq)]
struct Standing {
    /// `None` until a poll gave it.
    progress: Option<f32>,
    phase: Option<JobPhase>,
}

/// One listener's place in a Job's audience.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ListenerId(u64);

/// A worker waiting on a Job.
struct Listener {
    id: ListenerId,
    to: Sender<Update>,
    /// Whether it is about to leave because its Run was cancelled.
    gives_up: GivesUp,
}

#[derive(Default)]
struct Audience {
    standing: Standing,
    listeners: Vec<Listener>,
    next_listener: u64,
    /// How the Job ended, for whoever still holds it.
    over: Option<Result<Values, JobError>>,
    /// Whether its project closed, whose ledger then has the Job for the next
    /// engine to pick up.
    project_closed: bool,
    /// Why the Provider could not be asked to cancel the Job.
    cancel_trouble: Option<JobFailure>,
    /// What the Provider reported that the Job cost.
    charged: Option<Usd>,
    /// How long the Provider asked to be left alone, until somebody heeds it.
    asked_to_wait: Option<Duration>,
}

impl Audience {
    /// Tells every listener, forgetting those that stopped listening.
    fn tell(&mut self, update: impl Fn() -> Update) {
        self.listeners
            .retain(|listener| listener.to.send(update()).is_ok());
    }
}

/// Where a Job went, and why.
#[derive(Debug, Clone)]
pub(crate) struct Placed {
    pub(crate) endpoint: EndpointId,
    pub(crate) est_cost: Estimate,
    /// Those behind its result, its own included.
    pub(crate) fallbacks: Fallbacks,
    /// What its result is made with.
    pub(crate) made_with: MadeWith,
}

impl Placed {
    /// The outputs of the Node whose Job put out `values`.
    pub(crate) fn made(&self, values: Values) -> NodeOutputs {
        NodeOutputs {
            values,
            fallbacks: self.fallbacks.clone(),
            made_with: Some(Box::new(self.made_with.clone())),
        }
    }
}

/// One Job, from just before its submission to its end.
pub(crate) struct LiveJob {
    /// The project whose ledger has it, if any.
    project: Option<ProjectId>,
    /// Its place in that ledger, once it is written there.
    record: OnceLock<JobRecordId>,
    pub(crate) key: CacheKey,
    /// What it was submitted to, and what that is to cost.
    pub(crate) order: Placed,
    /// Where the media of its outputs is.
    pub(crate) blobs: BlobStore,
    /// Whether its project may close without waiting for it: the Job can be
    /// picked up again, or cost nothing.
    leavable: bool,
    /// Whether its Endpoint runs on this machine.
    local: bool,
    /// Whether its handle is stored, or never will be.
    submitted: AtomicBool,
    audience: Mutex<Audience>,
    /// Set for good once its project closed.
    left: watch::Sender<bool>,
    /// Set for good once the Job is given up, with the audience locked.
    cancelled: watch::Sender<bool>,
    /// Whether its Provider was asked to cancel it since.
    cancel_asked: AtomicBool,
    /// What its Provider sees of that.
    pub(crate) signal: CancelSignal,
    /// Woken when there is a reason to poll the Job now: somebody starts to
    /// listen, or its Provider was asked to cancel it.
    nudged: Notify,
}

impl LiveJob {
    pub(crate) fn new(
        project: Option<ProjectId>,
        key: CacheKey,
        order: Placed,
        blobs: BlobStore,
        leavable: bool,
        local: bool,
    ) -> LiveJob {
        LiveJob {
            project,
            record: OnceLock::new(),
            key,
            order,
            blobs,
            leavable,
            local,
            submitted: AtomicBool::new(false),
            audience: Mutex::default(),
            left: watch::Sender::new(false),
            cancelled: watch::Sender::new(false),
            cancel_asked: AtomicBool::new(false),
            signal: CancelSignal::default(),
            nudged: Notify::new(),
        }
    }

    /// The Job is in its project's ledger as `record`.
    pub(crate) fn recorded(&self, record: JobRecordId) {
        let _ = self.record.set(record);
    }

    /// How it came to go to another Endpoint than the one compiled, if it did.
    pub(crate) fn fallback(&self) -> Option<&Fallback> {
        self.order.fallbacks.get(&self.key)
    }

    /// Whether its Provider has taken it, or never will.
    pub(crate) fn is_submitted(&self) -> bool {
        self.submitted.load(Ordering::SeqCst)
    }

    /// What it cost, as far as anybody knows, given that its Provider took
    /// it: what that reported, or else the estimate, as in the ledger.
    pub(crate) fn billed(&self) -> Estimate {
        let charged = self.charged().map(Estimate::exactly);
        charged.unwrap_or(self.order.est_cost)
    }

    /// Whether this is the Job that the ledger of `project` has as `job`.
    fn is_recorded_as(&self, project: ProjectId, job: &JobRecord) -> bool {
        self.project == Some(project)
            && match self.record.get() {
                Some(record) => *record == job.id,
                // It is being written there right now.
                None => job.state == JobState::Submitting && self.key == job.key,
            }
    }

    /// How many wait for the Job.
    #[cfg(test)]
    pub(crate) fn listeners(&self) -> usize {
        self.audience().listeners.len()
    }

    /// Sends `to` what is news from now on, starting with where the Job is.
    /// `None` if the Job was given up, unless it has a result all the same:
    /// what it makes has to come from another one. `gives_up` says whether the
    /// Run of whoever listens was cancelled, even before that stops listening.
    pub(crate) fn listen(&self, to: Sender<Update>, gives_up: GivesUp) -> Option<ListenerId> {
        let mut audience = self.audience();
        if self.is_cancelled() && !matches!(audience.over, Some(Ok(_))) {
            return None;
        }
        let Standing { progress, phase } = audience.standing;
        let first = match &audience.over {
            Some(result) => Some(Update::Over(result.clone())),
            None if audience.standing == Standing::default() => None,
            None => Some(Update::Progress(progress.unwrap_or(0.0), phase)),
        };
        if let Some(first) = first {
            let _ = to.send(first);
        }
        let id = ListenerId(audience.next_listener);
        audience.next_listener += 1;
        audience.listeners.push(Listener { id, to, gives_up });
        self.nudged.notify_one();
        Some(id)
    }

    /// Waits until there is a reason to poll the Job now.
    pub(crate) async fn nudged(&self) {
        self.nudged.notified().await;
    }

    /// The Provider took the Job as `job`, and the ledger has its handle.
    pub(crate) fn announce(&self, job: &JobId) {
        self.audience().tell(|| Update::Submitted(job.clone()));
    }

    /// The Job is `progress` of the way through. Says whether that is news.
    pub(crate) fn progress(&self, progress: f32) -> bool {
        self.stand(|standing| standing.progress = Some(progress))
    }

    /// The Job entered `phase`.
    pub(crate) fn phase(&self, phase: JobPhase) {
        self.stand(|standing| standing.phase = Some(phase));
    }

    /// The Job previewed the Frame at `pts`, on `stream`.
    pub(crate) fn previewed(&self, stream: FrameStreamId, pts: Rational) {
        self.audience().tell(|| Update::Previewed(stream, pts));
    }

    /// Says where the Job stands after `change`, if that is anywhere new, and
    /// returns whether it is.
    fn stand(&self, change: impl FnOnce(&mut Standing)) -> bool {
        // Held while sending, so updates arrive in order.
        let mut audience = self.audience();
        let before = audience.standing;
        change(&mut audience.standing);
        let Standing { progress, phase } = audience.standing;
        let moved = audience.standing != before;
        if moved {
            audience.tell(|| Update::Progress(progress.unwrap_or(0.0), phase));
        }
        moved
    }

    /// Sends the listeners away with `error`, while the Job itself goes on.
    pub(crate) fn let_down(&self, error: &ExecError) {
        let mut audience = self.audience();
        audience.tell(|| Update::Over(Err(error.clone().into())));
        audience.listeners.clear();
    }

    /// Whether its project closed, so that nothing more is done for it.
    pub(crate) fn is_left(&self) -> bool {
        *self.left.borrow()
    }

    /// Lets the Job go, as its project closed. A submission still under way
    /// stops if the request was not sent yet: the next engine could not know
    /// of the Job.
    fn leave(&self) {
        self.left.send_replace(true);
        if !self.submitted.load(Ordering::SeqCst) {
            self.signal.cancel();
        }
    }

    /// Waits until its project closes.
    pub(crate) async fn left(&self) {
        // Fails only once the sender is gone, which this holds.
        let _ = self.left.subscribe().wait_for(|&left| left).await;
    }

    /// Whether nobody wants the Job any more, so its Provider is being asked
    /// to cancel it.
    pub(crate) fn is_cancelled(&self) -> bool {
        *self.cancelled.borrow()
    }

    /// Waits until nobody wants the Job any more.
    pub(crate) async fn cancelled(&self) {
        // As in `left`.
        let _ = self.cancelled.subscribe().wait_for(|&is| is).await;
    }

    /// The Provider reported that the Job cost `usd`.
    pub(crate) fn charge(&self, usd: Usd) {
        self.audience().charged = Some(usd);
    }

    /// What the Provider last reported that the Job cost, if it has.
    pub(crate) fn charged(&self) -> Option<Usd> {
        self.audience().charged
    }

    /// The Provider asked to be left alone for `wait`.
    pub(crate) fn ask_to_wait(&self, wait: Duration) {
        self.audience().asked_to_wait = Some(wait);
    }

    /// How long the Provider asked to be left alone since this was last
    /// called, if it did.
    pub(crate) fn take_asked_to_wait(&self) -> Option<Duration> {
        self.audience().asked_to_wait.take()
    }

    /// Why the Provider could not be asked to cancel the Job, if it couldn't.
    pub(crate) fn cancel_trouble(&self) -> Option<JobFailure> {
        self.audience().cancel_trouble.clone()
    }

    /// Gives the Job up for good, so that it is cancelled at its Provider and
    /// joined no more. Its `audience` is locked, so nobody joins meanwhile.
    fn give_up(&self, _audience: &MutexGuard<'_, Audience>) {
        // First, so that nobody sees the Job stop without knowing why.
        self.cancelled.send_replace(true);
        // One that runs elsewhere has nothing left to stop here, and what it
        // makes all the same is still to be fetched.
        if self.local || !self.submitted.load(Ordering::SeqCst) {
            self.signal.cancel();
        }
    }

    /// Gives the Job up although nobody listened to it, as an earlier engine
    /// had.
    pub(crate) fn give_up_again(&self) {
        self.give_up(&self.audience());
    }

    /// Gives the Job up if a Run that listens to it was cancelled and none has
    /// a result that is `wanted`, as the last one to leave would. Its project
    /// closes, and may not have the time to wait for that. Its `audience` is
    /// locked, as for `give_up`.
    fn give_up_if_cancelled(
        &self,
        audience: &MutexGuard<'_, Audience>,
        wanted: impl Fn(&CacheKey) -> bool,
    ) {
        let is_going = !audience.project_closed && audience.over.is_none();
        let mut listeners = audience.listeners.iter();
        if is_going && listeners.any(|listener| (listener.gives_up)()) && !wanted(&self.key) {
            self.give_up(audience);
        }
    }

    /// Gives the Job up on a client's request, unless a Run listens to it
    /// whose result is `wanted`. Says whether the Job is given up: one that is
    /// over isn't.
    fn cancel(&self, job: JobRecordId, wanted: impl Fn(&CacheKey) -> bool) -> Result<bool, Error> {
        let audience = self.audience();
        if audience.over.is_some() {
            return Ok(false);
        }
        // Whoever listens for a Run cancelled just now is about to leave.
        if !audience.listeners.is_empty() && wanted(&self.key) {
            return Err(Error::JobInUse { job });
        }
        self.give_up(&audience);
        Ok(true)
    }

    fn audience(&self) -> MutexGuard<'_, Audience> {
        // No update can panic half-way.
        self.audience.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Every live Job of the engine.
#[derive(Default)]
pub(crate) struct LiveJobs {
    registry: Mutex<Registry>,
    /// Told of each Job that is over, whose handle is stored, that lost a
    /// listener or whose Provider was asked to cancel it.
    settled: Condvar,
}

#[derive(Default)]
struct Registry {
    jobs: Vec<Arc<LiveJob>>,
    /// The projects closed so far, whose ids are never used again.
    closed: BTreeSet<ProjectId>,
}

impl Registry {
    /// Whether `job` isn't over yet.
    fn is_live(&self, job: &Arc<LiveJob>) -> bool {
        self.jobs.iter().any(|live| Arc::ptr_eq(live, job))
    }

    /// Whether a project that closes has to wait for `job`: its submission is
    /// not answered yet, its Provider is yet to be asked to cancel it, or it
    /// is about to be over.
    fn is_unsettled(&self, job: &Arc<LiveJob>) -> bool {
        let is_asked = || job.cancel_asked.load(Ordering::SeqCst);
        self.is_live(job)
            && (job.is_left()
                || !job.submitted.load(Ordering::SeqCst)
                || (job.is_cancelled() && !is_asked()))
    }
}

impl LiveJobs {
    /// Adds `job`, unless its project has closed.
    pub(crate) fn admit(&self, job: &Arc<LiveJob>) -> bool {
        let mut registry = self.registry();
        if job.project.is_some_and(|id| registry.closed.contains(&id)) {
            return false;
        }
        registry.jobs.push(job.clone());
        true
    }

    /// A live Job making what `key` names. One that was given up comes last:
    /// it is of use only if it is over with a result by the time somebody
    /// listens.
    pub(crate) fn making(&self, key: &CacheKey) -> Option<Arc<LiveJob>> {
        let registry = self.registry();
        let making = registry.jobs.iter().filter(|job| job.key == *key);
        making.min_by_key(|job| job.is_cancelled()).cloned()
    }

    /// Takes `listener` out of the audience of `job`. The last one to leave
    /// gives the Job up if it `gives_up`, as a cancelled Run does and a
    /// closing project doesn't. A Job whose own project has closed is let go
    /// instead: that project was promised it can pick the Job up again.
    pub(crate) fn stop_listening(&self, job: &LiveJob, listener: ListenerId, gives_up: bool) {
        let _registry = self.registry();
        let mut audience = job.audience();
        audience.listeners.retain(|other| other.id != listener);
        if gives_up && audience.listeners.is_empty() && audience.over.is_none() {
            if !audience.project_closed {
                job.give_up(&audience);
            } else if job.leavable {
                job.leave();
            }
        }
        self.settled.notify_all();
    }

    /// Gives up the Job that the ledger of `project` has as `job`, unless a
    /// Run listens to it whose result is `wanted`. Says whether there is such
    /// a live Job, given up now or before.
    pub(crate) fn cancel(
        &self,
        project: ProjectId,
        job: &JobRecord,
        wanted: impl Fn(&CacheKey) -> bool,
    ) -> Result<bool, Error> {
        let found = {
            let registry = self.registry();
            let mut jobs = registry.jobs.iter();
            jobs.find(|live| live.is_recorded_as(project, job)).cloned()
        };
        found.map_or(Ok(false), |live| live.cancel(job.id, wanted))
    }

    /// The Provider was asked to cancel `job`, or couldn't be for `trouble`.
    pub(crate) fn cancel_asked(&self, job: &LiveJob, trouble: Option<JobFailure>) {
        let _registry = self.registry();
        job.audience().cancel_trouble = trouble;
        job.cancel_asked.store(true, Ordering::SeqCst);
        job.nudged.notify_one();
        self.settled.notify_all();
    }

    /// The handle of `job` is stored, or could not be.
    pub(crate) fn submitted(&self, job: &LiveJob) {
        let _registry = self.registry();
        job.submitted.store(true, Ordering::SeqCst);
        self.settled.notify_all();
    }

    /// Removes `job`, then tells its listeners how it ended. By then its
    /// result must be cached: whoever finds no live Job looks there.
    pub(crate) fn end(&self, job: &Arc<LiveJob>, result: Result<Values, JobError>) {
        self.registry().jobs.retain(|live| !Arc::ptr_eq(live, job));
        self.settled.notify_all();
        let mut audience = job.audience();
        audience.tell(|| Update::Over(result.clone()));
        audience.over = Some(result);
    }

    /// Stops waiting on the Jobs of `project`, which is closing and whose
    /// Runs were stopped, and on those of projects closed before that only it
    /// still wanted. Those `wanted` elsewhere and those that can't be picked
    /// up again go on. None is cancelled but those of Runs cancelled before. A
    /// submission or a cancel under way gets up to `patience` to be answered,
    /// so that the ledger learns of the Job and the Provider of the cancel.
    /// Returns the Jobs of `project` that were given up, whether or not they
    /// are over by then: one ends here as it is left, too, with its Provider
    /// yet to hear of the cancel. The ledger has to have those cancels.
    #[must_use]
    pub(crate) fn leave(
        &self,
        project: ProjectId,
        patience: Duration,
        wanted: impl Fn(&CacheKey) -> bool,
    ) -> Vec<JobRecordId> {
        let until = Instant::now() + patience;
        let jobs: Vec<Arc<LiveJob>> = {
            let mut registry = self.registry();
            registry.closed.insert(project);
            let Registry { jobs, closed } = &*registry;
            let is_closed = |id| closed.contains(&id);
            let of_closed = |job: &&Arc<LiveJob>| job.project.is_some_and(is_closed);
            jobs.iter().filter(of_closed).cloned().collect()
        };
        // A Run cancelled just before gives its Job up only as it leaves, which
        // may take a busy machine longer than there is.
        for job in &jobs {
            job.give_up_if_cancelled(&job.audience(), &wanted);
        }
        // It needn't leave a Job that is over.
        self.wait(until, |registry| {
            let is_heard = |job: &Arc<LiveJob>| !job.audience().listeners.is_empty();
            let mut live = jobs.iter().filter(|job| registry.is_live(job));
            live.any(|job| is_heard(job) && !wanted(&job.key))
        });
        for job in &jobs {
            let mut audience = job.audience();
            // The last chance: from here on whoever leaves lets the Job go.
            job.give_up_if_cancelled(&audience, &wanted);
            audience.project_closed = true;
            drop(audience);
            if job.leavable && !wanted(&job.key) {
                job.leave();
            }
        }
        let is_settled = self.wait(until, |registry| {
            jobs.iter().any(|job| registry.is_unsettled(job))
        });
        if !is_settled {
            tracing::warn!(%project, "closed before a Provider answered about a Job");
        }
        let of_this = jobs.iter().filter(|job| job.project == Some(project));
        let given_up = of_this.filter(|job| job.is_cancelled());
        // One without a record was not sent, and now never is.
        given_up
            .filter_map(|job| job.record.get().copied())
            .collect()
    }

    /// Waits while `unsettled`, but no longer than `until`. Says whether it
    /// no longer is.
    fn wait(&self, until: Instant, unsettled: impl Fn(&Registry) -> bool) -> bool {
        let patience = until.saturating_duration_since(Instant::now());
        self.settled
            .wait_timeout_while(self.registry(), patience, |registry| unsettled(registry))
            .is_ok_and(|(_, timeout)| !timeout.timed_out())
    }

    fn registry(&self) -> MutexGuard<'_, Registry> {
        // Every update is a single push, removal or insert.
        self.registry.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError};

    use super::*;
    use crate::blobs::BlobHash;

    const PROJECT: ProjectId = ProjectId(1);
    const RECORD: JobRecordId = JobRecordId(7);
    /// Longer than any of these tests waits for anything.
    const PATIENCE: Duration = Duration::from_secs(60);

    /// A submitted Job of [`PROJECT`] and its one listener.
    fn a_heard_job(jobs: &LiveJobs) -> (Arc<LiveJob>, ListenerId, Receiver<Update>) {
        a_job_heard_by(jobs, Box::new(|| false))
    }

    /// As [`a_heard_job`], with a listener whose Run was cancelled if it
    /// `gives_up`.
    fn a_job_heard_by(
        jobs: &LiveJobs,
        gives_up: GivesUp,
    ) -> (Arc<LiveJob>, ListenerId, Receiver<Update>) {
        let key = CacheKey(BlobHash::of(b"a Node"));
        let blobs = BlobStore::new("nowhere".into());
        let placed = Placed {
            endpoint: EndpointId("fake/video".to_owned()),
            est_cost: Estimate::default(),
            fallbacks: Fallbacks::new(),
            made_with: MadeWith::Unrecorded,
        };
        let job = Arc::new(LiveJob::new(Some(PROJECT), key, placed, blobs, true, false));
        let (to, updates) = mpsc::channel();
        let listener = job.listen(to, gives_up).unwrap();
        job.recorded(RECORD);
        assert!(jobs.admit(&job));
        jobs.submitted(&job);
        (job, listener, updates)
    }

    /// Closes [`PROJECT`] on a thread of its own, which says so once it has.
    /// Returns when it has found the Job heard, and waits for that to change.
    fn close_while_heard(jobs: &Arc<LiveJobs>) -> Receiver<()> {
        let (waits, waiting) = mpsc::channel();
        let (closes, closed) = mpsc::channel();
        let jobs = jobs.clone();
        std::thread::spawn(move || {
            // Asked of a Job that is heard, with the registry locked: whatever
            // needs that lock next comes after the wait began.
            let _ = jobs.leave(PROJECT, PATIENCE, |_| {
                let _ = waits.send(());
                false
            });
            let _ = closes.send(());
        });
        waiting.recv_timeout(PATIENCE).unwrap();
        closed
    }

    #[test]
    fn a_closing_project_no_longer_waits_for_a_job_that_ends_meanwhile() {
        let jobs = Arc::new(LiveJobs::default());
        // Its listener hears that it is over, and never leaves.
        let (job, _, _updates) = a_heard_job(&jobs);
        let closed = close_while_heard(&jobs);

        jobs.end(&job, Ok(Values::new()));

        assert_eq!(closed.recv_timeout(PATIENCE / 6), Ok(()));
    }

    /// As on a machine too busy for its workers to notice in time.
    #[test]
    fn a_cancelled_run_that_never_leaves_its_job_gives_it_up_as_its_project_closes() {
        let jobs = LiveJobs::default();
        let (job, listener, _updates) = a_job_heard_by(&jobs, Box::new(|| true));

        let given_up = jobs.leave(PROJECT, Duration::ZERO, |_| false);

        assert!(job.is_cancelled());
        assert_eq!(given_up, [RECORD], "its Provider has not heard of it");
        // It does leave in the end.
        jobs.stop_listening(&job, listener, true);
        assert!(job.is_cancelled());
    }

    #[test]
    fn a_run_cancelled_while_its_jobs_project_closes_gives_the_job_up() {
        let jobs = LiveJobs::default();
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let gives_up = Box::new(move || flag.load(Ordering::SeqCst));
        let (job, _, _updates) = a_job_heard_by(&jobs, gives_up);

        // Asked first by the wait for the listener.
        let given_up = jobs.leave(PROJECT, Duration::ZERO, |_| {
            cancelled.store(true, Ordering::SeqCst);
            false
        });

        assert!(job.is_cancelled());
        assert_eq!(given_up, [RECORD]);
    }

    #[test]
    fn a_closing_project_gives_up_no_job_that_is_wanted_or_that_nobody_cancelled() {
        for (gives_up, wanted) in [(false, false), (true, true)] {
            let jobs = LiveJobs::default();
            let (job, listener, _updates) = a_job_heard_by(&jobs, Box::new(move || gives_up));

            let given_up = jobs.leave(PROJECT, Duration::ZERO, |_| wanted);

            assert!(!job.is_cancelled(), "{gives_up} {wanted}");
            assert_eq!(given_up, []);
            assert_eq!(job.is_left(), !wanted);
            // Its project was promised that it can pick the Job up again.
            jobs.stop_listening(&job, listener, true);
            assert!(!job.is_cancelled());
        }
    }

    /// Whoever sees a Job through stops waiting for its Provider at about the
    /// time the closing project does, and may be first.
    #[test]
    fn a_job_that_ends_as_its_project_leaves_it_is_still_known_to_be_given_up() {
        let jobs = Arc::new(LiveJobs::default());
        let (job, _, _updates) = a_job_heard_by(&jobs, Box::new(|| true));
        let (others, left) = (jobs.clone(), job.clone());
        let ends = std::thread::spawn(move || {
            while !left.is_cancelled() {
                std::thread::yield_now();
            }
            others.end(&left, Err(ExecError::Cancelled.into()));
        });

        let given_up = jobs.leave(PROJECT, PATIENCE, |_| false);

        ends.join().unwrap();
        assert_eq!(given_up, [RECORD]);
    }

    #[test]
    fn a_closing_project_waits_until_a_job_it_gives_up_is_over() {
        let jobs = Arc::new(LiveJobs::default());
        let (job, listener, _updates) = a_heard_job(&jobs);
        let closed = close_while_heard(&jobs);
        let still_waits = || {
            let waited = closed.recv_timeout(Duration::from_millis(50));
            assert_eq!(waited, Err(RecvTimeoutError::Timeout));
        };

        still_waits();
        jobs.stop_listening(&job, listener, true);
        assert!(job.is_cancelled(), "its Run was cancelled first");
        still_waits();
        jobs.cancel_asked(&job, None);
        still_waits();
        jobs.end(&job, Err(ExecError::Cancelled.into()));

        assert_eq!(closed.recv_timeout(PATIENCE / 6), Ok(()));
    }
}
