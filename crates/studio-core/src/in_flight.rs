//! Node executions in flight. A Run doesn't own the execution of its Node:
//! it listens to it. Cancelling a Run means it no longer wants what it
//! listens to, and an execution no Run wants stops. What becomes of a Job it
//! was waiting for is for the Job layer to decide.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use crate::api::NodeOutcome;
use crate::blobs::BlobStore;
use crate::compile::CacheKey;
use crate::exec::{GivesUp, Supervisor};
use crate::fallback::{Fallback, NodeFailure, NodeOutputs};
use crate::jobs::{JobId, JobPhase};
use crate::preview::FrameStreamId;
use crate::pricing::Estimate;
use crate::providers::EndpointId;
use crate::time::Rational;

/// What stopped a Run before it was over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stopped {
    Cancelled,
    ProjectClosed,
}

/// Set once a Run is to stop, for good. The Run shares it with the
/// executions it listens to.
pub(crate) type StopFlag = Arc<OnceLock<Stopped>>;

/// How a Node's execution ended.
pub(crate) type NodeResult = Result<(NodeOutcome, NodeOutputs), NodeFailure>;

/// What a listener hears about an execution.
pub(crate) enum Update {
    /// Its Job went to another Endpoint than the one compiled, where it is
    /// estimated to cost this much.
    FellBack(Box<Fallback>, Estimate),
    /// It submitted a Job, to this Endpoint. Only one listener hears this.
    Submitted(JobId, EndpointId),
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
    /// The Run's own flag, read here so that a cancel counts from the
    /// moment it is accepted, before the Run has stopped listening.
    run_stopped: StopFlag,
    tell: Box<dyn Fn(Update) + Send>,
}

/// One execution, and who listens to it.
#[derive(Default)]
pub(crate) struct Execution {
    audience: Arc<Mutex<Audience>>,
}

#[derive(Default)]
struct Audience {
    listeners: Vec<Listener>,
    /// How its Job last fell back, for whoever joins later.
    fell_back: Option<(Fallback, Estimate)>,
    /// Set once the executor was to stop, which it is for good.
    stopped: Option<Stopped>,
}

impl Audience {
    /// The listeners whose Runs still want the result.
    fn wanting(&self) -> impl Iterator<Item = &Listener> {
        self.listeners
            .iter()
            .filter(|listener| listener.run_stopped.get().is_none())
    }

    /// What stopped the executor, deciding that it is to stop if no Run wants
    /// the result: a cancel if any Run still here was cancelled, else a
    /// project that closed.
    fn stopped(&mut self) -> Option<Stopped> {
        if self.stopped.is_none() && self.wanting().next().is_none() {
            let mut reasons = self.listeners.iter().filter_map(|l| l.run_stopped.get());
            let cancelled = reasons.any(|why| *why == Stopped::Cancelled);
            self.stopped = Some(if cancelled {
                Stopped::Cancelled
            } else {
                Stopped::ProjectClosed
            });
        }
        self.stopped
    }

    /// Whether the Job of the executor is to be cancelled with it.
    fn gives_up_its_job(&mut self) -> bool {
        self.stopped() == Some(Stopped::Cancelled)
    }

    /// Adds `listener`, or hands it back if the execution is to stop.
    fn admit(&mut self, listener: Listener) -> Result<(), Listener> {
        if self.stopped().is_some() {
            return Err(listener);
        }
        if let Some((fallback, cost)) = &self.fell_back {
            (listener.tell)(Update::FellBack(Box::new(fallback.clone()), *cost));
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
    /// Listens to the execution of `key` for a Run whose flag is
    /// `run_stopped`, joining the one in flight if there is one. One whose
    /// result `is_cached` already is as good as over, so it is not joined: a
    /// new one finds the result. The execution comes back if this call
    /// started it, for the caller to carry out and [`land`].
    ///
    /// [`land`]: InFlight::land
    pub(crate) fn join(
        &self,
        key: CacheKey,
        run_stopped: StopFlag,
        is_cached: impl FnOnce() -> bool,
        tell: impl Fn(Update) + Send + 'static,
    ) -> (Ticket, Option<Arc<Execution>>) {
        let ticket = Ticket {
            key,
            listener: self.next_listener.fetch_add(1, Ordering::Relaxed),
        };
        let mut listener = Listener {
            id: ticket.listener,
            run_stopped,
            tell: Box::new(tell),
        };
        let mut executions = self.executions();
        let mut already_in_flight = false;
        if let Some(execution) = executions.get(&key) {
            if !is_cached() {
                match execution.audience().admit(listener) {
                    Ok(()) => return (ticket, None),
                    Err(refused) => listener = refused,
                }
            } else {
                already_in_flight = true;
            }
        }
        let execution = Arc::new(Execution::default());
        execution.audience().listeners.push(listener);
        if !already_in_flight {
            executions.insert(key, execution.clone());
        }
        (ticket, Some(execution))
    }

    /// Stops listening, for a Run that is to stop.
    pub(crate) fn leave(&self, ticket: Ticket) {
        let mut executions = self.executions();
        let Some(execution) = executions.get(&ticket.key) else {
            return;
        };
        let mut audience = execution.audience();
        // Asked while the Run is still here, to know why it stops.
        let stopped = audience.stopped();
        audience
            .listeners
            .retain(|listener| listener.id != ticket.listener);
        drop(audience);
        if stopped.is_some() {
            executions.remove(&ticket.key);
        }
    }

    /// Whether a Run still wants what `key` names from an execution in
    /// flight, which another Run would then join.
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
        lock(&self.audience)
    }
}

fn lock(audience: &Mutex<Audience>) -> MutexGuard<'_, Audience> {
    // As above: no update can panic half-way.
    audience.lock().unwrap_or_else(|e| e.into_inner())
}

impl Supervisor for Execution {
    fn is_cancelled(&self) -> bool {
        self.audience().stopped().is_some()
    }

    fn gives_up_its_job(&self) -> bool {
        self.audience().gives_up_its_job()
    }

    fn gives_up(&self) -> GivesUp {
        let audience = self.audience.clone();
        Box::new(move || lock(&audience).gives_up_its_job())
    }

    fn fell_back(&self, fallback: &Fallback, cost: Estimate) {
        let mut audience = self.audience();
        let told = audience.fell_back.as_ref();
        if told.is_some_and(|(told, _)| told == fallback) {
            // Heard both as it joined the Job and as that was submitted.
            return;
        }
        audience.fell_back = Some((fallback.clone(), cost));
        for listener in &audience.listeners {
            (listener.tell)(Update::FellBack(Box::new(fallback.clone()), cost));
        }
    }

    fn submitted(&self, job: &JobId, endpoint: &EndpointId) {
        if let Some(listener) = self.audience().wanting().next() {
            (listener.tell)(Update::Submitted(job.clone(), endpoint.clone()));
        }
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

    type Joined = (StopFlag, Receiver<Update>, Option<Arc<Execution>>);

    /// Joins as a Run would: with its own flag and somewhere to hear.
    fn join(in_flight: &InFlight) -> Joined {
        join_when(in_flight, false)
    }

    fn join_when(in_flight: &InFlight, cached: bool) -> Joined {
        let run_stopped = StopFlag::default();
        let (tell, heard) = mpsc::channel();
        let tell = move |update| {
            let _ = tell.send(update);
        };
        let (_, started) = in_flight.join(key(), run_stopped.clone(), || cached, tell);
        (run_stopped, heard, started)
    }

    #[test]
    fn an_execution_whose_result_is_cached_is_not_joined() {
        let in_flight = InFlight::default();
        let (_, first, started) = join(&in_flight);
        let execution = started.unwrap();

        let (_, _heard, next) = join_when(&in_flight, true);

        assert!(next.is_some(), "a new execution, which hits the cache");
        // The one before it still tells its own listeners.
        let result = Err(crate::exec::ExecError::failed("late").into());
        let blobs = BlobStore::new(std::path::PathBuf::new());
        in_flight.land(key(), &execution, result, &blobs);
        assert!(matches!(first.try_recv(), Ok(Update::Landed { .. })));
    }

    /// Cancel is accepted before the Run has stopped listening, and no Job
    /// may be submitted in between.
    #[test]
    fn an_execution_stops_the_moment_its_only_run_is_cancelled() {
        let in_flight = InFlight::default();
        let (run_stopped, _heard, started) = join(&in_flight);
        let execution = started.unwrap();
        assert!(!execution.is_cancelled());

        run_stopped.set(Stopped::Cancelled).unwrap();

        assert!(!in_flight.is_wanted(&key()), "nobody would join it");
        assert!(execution.is_cancelled());
        assert!(execution.gives_up_its_job());
    }

    #[test]
    fn an_execution_is_wanted_until_it_lands() {
        let in_flight = InFlight::default();
        assert!(!in_flight.is_wanted(&key()));
        let (_, _heard, started) = join(&in_flight);
        assert!(in_flight.is_wanted(&key()));

        let blobs = BlobStore::new(std::path::PathBuf::new());
        let result = Err(crate::exec::ExecError::failed("no").into());
        in_flight.land(key(), &started.unwrap(), result, &blobs);

        assert!(!in_flight.is_wanted(&key()));
    }

    #[test]
    fn an_execution_told_to_stop_is_not_joined() {
        let in_flight = InFlight::default();
        let (run_stopped, _heard, started) = join(&in_flight);
        run_stopped.set(Stopped::Cancelled).unwrap();
        assert!(started.unwrap().is_cancelled());

        let (_, _heard, next) = join(&in_flight);

        assert!(next.is_some(), "a new execution");
    }

    #[test]
    fn an_execution_gives_up_its_job_unless_a_closing_project_stopped_it() {
        use Stopped::{Cancelled, ProjectClosed};
        let cases = [
            ([Cancelled, Cancelled], true),
            ([Cancelled, ProjectClosed], true),
            ([ProjectClosed, ProjectClosed], false),
        ];
        for (reasons, gives_up) in cases {
            let in_flight = InFlight::default();
            let (first, _heard, started) = join(&in_flight);
            let (second, _heard, _) = join(&in_flight);
            let execution = started.unwrap();

            first.set(reasons[0]).unwrap();
            let asked_later = execution.gives_up();
            assert!(!asked_later(), "the other Run wants it");
            assert!(!execution.is_cancelled());
            second.set(reasons[1]).unwrap();

            assert_eq!(asked_later(), gives_up, "{reasons:?}");
            assert_eq!(execution.gives_up_its_job(), gives_up, "{reasons:?}");
            assert!(execution.is_cancelled());
        }
    }
}
