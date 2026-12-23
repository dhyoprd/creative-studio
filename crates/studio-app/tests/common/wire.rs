//! A plain JSON-RPC 2.0 client of a headless engine, over WebSocket. It
//! knows nothing of how the engine was started, so the demo example shares it
//! with the tests.

use std::collections::{BTreeMap, VecDeque};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use serde_json::{Value, json};
use studio_core::Error;
use studio_core::api::{
    Command, ConnectionCommand, ConnectionReply, ENGINE_EVENT_NOTIFICATION, EVENT_NOTIFICATION,
    EngineEvent, Event, ProtocolVersion, Reply, Request,
};
use studio_core::{EncodedFrame, FrameStreamId, decode_frame_message};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::{HeaderName, HeaderValue};
use tungstenite::{Message, WebSocket};

/// How long a client waits for any one message before it fails: as long as
/// the in-process client waits for an event, so the scenario has the same
/// patience on either transport.
const PATIENCE: Duration = Duration::from_secs(60);

/// Attempts a WebSocket upgrade at `addr` with exactly these extra headers,
/// which replace any default of the same name.
pub fn upgrade(addr: SocketAddr, headers: &[(&str, &str)]) -> Result<Client, tungstenite::Error> {
    let mut request = format!("ws://{addr}").into_client_request()?;
    for (name, value) in headers {
        let name = HeaderName::from_bytes(name.as_bytes()).unwrap();
        request
            .headers_mut()
            .insert(name, HeaderValue::from_str(value).unwrap());
    }
    let stream = TcpStream::connect(addr).expect("connect to the engine");
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    match tungstenite::client(request, stream) {
        Ok((socket, _)) => Ok(Client::new(socket)),
        Err(tungstenite::HandshakeError::Failure(error)) => Err(error),
        Err(tungstenite::HandshakeError::Interrupted(_)) => panic!("blocking handshake"),
    }
}

/// A connection to the engine at `addr` that presented `token` and shook
/// hands at the current protocol version.
pub fn connect(addr: SocketAddr, token: &str) -> Client {
    let bearer = format!("Bearer {token}");
    let mut client = upgrade(addr, &[("Authorization", &bearer)]).expect("upgrade with the token");
    client
        .connection(ConnectionCommand::Handshake {
            protocol: ProtocolVersion::CURRENT,
        })
        .expect("handshake");
    client
}

/// A JSON-RPC error object as it came over the wire.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    /// The typed engine error the `data` member carries.
    pub fn typed(&self) -> Error {
        let data = self.data.clone().expect("a typed error carries data");
        let error: Error = serde_json::from_value(data).expect("data is a studio_core::Error");
        assert_eq!(
            self.code,
            i64::from(error.code()),
            "the code is the error's"
        );
        assert_eq!(
            self.message,
            error.to_string(),
            "the message is the error's"
        );
        error
    }
}

pub struct Client {
    socket: WebSocket<TcpStream>,
    next_id: u64,
    notifications: VecDeque<Value>,
    /// Binary frames that arrived while waiting for a reply or event,
    /// grouped by stream so another stream's frame never breaks the wait.
    frames: BTreeMap<FrameStreamId, VecDeque<EncodedFrame>>,
    /// Every text message received, one a line.
    transcript: String,
}

impl Client {
    fn new(socket: WebSocket<TcpStream>) -> Self {
        Self {
            socket,
            next_id: 1,
            notifications: VecDeque::new(),
            frames: BTreeMap::new(),
            transcript: String::new(),
        }
    }

    /// Sends one request object (without `jsonrpc` and `id`) and waits for
    /// its response, queueing any notifications that arrive first.
    pub fn call(&mut self, body: Value) -> Result<Value, RpcError> {
        let id = self.next_id;
        self.next_id += 1;
        let mut message = body;
        message["jsonrpc"] = json!("2.0");
        message["id"] = json!(id);
        self.send_text(&message.to_string());
        loop {
            let response = self.receive_notification();
            if response.get("id").is_none() {
                self.notifications.push_back(response);
                continue;
            }
            assert_eq!(response["jsonrpc"], "2.0", "{response}");
            assert_eq!(response["id"], json!(id), "{response}");
            return parse_outcome(&response);
        }
    }

    /// The same request the in-process client sends, over the wire. A
    /// Provider Key serializes with nothing, so its text is added by hand.
    pub fn request(&mut self, request: Request) -> Result<Reply, Error> {
        let mut body = serde_json::to_value(&request).unwrap();
        if let Command::SetProviderKey { key, .. } = &request.command {
            body["params"]["key"] = json!(key.expose());
        }
        self.call(body)
            .map(|result| serde_json::from_value(result).expect("a Reply"))
            .map_err(|error| error.typed())
    }

    pub fn connection(&mut self, command: ConnectionCommand) -> Result<ConnectionReply, Error> {
        let body = serde_json::to_value(&command).unwrap();
        self.call(body)
            .map(|result| serde_json::from_value(result).expect("a ConnectionReply"))
            .map_err(|error| error.typed())
    }

    /// The next encoded frame of `stream`, waiting for it. Frames of other
    /// streams and event notifications that arrive first are queued.
    pub fn next_frame(&mut self, stream: FrameStreamId) -> EncodedFrame {
        if let Some(encoded) = self.frames.get_mut(&stream).and_then(VecDeque::pop_front) {
            return encoded;
        }
        loop {
            match self.read() {
                Message::Binary(bytes) => {
                    let encoded = decode_frame_message(&bytes)
                        .expect("the binary message is an encoded frame");
                    if encoded.stream == stream {
                        return encoded;
                    }
                    self.buffer_frame(encoded);
                }
                Message::Text(text) => {
                    let notification: Value = serde_json::from_str(text.as_str()).expect("JSON");
                    assert!(notification.get("id").is_none(), "{notification}");
                    self.notifications.push_back(notification);
                }
                other => panic!("expected a binary frame or an event, got {other:?}"),
            }
        }
    }

    /// The next event notification, waiting for it if none is queued.
    pub fn next_event(&mut self) -> Event {
        serde_json::from_value(self.next_notification(EVENT_NOTIFICATION)).expect("an Event")
    }

    /// The next notification of an event of the engine itself, waiting for
    /// it if none is queued.
    pub fn next_engine_event(&mut self) -> EngineEvent {
        serde_json::from_value(self.next_notification(ENGINE_EVENT_NOTIFICATION))
            .expect("an EngineEvent")
    }

    /// The params of the next notification with `method`. Any of the other
    /// kind that arrives first is queued.
    fn next_notification(&mut self, method: &str) -> Value {
        let queued = self
            .notifications
            .iter()
            .position(|n| n["method"] == method);
        if let Some(mut notification) = queued.and_then(|at| self.notifications.remove(at)) {
            return notification["params"].take();
        }
        loop {
            let mut notification = self.receive_notification();
            assert_eq!(notification["jsonrpc"], "2.0", "{notification}");
            assert!(notification.get("id").is_none(), "{notification}");
            if notification["method"] == method {
                return notification["params"].take();
            }
            let other = [EVENT_NOTIFICATION, ENGINE_EVENT_NOTIFICATION];
            assert!(
                other.iter().any(|known| notification["method"] == *known),
                "{notification}"
            );
            self.notifications.push_back(notification);
        }
    }

    /// Every text message received so far, one a line.
    pub fn transcript(&self) -> &str {
        &self.transcript
    }

    /// Notifications that arrived before the last response.
    pub fn queued_notifications(&self) -> usize {
        self.notifications.len()
    }

    pub fn send_text(&mut self, text: &str) {
        self.socket.send(Message::text(text)).expect("send");
    }

    pub fn send_binary(&mut self, bytes: &[u8]) {
        self.socket
            .send(Message::binary(bytes.to_vec()))
            .expect("send");
    }

    /// The next message, which must be text holding JSON.
    pub fn receive(&mut self) -> Value {
        match self.read() {
            Message::Text(text) => serde_json::from_str(text.as_str()).expect("JSON"),
            other => panic!("expected a text message, got {other:?}"),
        }
    }

    /// The next text message holding JSON, buffering any binary frame that
    /// arrives first so replies and events do not race subscribed frames.
    fn receive_notification(&mut self) -> Value {
        loop {
            match self.read() {
                Message::Text(text) => {
                    return serde_json::from_str(text.as_str()).expect("JSON");
                }
                Message::Binary(bytes) => {
                    let encoded = decode_frame_message(&bytes)
                        .expect("the binary message is an encoded frame");
                    self.buffer_frame(encoded);
                }
                other => panic!("expected a text message, got {other:?}"),
            }
        }
    }

    fn buffer_frame(&mut self, frame: EncodedFrame) {
        self.frames
            .entry(frame.stream)
            .or_default()
            .push_back(frame);
    }

    /// The next message other than a ping or pong.
    pub fn read(&mut self) -> Message {
        loop {
            match self.socket.read().expect("read") {
                Message::Ping(_) | Message::Pong(_) => continue,
                message => {
                    if let Message::Text(text) = &message {
                        self.transcript.push_str(text.as_str());
                        self.transcript.push('\n');
                    }
                    return message;
                }
            }
        }
    }
}

fn parse_outcome(response: &Value) -> Result<Value, RpcError> {
    if let Some(error) = response.get("error") {
        assert!(response.get("result").is_none(), "{response}");
        return Err(RpcError {
            code: error["code"].as_i64().expect("an integer code"),
            message: error["message"].as_str().expect("a message").to_owned(),
            data: error.get("data").cloned(),
        });
    }
    Ok(response["result"].clone())
}
