//! The workspace's client of the Command/Event API (ADR-0002): the same
//! [`Request`], [`Reply`] and [`Event`] types as JSON-RPC, over an in-process
//! engine. It touches the engine only to `request` and to `subscribe_with`.
//!
//! Requests go to a worker thread, so the UI thread never waits on the engine.
//! Replies and events come back through one inbox, in the order the engine
//! produced them (a reply is sent only after its events), and each wakes the
//! UI with `request_repaint`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;

use studio_core::api::{Event, Reply, Request};
use studio_core::{Engine, Error};

/// What the engine has sent back since the UI last looked.
#[derive(Debug)]
pub enum Incoming {
    /// The engine answered a request.
    Replied(Box<Answer>),
    /// A project changed, or some work of it progressed.
    Event(Event),
}

/// A request and what the engine made of it.
#[derive(Debug)]
pub struct Answer {
    pub request: Request,
    pub result: Result<Reply, Error>,
}

/// The engine, as the UI talks to it.
pub struct Client {
    jobs: Option<Sender<Request>>,
    inbox: Receiver<Incoming>,
    worker: Option<JoinHandle<()>>,
    /// Requests sent whose replies the UI has not yet taken.
    pending: Arc<AtomicUsize>,
}

impl Client {
    /// Subscribes to `engine` and starts the worker that sends its requests.
    /// `ctx` is woken whenever something arrives.
    pub fn new(engine: Engine, ctx: egui::Context) -> Client {
        let (inbox_tx, inbox) = mpsc::channel();
        let (jobs, requests) = mpsc::channel::<Request>();
        let pending = Arc::new(AtomicUsize::new(0));

        let events = inbox_tx.clone();
        let wake = ctx.clone();
        engine.subscribe_with(move |event| {
            let delivered = events.send(Incoming::Event(event.clone())).is_ok();
            wake.request_repaint();
            delivered
        });

        let worker = std::thread::Builder::new()
            .name("studio-ui client".to_owned())
            .spawn(move || {
                for request in requests {
                    let result = engine.request(request.clone());
                    // A closed inbox means the UI is gone; nobody is left to tell.
                    let answer = Answer { request, result };
                    let _ = inbox_tx.send(Incoming::Replied(Box::new(answer)));
                    ctx.request_repaint();
                }
            })
            .expect("a thread for the engine client");

        Client {
            jobs: Some(jobs),
            inbox,
            worker: Some(worker),
            pending,
        }
    }

    /// Sends `request` from the worker thread; its [`Incoming::Replied`]
    /// arrives later.
    pub fn send(&self, request: Request) {
        let Some(jobs) = &self.jobs else { return };
        self.pending.fetch_add(1, Ordering::SeqCst);
        if jobs.send(request).is_err() {
            self.pending.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// Everything that has arrived and not been taken yet, oldest first.
    pub fn poll(&self) -> Vec<Incoming> {
        let arrived: Vec<Incoming> = self.inbox.try_iter().collect();
        let replies = arrived
            .iter()
            .filter(|incoming| matches!(incoming, Incoming::Replied(_)))
            .count();
        self.pending.fetch_sub(replies, Ordering::SeqCst);
        arrived
    }

    /// Whether a request is still waiting for its reply to be taken.
    pub fn is_busy(&self) -> bool {
        self.pending.load(Ordering::SeqCst) > 0
    }

    /// Stops sending, and returns once the engine has applied every request
    /// sent so far. What it replied is dropped.
    pub fn finish(&mut self) {
        self.jobs = None;
        if let Some(worker) = self.worker.take() {
            // The worker only panics if the engine does, which is reported there.
            let _ = worker.join();
        }
        self.pending.store(0, Ordering::SeqCst);
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.finish();
    }
}
