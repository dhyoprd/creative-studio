//! A fixed set of worker threads that take work in the order it arrives.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

/// Work for one worker, such as executing one Node.
type Work = Box<dyn FnOnce() + Send>;

/// Worker threads sharing one queue. Dropping the pool lets the workers
/// finish the work already queued, then stop.
pub(crate) struct WorkerPool {
    queue: Mutex<Sender<Work>>,
}

impl WorkerPool {
    /// A pool of `size` threads (at least one), named `<name>-<n>`.
    pub(crate) fn new(name: &str, size: usize) -> std::io::Result<WorkerPool> {
        let (queue, inbox) = mpsc::channel::<Work>();
        let inbox = Arc::new(Mutex::new(inbox));
        for n in 0..size.max(1) {
            let inbox = inbox.clone();
            std::thread::Builder::new()
                .name(format!("{name}-{n}"))
                .spawn(move || take_work(&inbox))?;
        }
        Ok(WorkerPool {
            queue: Mutex::new(queue),
        })
    }

    /// Queues `work` for the next free worker.
    pub(crate) fn spawn(&self, work: impl FnOnce() + Send + 'static) {
        let queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        // The workers only stop once this sender is dropped.
        queue
            .send(Box::new(work))
            .expect("the pool's workers outlive its queue");
    }
}

fn take_work(inbox: &Mutex<Receiver<Work>>) {
    loop {
        let work = {
            let inbox = inbox.lock().unwrap_or_else(|e| e.into_inner());
            match inbox.recv() {
                Ok(work) => work,
                Err(_) => return,
            }
        };
        work();
    }
}
