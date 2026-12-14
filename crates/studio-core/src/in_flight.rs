//! Node executions in flight. A Run doesn't own the execution of its Node:
//! it listens to it. Cancelling a Run stops it listening, and an execution
//! nobody listens to stops, unless a Job is at stake: that one carries on,
//! so the result that was paid for is still cached (ADR-0006).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::api::NodeOutcome;
use crate::blobs::BlobStore;
use crate::compile::CacheKey;
use crate::exec::{ExecError, Supervisor, Values};
use crate::jobs::JobId;

/// How an execution ended.
pub(crate) type Result = std::result::Result<(NodeOutcome, Values), ExecError>;

/// What a listener hears about an execution.
pub(crate) enum Update {
    /// It submitted a Job. Only one listener hears this.
    Submitted(JobId),
    /// Its Job is this far through, from 0 to 1.
    Progress(f32),
    /// It ended. The media of its outputs are in `blobs`.
    Landed { result: Result, blobs: BlobStore },
}

type Listener = Box<dyn Fn(Update) + Send>;

/// One listener's place on one execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ticket {
    key: CacheKey,
    listener: u64,
}

/// One execution, and who listens to it.
pub(crate) struct Execution {
    /// Set once the executor should stop.
    stopped: AtomicBool,
    audience: Mutex<Audience>,
}

#[derive(Default)]
struct Audience {
    listeners: Vec<(u64, Listener)>,
    /// Whether a Job was submitted, so the execution is seen through.
    committed: bool,
}

/// Every execution in flight, by the key of what it makes.
#[derive(Default)]
pub(crate) struct InFlight {
    executions: Mutex<HashMap<CacheKey, Arc<Execution>>>,
    next_listener: AtomicU64,
}

impl InFlight {
    /// Listens to the execution of `key`, joining the one in flight if there
    /// is one. The execution comes back if this call started it, for the
    /// caller to carry out and [`land`].
    ///
    /// [`land`]: InFlight::land
    pub(crate) fn join(
        &self,
        key: CacheKey,
        listener: impl Fn(Update) + Send + 'static,
    ) -> (Ticket, Option<Arc<Execution>>) {
        let ticket = Ticket {
            key,
            listener: self.next_listener.fetch_add(1, Ordering::Relaxed),
        };
        let mut executions = self.executions();
        if let Some(execution) = executions.get(&key) {
            execution
                .audience()
                .listeners
                .push((ticket.listener, Box::new(listener)));
            return (ticket, None);
        }
        let execution = Arc::new(Execution {
            stopped: AtomicBool::new(false),
            audience: Mutex::default(),
        });
        execution
            .audience()
            .listeners
            .push((ticket.listener, Box::new(listener)));
        executions.insert(key, execution.clone());
        (ticket, Some(execution))
    }

    /// Stops listening.
    pub(crate) fn leave(&self, ticket: Ticket) {
        let mut executions = self.executions();
        let Some(execution) = executions.get(&ticket.key) else {
            return;
        };
        let mut audience = execution.audience();
        audience.listeners.retain(|(id, _)| *id != ticket.listener);
        let abandoned = audience.listeners.is_empty() && !audience.committed;
        drop(audience);
        if abandoned {
            execution.stopped.store(true, Ordering::SeqCst);
            executions.remove(&ticket.key);
        }
    }

    /// Ends `execution` of `key`, telling its listeners how.
    pub(crate) fn land(
        &self,
        key: CacheKey,
        execution: &Arc<Execution>,
        result: Result,
        blobs: &BlobStore,
    ) {
        let mut executions = self.executions();
        if executions
            .get(&key)
            .is_some_and(|current| Arc::ptr_eq(current, execution))
        {
            executions.remove(&key);
        }
        for (_, listener) in execution.audience().listeners.drain(..) {
            listener(Update::Landed {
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
        // As above: each update is a single push, retain or drain.
        self.audience.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Supervisor for Execution {
    fn is_cancelled(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    fn commit_to_job(&self) -> bool {
        let mut audience = self.audience();
        if audience.listeners.is_empty() {
            return false;
        }
        audience.committed = true;
        true
    }

    fn submitted(&self, job: &JobId) {
        if let Some((_, listener)) = self.audience().listeners.first() {
            listener(Update::Submitted(job.clone()));
        }
    }

    fn progress(&self, progress: f32) {
        for (_, listener) in &self.audience().listeners {
            listener(Update::Progress(progress));
        }
    }
}
