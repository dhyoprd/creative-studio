//! A fixed set of worker threads that run tasks in the order they arrive.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

type Task = Box<dyn FnOnce() + Send>;

/// Worker threads sharing one queue. Dropping the pool lets the workers
/// finish the tasks already queued, then stop.
pub(crate) struct WorkerPool {
    queue: Mutex<Sender<Task>>,
}

impl WorkerPool {
    /// A pool of `size` threads (at least one), named `<name>-<n>`.
    pub(crate) fn new(name: &str, size: usize) -> std::io::Result<WorkerPool> {
        let (queue, tasks) = mpsc::channel::<Task>();
        let tasks = Arc::new(Mutex::new(tasks));
        for n in 0..size.max(1) {
            let tasks = tasks.clone();
            std::thread::Builder::new()
                .name(format!("{name}-{n}"))
                .spawn(move || work(&tasks))?;
        }
        Ok(WorkerPool {
            queue: Mutex::new(queue),
        })
    }

    /// Queues `task` for the next free worker.
    pub(crate) fn spawn(&self, task: impl FnOnce() + Send + 'static) {
        let queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        // The workers only stop once this sender is dropped.
        queue
            .send(Box::new(task))
            .expect("the pool's workers outlive its queue");
    }
}

fn work(tasks: &Mutex<Receiver<Task>>) {
    loop {
        let task = {
            let tasks = tasks.lock().unwrap_or_else(|e| e.into_inner());
            match tasks.recv() {
                Ok(task) => task,
                Err(_) => return,
            }
        };
        task();
    }
}
