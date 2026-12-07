//! One connection's view of the engine: its handshake, its subscriptions,
//! and the dispatch of its calls to the same API the in-process client uses.

use std::collections::BTreeMap;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use studio_core::api::{
    Command, ConnectionCommand, ConnectionReply, EVENT_NOTIFICATION, Event, ProtocolVersion, Reply,
    Request, Role,
};
use studio_core::{Engine, Error, ProjectId, Revision};

use super::jsonrpc::{self, Call};

pub(super) struct Session {
    engine: Engine,
    role: Role,
    shook_hands: bool,
    /// Each subscribed project, with the latest revision this connection
    /// has been sent or told about.
    subscriptions: BTreeMap<ProjectId, Revision>,
}

impl Session {
    /// A session for a client whose token has `role`.
    pub fn new(engine: Engine, role: Role) -> Session {
        Session {
            engine,
            role,
            shook_hands: false,
            subscriptions: BTreeMap::new(),
        }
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
    pub fn notification(&mut self, event: &Event) -> Option<String> {
        let Event::Changed {
            project, revision, ..
        } = event;
        let seen = self.subscriptions.get_mut(project)?;
        if *revision <= *seen {
            return None;
        }
        *seen = *revision;
        Some(jsonrpc::notification(EVENT_NOTIFICATION, event))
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
        if let ConnectionCommand::Handshake { protocol } = command {
            ProtocolVersion::CURRENT.admit(protocol)?;
            self.shook_hands = true;
            return Ok(ConnectionReply::Welcome {
                protocol: ProtocolVersion::CURRENT,
                role: self.role,
            });
        }
        if !self.shook_hands {
            return Err(Error::HandshakeRequired);
        }
        match command {
            ConnectionCommand::Handshake { .. } => unreachable!("handled above"),
            ConnectionCommand::Subscribe { project } => {
                let revision = self.current_revision(project)?;
                self.subscriptions.insert(project, revision);
                Ok(ConnectionReply::Subscribed { project, revision })
            }
            ConnectionCommand::Unsubscribe { project } => {
                self.subscriptions.remove(&project);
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
