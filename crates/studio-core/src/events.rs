//! Fan-out of [`Event`]s to every in-process subscriber.

use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

use crate::api::Event;

/// A subscriber: takes each event and says whether it wants more.
type Subscriber = Box<dyn FnMut(&Event) -> bool + Send>;

/// Delivers each published event to every live subscriber, in publish order.
/// A subscriber that declines more events, or whose receiver was dropped,
/// is forgotten at the publish that finds out. Subscribers run while the
/// list is locked, so they must not subscribe in turn.
#[derive(Clone, Default)]
pub(crate) struct EventBus {
    subscribers: Arc<Mutex<Vec<Subscriber>>>,
}

impl EventBus {
    pub(crate) fn subscribe(&self) -> Receiver<Event> {
        let (tx, rx) = mpsc::channel();
        self.subscribe_with(move |event| tx.send(event.clone()).is_ok());
        rx
    }

    pub(crate) fn subscribe_with(&self, subscriber: impl FnMut(&Event) -> bool + Send + 'static) {
        self.lock().push(Box::new(subscriber));
    }

    pub(crate) fn publish(&self, event: &Event) {
        self.lock().retain_mut(|subscriber| subscriber(event));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Subscriber>> {
        // A panic while holding this lock can't leave the list inconsistent.
        self.subscribers.lock().unwrap_or_else(|e| e.into_inner())
    }
}
