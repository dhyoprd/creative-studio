//! A client of the Command/Event API that doesn't say what carries it, so a
//! scenario written once runs in process and over JSON-RPC alike. It has
//! only the public seams: requests in, replies and events out.

use std::collections::BTreeSet;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use studio_core::api::{ConnectionCommand, ConnectionReply, Event, Reply, Request};
use studio_core::{Engine, Error, ProjectId};

use super::wire;

/// How long a client waits for an event before it fails.
const PATIENCE: Duration = Duration::from_secs(60);

pub trait Studio {
    /// Sends one request and waits for its reply.
    fn request(&mut self, request: Request) -> Result<Reply, Error>;

    /// From now on, receives every event of `project`.
    fn watch(&mut self, project: ProjectId);

    /// The next event of a watched project, waiting for it.
    fn next_event(&mut self) -> Event;
}

/// The engine itself, in this process, through its request and subscribe
/// methods.
pub struct InProcess {
    engine: Engine,
    events: Receiver<Event>,
    watched: BTreeSet<ProjectId>,
}

impl InProcess {
    pub fn new(engine: &Engine) -> InProcess {
        InProcess {
            engine: engine.clone(),
            events: engine.subscribe(),
            watched: BTreeSet::new(),
        }
    }
}

impl Studio for InProcess {
    fn request(&mut self, request: Request) -> Result<Reply, Error> {
        self.engine.request(request)
    }

    fn watch(&mut self, project: ProjectId) {
        self.watched.insert(project);
    }

    fn next_event(&mut self) -> Event {
        loop {
            let event = self
                .events
                .recv_timeout(PATIENCE)
                .expect("an event within the patience");
            if self.watched.contains(&event.project()) {
                return event;
            }
        }
    }
}

/// A connection to a headless engine that has shaken hands: watching a
/// project subscribes the connection to it.
impl Studio for wire::Client {
    fn request(&mut self, request: Request) -> Result<Reply, Error> {
        wire::Client::request(self, request)
    }

    fn watch(&mut self, project: ProjectId) {
        match self.connection(ConnectionCommand::Subscribe { project }) {
            Ok(ConnectionReply::Subscribed { .. }) => {}
            other => panic!("expected Subscribed, got {other:?}"),
        }
    }

    fn next_event(&mut self) -> Event {
        wire::Client::next_event(self)
    }
}
