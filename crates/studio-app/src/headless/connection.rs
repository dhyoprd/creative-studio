//! One connection's view of the engine: its handshake, its subscriptions,
//! and the dispatch of its calls to the same API the in-process client uses.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use studio_core::api::{
    Command, ConnectionCommand, ConnectionReply, EVENT_NOTIFICATION, Event, ProtocolVersion, Reply,
    Request, Role,
};
use studio_core::{
    EncodedFrame, Engine, Error, FrameOptions, FrameRecvError, FrameStreamId, FrameSubscription,
    ProjectId, Revision,
};
use tokio::sync::Notify;

use super::jsonrpc::{self, Call};

/// How long a forwarder waits for the next frame before checking whether its
/// connection is still alive.
const FRAME_WAIT: Duration = Duration::from_millis(100);

/// One connection's newest-wins frame mailbox. Each active stream holds one
/// slot; a slow socket overwrites older unsent frames instead of queuing them.
pub(super) struct FrameMailbox {
    state: Mutex<MailboxState>,
    notify: Notify,
}

#[derive(Default)]
struct MailboxState {
    active: BTreeMap<FrameStreamId, u64>,
    frames: BTreeMap<FrameStreamId, (u64, EncodedFrame)>,
}

impl FrameMailbox {
    pub(super) fn new() -> FrameMailbox {
        FrameMailbox {
            state: Mutex::new(MailboxState::default()),
            notify: Notify::new(),
        }
    }

    /// Marks `stream` as accepting frames of `generation`, dropping any
    /// earlier queued frame for it.
    pub(super) fn activate(&self, stream: FrameStreamId, generation: u64) {
        let mut state = self.lock();
        state.active.insert(stream, generation);
        state.frames.remove(&stream);
    }

    /// Stops accepting and drops any queued frame for `stream`.
    pub(super) fn remove(&self, stream: FrameStreamId) {
        let mut state = self.lock();
        state.active.remove(&stream);
        state.frames.remove(&stream);
    }

    /// Stops accepting and drops every queued frame.
    pub(super) fn clear(&self) {
        let mut state = self.lock();
        state.active.clear();
        state.frames.clear();
    }

    /// Queues `frame` for `stream` if `generation` is the active one,
    /// replacing any unsent frame for the stream.
    pub(super) fn publish(&self, stream: FrameStreamId, generation: u64, frame: EncodedFrame) {
        let mut state = self.lock();
        if state.active.get(&stream) != Some(&generation) {
            return;
        }
        state.frames.insert(stream, (generation, frame));
        drop(state);
        self.notify.notify_one();
    }

    /// Waits for the next queued frame of an active stream.
    pub(super) async fn next(&self) -> EncodedFrame {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            if let Some(frame) = self.take_next() {
                return frame;
            }
            notified.await;
        }
    }

    fn take_next(&self) -> Option<EncodedFrame> {
        let mut state = self.lock();
        let mut stale = Vec::new();
        let mut chosen = None;
        for (stream, (generation, _)) in &state.frames {
            if state.active.get(stream) == Some(generation) {
                if chosen.is_none() {
                    chosen = Some(*stream);
                }
            } else {
                stale.push(*stream);
            }
        }
        for stream in stale {
            state.frames.remove(&stream);
        }
        let stream = chosen?;
        let (_, frame) = state.frames.remove(&stream)?;
        Some(frame)
    }

    fn lock(&self) -> MutexGuard<'_, MailboxState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }
}

pub(super) struct Connection {
    engine: Engine,
    role: Role,
    shook_hands: bool,
    subscriptions: Subscriptions,
    frames: BTreeMap<FrameStreamId, (u64, FrameSubscription)>,
    next_generation: u64,
    mailbox: Arc<FrameMailbox>,
}

impl Connection {
    /// A connection for a client whose token has `role`.
    pub fn new(engine: Engine, role: Role, mailbox: Arc<FrameMailbox>) -> Connection {
        Connection {
            engine,
            role,
            shook_hands: false,
            subscriptions: Subscriptions::default(),
            frames: BTreeMap::new(),
            next_generation: 0,
            mailbox,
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
        let Request {
            expect_revision,
            command,
        } = decode::<Request>(body)?;
        let reply = match command {
            Command::SubscribeFrames {
                stream,
                max_size,
                quality,
            } => {
                expect_no_revision(expect_revision, "subscribe_frames")?;
                self.subscribe_frames(stream, FrameOptions { max_size, quality })?
            }
            Command::UnsubscribeFrames { stream } => {
                expect_no_revision(expect_revision, "unsubscribe_frames")?;
                self.unsubscribe_frames(stream)
            }
            command => self.engine.request(Request {
                expect_revision,
                command,
            })?,
        };
        encode(&reply)
    }

    /// Starts forwarding `stream`'s frames to this connection's frame mailbox
    /// as they are encoded, replacing any earlier subscription on the same
    /// stream.
    fn subscribe_frames(
        &mut self,
        stream: FrameStreamId,
        options: FrameOptions,
    ) -> Result<Reply, Error> {
        let subscription = self.engine.subscribe_frames(stream, options)?;
        self.next_generation = self.next_generation.wrapping_add(1);
        let generation = self.next_generation;
        if let Some((_, previous)) = self.frames.remove(&stream) {
            previous.close();
        }
        self.mailbox.activate(stream, generation);
        let receiver = subscription.clone();
        let mailbox = Arc::clone(&self.mailbox);
        let spawned = std::thread::Builder::new()
            .name("studio-app-frames".into())
            .spawn(move || {
                loop {
                    match receiver.recv_timeout(FRAME_WAIT) {
                        Ok(frame) => mailbox.publish(stream, generation, frame),
                        Err(FrameRecvError::Timeout) => continue,
                        Err(FrameRecvError::Ended | FrameRecvError::Closed) => break,
                    }
                }
            });
        if let Err(error) = spawned {
            subscription.close();
            self.mailbox.remove(stream);
            return Err(Error::FrameSubscriptionFailed {
                reason: format!("cannot start a frame forwarder: {error}"),
            });
        }
        self.frames.insert(stream, (generation, subscription));
        Ok(Reply::FramesSubscribed { stream })
    }

    /// Stops forwarding `stream`'s frames, if this connection subscribed to
    /// them.
    fn unsubscribe_frames(&mut self, stream: FrameStreamId) -> Reply {
        if let Some((_, subscription)) = self.frames.remove(&stream) {
            subscription.close();
        }
        self.mailbox.remove(stream);
        Reply::FramesUnsubscribed { stream }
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

impl Drop for Connection {
    fn drop(&mut self) {
        for (_, subscription) in self.frames.values() {
            subscription.close();
        }
        self.mailbox.clear();
    }
}

fn expect_no_revision(expect: Option<Revision>, command: &str) -> Result<(), Error> {
    match expect {
        None => Ok(()),
        Some(_) => Err(Error::InvalidRequest {
            reason: format!("{command} targets no project revision, so it can't expect one"),
        }),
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
