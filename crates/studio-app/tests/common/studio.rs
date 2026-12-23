//! A client of the Command/Event API that doesn't say what carries it, so a
//! scenario written once runs in process and over JSON-RPC alike. It has
//! only the public seams: requests in, replies and events out.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use studio_core::api::{
    Command, ConnectionCommand, ConnectionReply, EngineEvent, Event, Reply, Request,
};
use studio_core::{
    EncodedFrame, Engine, Error, FrameOptions, FrameStreamId, FrameSubscription, ProjectId,
};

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

    /// From now on, receives every event of the engine itself.
    fn watch_engine(&mut self);

    /// The next event of the engine itself, waiting for it.
    fn next_engine_event(&mut self) -> EngineEvent;

    /// From now on, receives encoded preview frames of `stream`.
    fn subscribe_frames(&mut self, stream: FrameStreamId, options: FrameOptions);

    /// The next encoded frame of `stream`, waiting for it.
    fn next_frame(&mut self, stream: FrameStreamId) -> EncodedFrame;

    /// Stops receiving encoded preview frames of `stream`.
    fn unsubscribe_frames(&mut self, stream: FrameStreamId);
}

/// The engine itself, in this process, through its request and subscribe
/// methods.
pub struct InProcess {
    engine: Engine,
    events: Receiver<Event>,
    watched: BTreeSet<ProjectId>,
    engine_events: Option<Receiver<EngineEvent>>,
    frames: BTreeMap<FrameStreamId, FrameSubscription>,
}

impl InProcess {
    pub fn new(engine: &Engine) -> InProcess {
        InProcess {
            engine: engine.clone(),
            events: engine.subscribe(),
            watched: BTreeSet::new(),
            engine_events: None,
            frames: BTreeMap::new(),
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

    fn watch_engine(&mut self) {
        self.engine_events = Some(self.engine.subscribe_engine());
    }

    fn next_engine_event(&mut self) -> EngineEvent {
        self.engine_events
            .as_ref()
            .expect("the engine is watched")
            .recv_timeout(PATIENCE)
            .expect("an engine event within the patience")
    }

    fn subscribe_frames(&mut self, stream: FrameStreamId, options: FrameOptions) {
        let request = Request::new(Command::SubscribeFrames {
            stream,
            max_size: options.max_size,
            quality: options.quality,
        });
        match self.engine.request(request).expect("subscribe frames") {
            Reply::FramesSubscribed { stream: subscribed } if subscribed == stream => {}
            other => panic!("expected FramesSubscribed for {stream:?}, got {other:?}"),
        }
        let subscription = self
            .engine
            .take_frame_subscription(stream)
            .expect("a frame subscription");
        self.frames.insert(stream, subscription);
    }

    fn next_frame(&mut self, stream: FrameStreamId) -> EncodedFrame {
        let subscription = self
            .frames
            .get(&stream)
            .expect("subscribed to the frame stream");
        let encoded = subscription
            .recv_timeout(PATIENCE)
            .expect("a frame within the patience");
        assert_eq!(encoded.stream, stream);
        encoded
    }

    fn unsubscribe_frames(&mut self, stream: FrameStreamId) {
        match self
            .engine
            .request(Request::new(Command::UnsubscribeFrames { stream }))
            .expect("unsubscribe frames")
        {
            Reply::FramesUnsubscribed {
                stream: unsubscribed,
            } if unsubscribed == stream => {}
            other => panic!("expected FramesUnsubscribed for {stream:?}, got {other:?}"),
        }
        let subscription = self.frames.remove(&stream);
        assert!(subscription.is_some(), "a frame subscription to remove");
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

    fn watch_engine(&mut self) {
        match self.connection(ConnectionCommand::SubscribeEngine) {
            Ok(ConnectionReply::EngineSubscribed) => {}
            other => panic!("expected EngineSubscribed, got {other:?}"),
        }
    }

    fn next_engine_event(&mut self) -> EngineEvent {
        wire::Client::next_engine_event(self)
    }

    fn subscribe_frames(&mut self, stream: FrameStreamId, options: FrameOptions) {
        let request = Request::new(Command::SubscribeFrames {
            stream,
            max_size: options.max_size,
            quality: options.quality,
        });
        match self.request(request) {
            Ok(Reply::FramesSubscribed { stream: subscribed }) if subscribed == stream => {}
            other => panic!("expected FramesSubscribed for {stream:?}, got {other:?}"),
        }
    }

    fn next_frame(&mut self, stream: FrameStreamId) -> EncodedFrame {
        wire::Client::next_frame(self, stream)
    }

    fn unsubscribe_frames(&mut self, stream: FrameStreamId) {
        match self.request(Request::new(Command::UnsubscribeFrames { stream })) {
            Ok(Reply::FramesUnsubscribed {
                stream: unsubscribed,
            }) if unsubscribed == stream => {}
            other => panic!("expected FramesUnsubscribed for {stream:?}, got {other:?}"),
        }
    }
}
