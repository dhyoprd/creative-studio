//! Something that takes long to make, such as pipelines on a software adapter. It is
//! made once, on a thread of its own, so that whoever waits for it can stop at any
//! time.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use crate::uploads::ASK_AGAIN;

/// Why there is none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotMade {
    /// Nobody waits for it any more. It is made all the same.
    Stopped,
    /// Making it went wrong. Whoever asks next has it tried again.
    Broken,
}

pub(crate) struct MadeOnce<T> {
    /// What its thread is called.
    name: &'static str,
    state: Mutex<State<T>>,
    changed: Condvar,
}

enum State<T> {
    Unasked,
    Making,
    Made(Arc<T>),
    Broken,
}

impl<T: Send + Sync + 'static> MadeOnce<T> {
    pub(crate) fn new(name: &'static str) -> Arc<MadeOnce<T>> {
        Arc::new(MadeOnce {
            name,
            state: Mutex::new(State::Unasked),
            changed: Condvar::new(),
        })
    }

    /// What `make` makes, if nobody had it made before. Waits for it as long as
    /// `goes_on` says so.
    pub(crate) fn wait(
        self: &Arc<Self>,
        make: impl FnOnce() -> T + Send + 'static,
        goes_on: impl Fn() -> bool,
    ) -> Result<Arc<T>, NotMade> {
        let mut state = self.state();
        if let State::Unasked | State::Broken = *state {
            let to = self.clone();
            let thread = std::thread::Builder::new().name(self.name.to_owned());
            let started = thread.spawn(move || to.put(make));
            started.map_err(|_| NotMade::Broken)?;
            *state = State::Making;
        }
        loop {
            match &*state {
                State::Made(made) => return Ok(made.clone()),
                State::Broken => return Err(NotMade::Broken),
                State::Unasked | State::Making => {}
            }
            if !goes_on() {
                return Err(NotMade::Stopped);
            }
            let woken = self.changed.wait_timeout(state, ASK_AGAIN);
            state = woken.unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    fn put(&self, make: impl FnOnce() -> T) {
        // Nothing of it is used if it panics.
        let made = catch_unwind(AssertUnwindSafe(make));
        *self.state() = match made {
            Ok(made) => State::Made(Arc::new(made)),
            Err(_) => State::Broken,
        };
        self.changed.notify_all();
    }

    fn state(&self) -> MutexGuard<'_, State<T>> {
        // Only ever set whole.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn whoever_stops_waiting_is_let_go_while_it_is_still_made() {
        let once = MadeOnce::new("a test");
        let (finish, finished) = mpsc::channel::<()>();
        let make = move || {
            finished.recv().unwrap();
            7
        };

        assert_eq!(once.wait(make, || false), Err(NotMade::Stopped));

        finish.send(()).unwrap();
        let again = || unreachable!("it is made once");
        assert_eq!(once.wait(again, || true), Ok(Arc::new(7)));
    }

    #[test]
    fn a_cancel_while_waiting_is_noticed() {
        let once = MadeOnce::<()>::new("a test");
        let (_held, never) = mpsc::channel::<()>();
        let asked = AtomicBool::new(false);
        let goes_on = || !asked.swap(true, Ordering::SeqCst);

        let waited = once.wait(move || never.recv().unwrap_or_default(), goes_on);

        assert_eq!(waited, Err(NotMade::Stopped));
    }

    #[test]
    fn what_went_wrong_is_tried_again() {
        let once = MadeOnce::<u8>::new("a test");

        let broken = once.wait(|| panic!("as the test wants"), || true);

        assert_eq!(broken, Err(NotMade::Broken));
        assert_eq!(once.wait(|| 7, || true), Ok(Arc::new(7)));
    }
}
