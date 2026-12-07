//! One connection's view of the engine: its handshake, its subscriptions,
//! and the dispatch of its calls to the same API the in-process client uses.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use studio_core::api::{
    Command, ConnectionCommand, ConnectionReply, EVENT_NOTIFICATION, Event, ProtocolVersion, Reply,
    Request, Role,
};
use studio_core::{Engine, Error, ProjectId, Revision};

use super::jsonrpc::{self, Call};

pub(super) struct Connection {
    engine: Engine,
    role: Role,
    shook_hands: bool,
    subscriptions: Subscriptions,
}

impl Connection {
    /// A connection for a client whose token has `role`.
    pub fn new(engine: Engine, role: Role) -> Connection {
        Connection {
            engine,
            role,
            shook_hands: false,
            subscriptions: Subscriptions::default(),
        }
    }

    /// The projects this connection subscribes to, as they change.
    pub fn subscriptions(&self) -> Subscriptions {
        self.subscriptions.clone()
    }

    /// Handles one text message and returns the response to send, if any.
    /// It may block on the engine.
    pub fn handle(&mut self, text: &str) -> Option<String> {
        let call = match Call::parse(text) {
            Ok(call) => call,
            Err(response) => return Some(response),
        };
        let outcome = self.dispatch(&call.method, call.body.clone());
        call.respond(outcome)
    }

    /// The notification to send for `event`, if this connection subscribed
    /// to its project and hasn't seen its revision yet.
    pub fn notification(&self, event: &Event) -> Option<String> {
        self.subscriptions
            .take(event)
            .then(|| jsonrpc::notification(EVENT_NOTIFICATION, event))
    }

    fn dispatch(&mut self, method: &str, body: Map<String, Value>) -> Result<Value, Error> {
        if ConnectionCommand::METHODS.contains(&method) {
            if body.contains_key("expect_revision") {
                return Err(Error::InvalidRequest {
                    reason: format!("{method} targets no project revision, so it can't expect one"),
                });
            }
            let reply = self.connection(decode(body)?)?;
            return encode(&reply);
        }
        if !self.shook_hands {
            return Err(Error::HandshakeRequired);
        }
        let reply: Reply = self.engine.request(decode::<Request>(body)?)?;
        encode(&reply)
    }

    fn connection(&mut self, command: ConnectionCommand) -> Result<ConnectionReply, Error> {
        match command {
            ConnectionCommand::Handshake { protocol } => {
                ProtocolVersion::CURRENT.admit(protocol)?;
                self.shook_hands = true;
                Ok(ConnectionReply::Welcome {
                    protocol: ProtocolVersion::CURRENT,
                    role: self.role,
                })
            }
            _ if !self.shook_hands => Err(Error::HandshakeRequired),
            ConnectionCommand::Subscribe { project } => {
                let revision = self.current_revision(project)?;
                self.subscriptions.lock().insert(project, revision);
                Ok(ConnectionReply::Subscribed { project, revision })
            }
            ConnectionCommand::Unsubscribe { project } => {
                self.subscriptions.lock().remove(&project);
                Ok(ConnectionReply::Unsubscribed { project })
            }
        }
    }

    fn current_revision(&self, project: ProjectId) -> Result<Revision, Error> {
        match self
            .engine
            .request(Request::new(Command::Snapshot { project }))?
        {
            Reply::Snapshot { snapshot } => Ok(snapshot.revision),
            other => Err(Error::Internal {
                message: format!("a snapshot request replied {other:?}"),
            }),
        }
    }
}

/// Each subscribed project, with the latest revision its connection has been
/// sent or told about. Shared with the connection's event subscriber, so the
/// events of other projects are dropped as they are published.
#[derive(Clone, Default)]
pub(super) struct Subscriptions(Arc<Mutex<BTreeMap<ProjectId, Revision>>>);

impl Subscriptions {
    /// Whether `event` is of a subscribed project.
    pub fn wants(&self, event: &Event) -> bool {
        self.lock().contains_key(&event.project())
    }

    /// Whether to send `event`: it is of a subscribed project and, if it
    /// brings a revision, newer than any revision sent for it. A revision
    /// sent is recorded.
    fn take(&self, event: &Event) -> bool {
        let mut subscriptions = self.lock();
        let Some(seen) = subscriptions.get_mut(&event.project()) else {
            return false;
        };
        match event.revision() {
            None => true,
            Some(revision) if revision > *seen => {
                *seen = revision;
                true
            }
            Some(_) => false,
        }
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<ProjectId, Revision>> {
        // Every update is a single insert, remove or assignment.
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn decode<T: DeserializeOwned>(body: Map<String, Value>) -> Result<T, Error> {
    serde_json::from_value(Value::Object(body)).map_err(|error| Error::InvalidRequest {
        reason: error.to_string(),
    })
}

fn encode(reply: &impl Serialize) -> Result<Value, Error> {
    serde_json::to_value(reply).map_err(|error| Error::Internal {
        message: format!("cannot encode a reply: {error}"),
    })
}
