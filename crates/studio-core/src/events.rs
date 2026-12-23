//! Fan-out of events to every in-process subscriber.

use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

use crate::api::Event;

/// A subscriber: takes each event and says whether it wants more.
type Subscriber<E> = Box<dyn FnMut(&E) -> bool + Send>;

/// Delivers each published event to every live subscriber, in publish order.
/// A subscriber that declines more events, or whose receiver was dropped,
/// is forgotten at the publish that finds out. Subscribers run while the
/// list is locked, so they must not subscribe in turn. One bus carries the
/// projects' events, and another the engine's own.
pub(crate) struct EventBus<E = Event> {
    subscribers: Arc<Mutex<Vec<Subscriber<E>>>>,
}

impl<E> Clone for EventBus<E> {
    fn clone(&self) -> Self {
        EventBus {
            subscribers: self.subscribers.clone(),
        }
    }
}

impl<E> Default for EventBus<E> {
    fn default() -> Self {
        EventBus {
            subscribers: Arc::default(),
        }
    }
}

impl<E: Clone + Send + 'static> EventBus<E> {
    pub(crate) fn subscribe(&self) -> Receiver<E> {
        let (tx, rx) = mpsc::channel();
        self.subscribe_with(move |event| tx.send(event.clone()).is_ok());
        rx
    }

    pub(crate) fn subscribe_with(&self, subscriber: impl FnMut(&E) -> bool + Send + 'static) {
        self.lock().push(Box::new(subscriber));
    }

    pub(crate) fn publish(&self, event: &E) {
        self.lock().retain_mut(|subscriber| subscriber(event));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Subscriber<E>>> {
        // A panic while holding this lock can't leave the list inconsistent.
        self.subscribers.lock().unwrap_or_else(|e| e.into_inner())
    }
}
