//! Fan-out of [`Event`]s to every in-process subscriber.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use crate::api::Event;

/// Delivers each published event to every live subscriber, in publish order.
/// A subscriber that drops its receiver is forgotten at the next publish.
#[derive(Clone, Default)]
pub(crate) struct EventBus {
    subscribers: Arc<Mutex<Vec<Sender<Event>>>>,
}

impl EventBus {
    pub(crate) fn subscribe(&self) -> Receiver<Event> {
        let (tx, rx) = mpsc::channel();
        self.lock().push(tx);
        rx
    }

    pub(crate) fn publish(&self, event: &Event) {
        self.lock()
            .retain(|subscriber| subscriber.send(event.clone()).is_ok());
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Sender<Event>>> {
        // A panic while holding this lock can't leave the list inconsistent.
        self.subscribers.lock().unwrap_or_else(|e| e.into_inner())
    }
}
