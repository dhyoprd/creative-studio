//! The Jobs this engine waits on. A Run doesn't own its Job: it listens to
//! it, and so may a later Run that needs the same key. A Job picked up again
//! after a restart is waited on with nobody listening.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::{Notify, watch};

use crate::blobs::BlobStore;
use crate::compile::CacheKey;
use crate::exec::{ExecError, Values};
use crate::jobs::{JobHandle, JobPhase};
use crate::model::ProjectId;
use crate::preview::FrameStreamId;
use crate::providers::ProviderError;
use crate::time::Rational;

/// What a worker waiting on a Job is told.
pub(crate) enum Update {
    /// The Provider answered the submission. Only the worker that made it
    /// hears this.
    Answered(Result<JobHandle, ProviderError>),
    /// How far through the Job is, and its phase if its Provider said so.
    Progress(f32, Option<JobPhase>),
    Previewed(FrameStreamId, Rational),
    /// There is nothing more to wait for: the Node's outputs, or why there
    /// are none. The Job itself may still be going.
    Over(Result<Values, ExecError>),
}

/// How far a Job is, as last told.
#[derive(Clone, Copy, Default, PartialEq)]
struct Standing {
    /// `None` until a poll gave it.
    progress: Option<f32>,
    phase: Option<JobPhase>,
}

#[derive(Default)]
struct Audience {
    standing: Standing,
    listeners: Vec<Sender<Update>>,
    /// How the Job ended, for whoever still holds it.
    over: Option<Result<Values, ExecError>>,
}

impl Audience {
    /// Tells every listener, forgetting those that stopped listening.
    fn tell(&mut self, update: impl Fn() -> Update) {
        self.listeners.retain(|to| to.send(update()).is_ok());
    }
}

/// One Job, from just before its submission to its end.
pub(crate) struct LiveJob {
    /// The project whose ledger has it, if any.
    project: Option<ProjectId>,
    pub(crate) key: CacheKey,
    /// Where the media of its outputs is.
    pub(crate) blobs: BlobStore,
    /// Whether its project may close without waiting for it: the Job can be
    /// picked up again, or cost nothing.
    leavable: bool,
    /// Whether its handle is stored, or never will be.
    submitted: AtomicBool,
    audience: Mutex<Audience>,
    /// Set for good once its project closed.
    left: watch::Sender<bool>,
    /// Woken when somebody starts to listen.
    joined: Notify,
}

impl LiveJob {
    pub(crate) fn new(
        project: Option<ProjectId>,
        key: CacheKey,
        blobs: BlobStore,
        leavable: bool,
    ) -> LiveJob {
        LiveJob {
            project,
            key,
            blobs,
            leavable,
            submitted: AtomicBool::new(false),
            audience: Mutex::default(),
            left: watch::Sender::new(false),
            joined: Notify::new(),
        }
    }

    /// Sends `to` what is news from now on, starting with where the Job is.
    pub(crate) fn listen(&self, to: Sender<Update>) {
        let mut audience = self.audience();
        let Standing { progress, phase } = audience.standing;
        let first = match &audience.over {
            Some(result) => Some(Update::Over(result.clone())),
            None if audience.standing == Standing::default() => None,
            None => Some(Update::Progress(progress.unwrap_or(0.0), phase)),
        };
        if let Some(first) = first {
            let _ = to.send(first);
        }
        audience.listeners.push(to);
        self.joined.notify_one();
    }

    /// Waits until somebody starts to listen.
    pub(crate) async fn joined(&self) {
        self.joined.notified().await;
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
        audience.tell(|| Update::Over(Err(error.clone())));
        audience.listeners.clear();
    }

    /// Whether its project closed, so that nothing more is done for it.
    pub(crate) fn is_left(&self) -> bool {
        *self.left.borrow()
    }

    /// Waits until its project closes.
    pub(crate) async fn left(&self) {
        // Fails only once the sender is gone, which this holds.
        let _ = self.left.subscribe().wait_for(|&left| left).await;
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
    /// Told of each Job that is over or whose handle is stored.
    settled: Condvar,
}

#[derive(Default)]
struct Registry {
    jobs: Vec<Arc<LiveJob>>,
    /// The projects closed so far, whose ids are never used again.
    closed: BTreeSet<ProjectId>,
}

impl Registry {
    /// Whether a project that closes has to wait for `job`: its submission is
    /// not answered yet, or it is about to be over.
    fn is_unsettled(&self, job: &Arc<LiveJob>) -> bool {
        let live = self.jobs.iter().any(|live| Arc::ptr_eq(live, job));
        live && (job.is_left() || !job.submitted.load(Ordering::SeqCst))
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

    /// A live Job making what `key` names.
    pub(crate) fn making(&self, key: &CacheKey) -> Option<Arc<LiveJob>> {
        let registry = self.registry();
        registry.jobs.iter().find(|job| job.key == *key).cloned()
    }

    /// The handle of `job` is stored, or could not be.
    pub(crate) fn submitted(&self, job: &LiveJob) {
        let _registry = self.registry();
        job.submitted.store(true, Ordering::SeqCst);
        self.settled.notify_all();
    }

    /// Removes `job`, then tells its listeners how it ended. By then its
    /// result must be cached: whoever finds no live Job looks there.
    pub(crate) fn end(&self, job: &Arc<LiveJob>, result: Result<Values, ExecError>) {
        self.registry().jobs.retain(|live| !Arc::ptr_eq(live, job));
        self.settled.notify_all();
        let mut audience = job.audience();
        audience.tell(|| Update::Over(result.clone()));
        audience.over = Some(result);
    }

    /// Stops waiting on the Jobs of `project`, which is closing, and on those
    /// of projects closed before that only it still wanted. Those `wanted`
    /// elsewhere and those that can't be picked up again go on. None is
    /// cancelled. A submission under way gets up to `patience` to be
    /// answered, so that the ledger learns of the Job.
    pub(crate) fn leave(
        &self,
        project: ProjectId,
        patience: Duration,
        wanted: impl Fn(&CacheKey) -> bool,
    ) {
        let jobs: Vec<Arc<LiveJob>> = {
            let mut registry = self.registry();
            registry.closed.insert(project);
            let Registry { jobs, closed } = &*registry;
            let is_closed = |id| closed.contains(&id);
            let of_closed = |job: &&Arc<LiveJob>| job.project.is_some_and(is_closed);
            jobs.iter().filter(of_closed).cloned().collect()
        };
        for job in &jobs {
            if job.leavable && !wanted(&job.key) {
                job.left.send_replace(true);
            }
        }
        let registry = self.registry();
        let waited = self
            .settled
            .wait_timeout_while(registry, patience, |registry| {
                jobs.iter().any(|job| registry.is_unsettled(job))
            });
        if waited.is_ok_and(|(_, timeout)| timeout.timed_out()) {
            tracing::warn!(%project, "closed before a Job's submission was answered");
        }
    }

    fn registry(&self) -> MutexGuard<'_, Registry> {
        // Every update is a single push, removal or insert.
        self.registry.lock().unwrap_or_else(|e| e.into_inner())
    }
}
