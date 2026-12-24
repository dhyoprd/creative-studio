//! Worker threads that take work in the order it arrives.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

/// Work for one worker, such as executing one Node.
type Work = Box<dyn FnOnce() + Send>;

/// Worker threads sharing one queue, started as they are needed. Dropping the
/// pool lets the workers finish the work already queued, then stop.
pub(crate) struct WorkerPool {
    name: String,
    /// The most threads.
    size: usize,
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    /// Told of new work, and of the pool's end.
    news: Condvar,
}

#[derive(Default)]
struct Queue {
    work: VecDeque<Work>,
    threads: usize,
    /// How many of them have nothing to do.
    idle: usize,
    closed: bool,
}

impl WorkerPool {
    /// A pool of up to `size` threads (at least one), named `<name>-<n>`.
    pub(crate) fn new(name: &str, size: usize) -> std::io::Result<WorkerPool> {
        let pool = WorkerPool {
            name: name.to_owned(),
            size: size.max(1),
            shared: Arc::default(),
        };
        // The first is there from the start, so work never waits in vain.
        pool.start_worker(&mut pool.shared.queue())?;
        Ok(pool)
    }

    /// Queues `work` for the next free worker.
    pub(crate) fn spawn(&self, work: impl FnOnce() + Send + 'static) {
        let mut queue = self.shared.queue();
        queue.work.push_back(Box::new(work));
        if queue.work.len() > queue.idle
            && queue.threads < self.size
            && let Err(error) = self.start_worker(&mut queue)
        {
            tracing::warn!(pool = self.name, %error, "cannot start another worker");
        }
        self.shared.news.notify_one();
    }

    fn start_worker(&self, queue: &mut Queue) -> std::io::Result<()> {
        let shared = self.shared.clone();
        std::thread::Builder::new()
            .name(format!("{}-{}", self.name, queue.threads))
            .spawn(move || shared.take_work())?;
        queue.threads += 1;
        // Until it has taken its first work.
        queue.idle += 1;
        Ok(())
    }
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        self.shared.queue().closed = true;
        self.shared.news.notify_all();
    }
}

impl Shared {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        // Work runs with it unlocked, and nothing else can panic.
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn take_work(&self) {
        let mut queue = self.queue();
        loop {
            if let Some(work) = queue.work.pop_front() {
                queue.idle -= 1;
                drop(queue);
                work();
                queue = self.queue();
                queue.idle += 1;
            } else if queue.closed {
                return;
            } else {
                queue = self.news.wait(queue).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    #[test]
    fn as_many_work_at_once_as_the_pool_is_large() {
        let pool = WorkerPool::new("test", 3).unwrap();
        let together = Arc::new(Barrier::new(4));
        for _ in 0..3 {
            let together = together.clone();
            pool.spawn(move || {
                together.wait();
            });
        }

        together.wait();

        assert_eq!(pool.shared.queue().threads, 3);
    }

    #[test]
    fn a_dropped_pool_finishes_its_work_in_order() {
        let pool = WorkerPool::new("test", 1).unwrap();
        let (tell, heard) = mpsc::channel();
        for n in 0..5 {
            let tell = tell.clone();
            pool.spawn(move || tell.send(n).unwrap());
        }
        drop((pool, tell));

        let done: Vec<i32> = heard.iter().collect();

        assert_eq!(done, [0, 1, 2, 3, 4]);
        assert!(heard.recv_timeout(Duration::from_secs(1)).is_err());
    }
}
