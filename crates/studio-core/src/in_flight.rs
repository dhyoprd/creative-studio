//! Node executions in flight. A Run doesn't own the execution of its Node:
//! it listens to it. Cancelling a Run means it no longer wants what it
//! listens to, and an execution no Run wants stops, unless a Job is at
//! stake: that one carries on, so the result that was paid for is still
//! cached (ADR-0006).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::api::NodeOutcome;
use crate::blobs::BlobStore;
use crate::compile::CacheKey;
use crate::exec::{ExecError, Supervisor, Values};
use crate::jobs::{JobId, JobPhase};
use crate::preview::FrameStreamId;
use crate::time::Rational;

/// How a Node's execution ended.
pub(crate) type NodeResult = Result<(NodeOutcome, Values), ExecError>;

/// What a listener hears about an execution.
pub(crate) enum Update {
    /// It submitted a Job. Only one listener hears this.
    Submitted(JobId),
    /// Its Job is this far through, from 0 to 1, and in this phase if its
    /// Provider has said so.
    Progress(f32, Option<JobPhase>),
    /// It previewed a Frame, on this stream, which starts at this time.
    Previewed(FrameStreamId, Rational),
    /// It ended. The media of its outputs are in `blobs`.
    Landed {
        result: NodeResult,
        blobs: BlobStore,
    },
}

/// One listener's place on one execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ticket {
    key: CacheKey,
    listener: u64,
}

/// A Run's interest in an execution.
struct Listener {
    id: u64,
    /// The Run's cancel flag, read here so that a cancel counts from the
    /// moment it is accepted, before the Run has stopped listening.
    cancelled: Arc<AtomicBool>,
    tell: Box<dyn Fn(Update) + Send>,
}

/// One execution, and who listens to it.
#[derive(Default)]
pub(crate) struct Execution {
    audience: Mutex<Audience>,
}

#[derive(Default)]
struct Audience {
    listeners: Vec<Listener>,
    /// Whether a Job was submitted, so the execution is seen through.
    committed: bool,
    /// Set once the executor was to stop, which it is for good.
    stopped: bool,
    /// A Job submitted when nobody wanted to hear of it any more.
    unannounced: Option<JobId>,
}

impl Audience {
    /// The listeners whose Runs still want the result.
    fn wanting(&self) -> impl Iterator<Item = &Listener> {
        self.listeners
            .iter()
            .filter(|listener| !listener.cancelled.load(Ordering::SeqCst))
    }

    /// Whether the executor is to stop, deciding so if no Job is at stake
    /// and no Run wants the result.
    fn stopped(&mut self) -> bool {
        if !self.committed && self.wanting().next().is_none() {
            self.stopped = true;
        }
        self.stopped
    }

    /// Adds `listener`, or hands it back if the execution is to stop.
    fn admit(&mut self, listener: Listener) -> Result<(), Listener> {
        if self.stopped() {
            return Err(listener);
        }
        if !listener.cancelled.load(Ordering::SeqCst)
            && let Some(job) = self.unannounced.take()
        {
            (listener.tell)(Update::Submitted(job));
        }
        self.listeners.push(listener);
        Ok(())
    }
}

/// Every execution in flight, by the key of what it makes.
#[derive(Default)]
pub(crate) struct InFlight {
    executions: Mutex<HashMap<CacheKey, Arc<Execution>>>,
    next_listener: AtomicU64,
}

impl InFlight {
    /// Listens to the execution of `key` for a Run whose cancel flag is
    /// `cancelled`, joining the one in flight if there is one. One whose
    /// result `is_cached` already is as good as over, so it is not joined: a
    /// new one finds the result. The execution comes back if this call
    /// started it, for the caller to carry out and [`land`].
    ///
    /// [`land`]: InFlight::land
    pub(crate) fn join(
        &self,
        key: CacheKey,
        cancelled: Arc<AtomicBool>,
        is_cached: impl FnOnce() -> bool,
        tell: impl Fn(Update) + Send + 'static,
    ) -> (Ticket, Option<Arc<Execution>>) {
        let ticket = Ticket {
            key,
            listener: self.next_listener.fetch_add(1, Ordering::Relaxed),
        };
        let mut listener = Listener {
            id: ticket.listener,
            cancelled,
            tell: Box::new(tell),
        };
        let mut executions = self.executions();
        if let Some(execution) = executions.get(&key)
            && !is_cached()
        {
            match execution.audience().admit(listener) {
                Ok(()) => return (ticket, None),
                Err(refused) => listener = refused,
            }
        }
        let execution = Arc::new(Execution::default());
        execution.audience().listeners.push(listener);
        executions.insert(key, execution.clone());
        (ticket, Some(execution))
    }

    /// Whether an execution of `key` is in flight that another Run would join.
    pub(crate) fn holds(&self, key: &CacheKey) -> bool {
        self.executions().get(key).is_some_and(|execution| {
            let audience = execution.audience();
            !audience.stopped && (audience.committed || audience.wanting().next().is_some())
        })
    }

    /// Stops listening.
    pub(crate) fn leave(&self, ticket: Ticket) {
        let mut executions = self.executions();
        let Some(execution) = executions.get(&ticket.key) else {
            return;
        };
        let mut audience = execution.audience();
        audience
            .listeners
            .retain(|listener| listener.id != ticket.listener);
        let stopped = audience.stopped();
        drop(audience);
        if stopped {
            executions.remove(&ticket.key);
        }
    }

    /// Whether a Run still wants what `key` names from an execution in
    /// flight.
    pub(crate) fn is_wanted(&self, key: &CacheKey) -> bool {
        let executions = self.executions();
        executions
            .get(key)
            .is_some_and(|execution| execution.audience().wanting().next().is_some())
    }

    /// Ends `execution` of `key`, telling its listeners how.
    pub(crate) fn land(
        &self,
        key: CacheKey,
        execution: &Arc<Execution>,
        result: NodeResult,
        blobs: &BlobStore,
    ) {
        let mut executions = self.executions();
        if executions
            .get(&key)
            .is_some_and(|current| Arc::ptr_eq(current, execution))
        {
            executions.remove(&key);
        }
        for listener in execution.audience().listeners.drain(..) {
            (listener.tell)(Update::Landed {
                result: result.clone(),
                blobs: blobs.clone(),
            });
        }
    }

    fn executions(&self) -> MutexGuard<'_, HashMap<CacheKey, Arc<Execution>>> {
        // Every update is a single insert or remove, so no panic leaves the
        // map half-changed.
        self.executions.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Execution {
    fn audience(&self) -> MutexGuard<'_, Audience> {
        // As above: no update can panic half-way.
        self.audience.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Supervisor for Execution {
    fn is_cancelled(&self) -> bool {
        self.audience().stopped()
    }

    fn commit_to_job(&self) -> bool {
        let mut audience = self.audience();
        // Asked again after a submission made no Job, so none is at stake.
        audience.committed = false;
        audience.committed = !audience.stopped();
        audience.committed
    }

    fn submitted(&self, job: &JobId) {
        let mut audience = self.audience();
        if let Some(listener) = audience.wanting().next() {
            (listener.tell)(Update::Submitted(job.clone()));
            return;
        }
        audience.unannounced = Some(job.clone());
    }

    fn progress(&self, progress: f32, phase: Option<JobPhase>) {
        for listener in &self.audience().listeners {
            (listener.tell)(Update::Progress(progress, phase));
        }
    }

    fn previewed(&self, stream: FrameStreamId, pts: Rational) {
        for listener in &self.audience().listeners {
            (listener.tell)(Update::Previewed(stream, pts));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, Receiver};

    use super::*;
    use crate::blobs::BlobHash;

    fn key() -> CacheKey {
        CacheKey(BlobHash::of(b"a Node"))
    }

    type Joined = (Arc<AtomicBool>, Receiver<Update>, Option<Arc<Execution>>);

    /// Joins as a Run would: with its cancel flag and somewhere to hear.
    fn join(in_flight: &InFlight) -> Joined {
        join_when(in_flight, false)
    }

    fn join_when(in_flight: &InFlight, cached: bool) -> Joined {
        let cancelled = Arc::new(AtomicBool::new(false));
        let (tell, heard) = mpsc::channel();
        let tell = move |update| {
            let _ = tell.send(update);
        };
        let (_, started) = in_flight.join(key(), cancelled.clone(), || cached, tell);
        (cancelled, heard, started)
    }

    #[test]
    fn an_execution_whose_result_is_cached_is_not_joined() {
        let in_flight = InFlight::default();
        let (_, first, started) = join(&in_flight);
        let execution = started.unwrap();

        let (_, _heard, next) = join_when(&in_flight, true);

        assert!(next.is_some(), "a new execution, which hits the cache");
        // The one before it still tells its own listeners.
        let result = Err(crate::exec::ExecError::failed("late"));
        let blobs = BlobStore::new(std::path::PathBuf::new());
        in_flight.land(key(), &execution, result, &blobs);
        assert!(matches!(first.try_recv(), Ok(Update::Landed { .. })));
    }

    /// Cancel is accepted before the Run has stopped listening, and no Job
    /// may be submitted in between.
    #[test]
    fn a_run_that_was_cancelled_is_not_worth_a_job() {
        let in_flight = InFlight::default();
        let (cancelled, _heard, started) = join(&in_flight);
        let execution = started.unwrap();

        cancelled.store(true, Ordering::SeqCst);

        assert!(!in_flight.holds(&key()), "nobody would join it");
        assert!(!execution.commit_to_job());
        assert!(execution.is_cancelled());
    }

    #[test]
    fn an_execution_is_held_until_it_lands_or_nobody_wants_it() {
        let in_flight = InFlight::default();
        assert!(!in_flight.holds(&key()));
        let (cancelled, _heard, started) = join(&in_flight);
        let execution = started.unwrap();
        assert!(in_flight.holds(&key()));

        // Its Job is seen through, even once the Run is cancelled.
        assert!(execution.commit_to_job());
        cancelled.store(true, Ordering::SeqCst);
        assert!(in_flight.holds(&key()));

        let blobs = BlobStore::new(std::path::PathBuf::new());
        in_flight.land(key(), &execution, Err(ExecError::Cancelled), &blobs);
        assert!(!in_flight.holds(&key()));
    }

    #[test]
    fn an_execution_told_to_stop_is_not_joined() {
        let in_flight = InFlight::default();
        let (cancelled, _heard, started) = join(&in_flight);
        cancelled.store(true, Ordering::SeqCst);
        assert!(started.unwrap().is_cancelled());

        let (_, _heard, next) = join(&in_flight);

        assert!(next.is_some(), "a new execution");
    }

    #[test]
    fn a_job_no_run_was_left_to_hear_of_is_told_to_the_one_that_joins() {
        let in_flight = InFlight::default();
        let (cancelled, first, started) = join(&in_flight);
        let execution = started.unwrap();
        assert!(execution.commit_to_job());
        cancelled.store(true, Ordering::SeqCst);
        execution.submitted(&JobId("job-1".to_owned()));

        let (_, second, started) = join(&in_flight);

        assert!(started.is_none(), "the Job is shared");
        assert!(matches!(second.try_recv(), Ok(Update::Submitted(job)) if job.0 == "job-1"));
        assert!(first.try_recv().is_err());
    }
}
