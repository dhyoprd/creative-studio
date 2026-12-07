//! The real `studio-app --headless` binary, started by a test, and a plain
//! JSON-RPC 2.0 client that talks to it over WebSocket.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command as Process, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use studio_core::Error;
use studio_core::api::{
    ConnectionCommand, ConnectionReply, Event, ProtocolVersion, Reply, Request,
};
use tempfile::TempDir;
use tungstenite::client::IntoClientRequest;
use tungstenite::http::{HeaderName, HeaderValue};
use tungstenite::{Message, WebSocket};

/// How long a test waits for any one message before it fails.
const PATIENCE: Duration = Duration::from_secs(20);

/// A running headless engine, killed when dropped.
pub struct Headless {
    child: Child,
    pub addr: SocketAddr,
    dir: TempDir,
}

impl Headless {
    pub fn start() -> Self {
        Self::start_in(tempfile::tempdir().expect("temporary directory"))
    }

    /// Starts an engine whose token file, cache and bundles live in `dir`.
    pub fn start_in(dir: TempDir) -> Self {
        let mut child = Process::new(env!("CARGO_BIN_EXE_studio-app"))
            .arg("--headless")
            .args(["--port", "0"])
            .arg("--token-file")
            .arg(dir.path().join("engine.token"))
            .arg("--cache-dir")
            .arg(dir.path().join("cache"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start studio-app --headless");
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .expect("read the engine's first line");
        let addr = line
            .split("ws://")
            .nth(1)
            .and_then(|rest| rest.trim().parse().ok())
            .unwrap_or_else(|| panic!("expected a ws:// address, got {line:?}"));
        Self { child, addr, dir }
    }

    /// Stops the engine and hands back its directory, to start another on it.
    pub fn stop(mut self) -> TempDir {
        self.kill();
        let dir = tempfile::tempdir().unwrap();
        std::mem::replace(&mut self.dir, dir)
    }

    pub fn token_file(&self) -> PathBuf {
        self.dir.path().join("engine.token")
    }

    pub fn token(&self) -> String {
        std::fs::read_to_string(self.token_file())
            .expect("read the token file")
            .trim()
            .to_owned()
    }

    /// Where tests create bundles.
    pub fn bundles(&self) -> PathBuf {
        let bundles = self.dir.path().join("bundles");
        std::fs::create_dir_all(&bundles).unwrap();
        bundles
    }

    /// Attempts a WebSocket upgrade with exactly these extra headers, which
    /// replace any default of the same name.
    pub fn upgrade(&self, headers: &[(&str, &str)]) -> Result<Client, tungstenite::Error> {
        let mut request = format!("ws://{}", self.addr).into_client_request()?;
        for (name, value) in headers {
            let name = HeaderName::from_bytes(name.as_bytes()).unwrap();
            request
                .headers_mut()
                .insert(name, HeaderValue::from_str(value).unwrap());
        }
        let stream = TcpStream::connect(self.addr).expect("connect to the engine");
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        match tungstenite::client(request, stream) {
            Ok((socket, _)) => Ok(Client::new(socket)),
            Err(tungstenite::HandshakeError::Failure(error)) => Err(error),
            Err(tungstenite::HandshakeError::Interrupted(_)) => panic!("blocking handshake"),
        }
    }

    /// A connection that presents the token but hasn't shaken hands yet.
    pub fn connect(&self) -> Client {
        let bearer = format!("Bearer {}", self.token());
        self.upgrade(&[("Authorization", &bearer)])
            .expect("upgrade with the token")
    }

    /// A connection that has shaken hands at the current protocol version.
    pub fn client(&self) -> Client {
        let mut client = self.connect();
        client
            .connection(ConnectionCommand::Handshake {
                protocol: ProtocolVersion::CURRENT,
            })
            .expect("handshake");
        client
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Headless {
    fn drop(&mut self) {
        self.kill();
    }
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
}

impl Client {
    fn new(socket: WebSocket<TcpStream>) -> Self {
        Self {
            socket,
            next_id: 1,
            notifications: VecDeque::new(),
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
            let response = self.receive();
            if response.get("id").is_none() {
                self.notifications.push_back(response);
                continue;
            }
            assert_eq!(response["jsonrpc"], "2.0", "{response}");
            assert_eq!(response["id"], json!(id), "{response}");
            return parse_outcome(&response);
        }
    }

    /// The same request the in-process client sends, over the wire.
    pub fn request(&mut self, request: Request) -> Result<Reply, Error> {
        let body = serde_json::to_value(&request).unwrap();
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

    /// The next event notification, waiting for it if none is queued.
    pub fn next_event(&mut self) -> Event {
        let notification = match self.notifications.pop_front() {
            Some(notification) => notification,
            None => self.receive(),
        };
        assert_eq!(notification["jsonrpc"], "2.0", "{notification}");
        assert_eq!(notification["method"], "event", "{notification}");
        assert!(notification.get("id").is_none(), "{notification}");
        serde_json::from_value(notification["params"].clone()).expect("an Event")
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

    /// The next message other than a ping or pong.
    pub fn read(&mut self) -> Message {
        loop {
            match self.socket.read().expect("read") {
                Message::Ping(_) | Message::Pong(_) => continue,
                message => return message,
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
