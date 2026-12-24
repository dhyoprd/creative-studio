//! Who computes on a device: one Job at a time, in the order they came.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// How often a Job that waits looks whether anybody still wants it.
const TICK: Duration = Duration::from_millis(10);

/// The Jobs of one device: the one that computes, and behind it those that
/// wait.
#[derive(Default)]
pub(super) struct Queue {
    line: Mutex<Line>,
    moved: Condvar,
}

#[derive(Default)]
struct Line {
    next: u64,
    /// The first of them has its turn.
    tickets: VecDeque<u64>,
}

/// A Job's place in a [`Queue`], which it gives up when this is dropped, also
/// by a panic.
pub(super) struct Turn<'a> {
    queue: &'a Queue,
    ticket: u64,
}

impl Queue {
    /// Waits for the caller's turn. It calls `wait` once if there is anybody
    /// before it, and gives up its place with the error of `go_on`, which it
    /// asks all along.
    pub fn enter<E>(
        &self,
        go_on: impl Fn() -> Result<(), E>,
        wait: impl FnOnce(),
    ) -> Result<Turn<'_>, E> {
        let turn = self.join();
        let mut wait = Some(wait);
        loop {
            go_on()?;
            let line = self.line();
            if line.tickets.front() == Some(&turn.ticket) {
                drop(line);
                return Ok(turn);
            }
            if let Some(wait) = wait.take() {
                drop(line);
                wait();
                continue;
            }
            let waited = self.moved.wait_timeout(line, TICK);
            drop(waited.unwrap_or_else(|poisoned| poisoned.into_inner()));
        }
    }

    fn join(&self) -> Turn<'_> {
        let mut line = self.line();
        let ticket = line.next;
        line.next += 1;
        line.tickets.push_back(ticket);
        Turn {
            queue: self,
            ticket,
        }
    }

    fn line(&self) -> MutexGuard<'_, Line> {
        // Nothing that holds it can panic half-way through a change.
        self.line.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut line = self.queue.line();
        line.tickets.retain(|ticket| *ticket != self.ticket);
        drop(line);
        self.queue.moved.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    const GO_ON: fn() -> Result<(), ()> = || Ok(());

    #[test]
    fn jobs_take_turns_in_the_order_they_came() {
        let queue = Queue::default();
        let (waits, waiting) = mpsc::channel();
        let (tells, told) = mpsc::channel();
        std::thread::scope(|scope| {
            let first = queue
                .enter(GO_ON, || panic!("nobody is before it"))
                .unwrap();
            for job in 0..4 {
                let (queue, waits, tells) = (&queue, waits.clone(), tells.clone());
                scope.spawn(move || {
                    let _turn = queue.enter(GO_ON, || waits.send(()).unwrap()).unwrap();
                    tells.send(job).unwrap();
                });
                // Only the next one joins once this one has its place.
                waiting.recv().unwrap();
            }
            assert!(told.try_recv().is_err(), "the first still has its turn");
            drop(first);
        });
        assert_eq!(told.try_iter().collect::<Vec<_>>(), [0, 1, 2, 3]);
    }

    #[test]
    fn a_job_nobody_wants_any_more_gives_up_its_place() {
        let queue = Queue::default();
        let first = queue.enter(GO_ON, || ()).unwrap();

        assert_eq!(
            queue.enter(|| Err("cancelled"), || ()).err(),
            Some("cancelled")
        );

        assert_eq!(queue.line().tickets.len(), 1);
        drop(first);
        assert!(queue.enter(GO_ON, || panic!("nobody is before it")).is_ok());
    }

    #[test]
    fn a_job_that_panics_gives_up_its_turn() {
        let queue = Queue::default();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _turn = queue.enter(GO_ON, || ()).unwrap();
            panic!("a bug in a Model's code");
        }));
        assert!(panicked.is_err());
        assert!(queue.enter(GO_ON, || panic!("nobody is before it")).is_ok());
    }
}
