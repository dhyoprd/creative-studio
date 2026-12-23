//! The headless server: the Command/Event API as JSON-RPC 2.0 over
//! WebSocket, on the loopback interface only (ADR-0008, ADR-0034). Requests
//! and events travel as text frames; subscribed frame streams arrive as
//! binary frames.

mod admission;
mod connection;
mod jsonrpc;

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use studio_core::Engine;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use crate::config::ServerConfig;
use crate::token::AccessToken;
use connection::{Connection, Published};

/// A bound headless server, ready to serve.
pub struct Server {
    listener: std::net::TcpListener,
    engine: Engine,
    token: Arc<AccessToken>,
}

impl Server {
    /// Reads or makes the token file, then binds `127.0.0.1:<port>`.
    pub fn bind(engine: Engine, config: &ServerConfig) -> io::Result<Server> {
        let token = AccessToken::load_or_create(&config.token_file).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("token file {}: {error}", config.token_file.display()),
            )
        })?;
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, config.port))?;
        listener.set_nonblocking(true)?;
        Ok(Server {
            listener,
            engine,
            token: Arc::new(token),
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Accepts connections until the future is dropped. A failed accept,
    /// such as running out of file descriptors, drops that one connection.
    pub async fn serve(self) -> io::Result<()> {
        let listener = TcpListener::from_std(self.listener)?;
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    tokio::spawn(serve_connection(
                        stream,
                        self.engine.clone(),
                        self.token.clone(),
                    ));
                }
                Err(error) => {
                    eprintln!("studio-app: cannot accept a connection: {error}");
                    tokio::time::sleep(ACCEPT_BACKOFF).await;
                }
            }
        }
    }
}

/// How long to wait after a failed accept before the next one.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// How many events a connection may fall behind by. Past that its events are
/// dropped, and the client sees a gap in revisions and fetches a new
/// snapshot (ADR-0008). An engine event leaves no gap, but each holds its
/// subject's whole state, so the next one makes up for it. This way a client
/// that stops reading can't grow memory.
const EVENT_BACKLOG: usize = 1024;

/// Serves one connection from its upgrade to its close.
async fn serve_connection(stream: TcpStream, engine: Engine, token: Arc<AccessToken>) {
    let admit = |request: &Request, response: Response| {
        admission::admit(request, &token).map(|()| response)
    };
    let Ok(socket) = tokio_tungstenite::accept_hdr_async(stream, admit).await else {
        return;
    };
    let frames = Arc::new(connection::FrameMailbox::new());
    let mut connection = Connection::new(engine.clone(), token.role(), Arc::clone(&frames));
    let (events_tx, mut events) = mpsc::channel(EVENT_BACKLOG);
    let engine_events_tx = events_tx.clone();
    let wanted = connection.subscriptions();
    engine.subscribe_with(move |event| {
        forward(&events_tx, wanted.wants(event), || {
            Published::Project(event.clone())
        })
    });
    let wanted = connection.subscriptions();
    engine.subscribe_engine_with(move |event| {
        forward(&engine_events_tx, wanted.wants_engine(), || {
            Published::Engine(event.clone())
        })
    });
    let (mut outgoing, mut incoming) = socket.split();
    loop {
        tokio::select! {
            message = incoming.next() => {
                let text = match message {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Binary(_))) => {
                        let close = CloseFrame {
                            code: CloseCode::Unsupported,
                            reason: "binary frames are not supported".into(),
                        };
                        let _ = outgoing.send(Message::Close(Some(close))).await;
                        return;
                    }
                    Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                    Some(Ok(_)) => continue,
                };
                // The engine blocks, so the request runs on a blocking thread.
                let handled = tokio::task::spawn_blocking(move || {
                    let response = connection.handle(text.as_str());
                    (connection, response)
                });
                let Ok((handled, response)) = handled.await else {
                    return;
                };
                connection = handled;
                // The writer published this request's events before it
                // replied, so they are already queued: send them first.
                while let Ok(event) = events.try_recv() {
                    if !notify(&mut outgoing, &connection, &event).await {
                        return;
                    }
                }
                if let Some(response) = response
                    && outgoing.send(Message::text(response)).await.is_err()
                {
                    return;
                }
            }
            Some(event) = events.recv() => {
                if !notify(&mut outgoing, &connection, &event).await {
                    return;
                }
            }
            frame = frames.next() => {
                let bytes = studio_core::encode_frame_message(&frame);
                if outgoing.send(Message::binary(bytes)).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// Queues `event` for a connection that wants it, or drops it if the
/// connection has fallen too far behind; false once the connection is gone.
fn forward(
    events: &mpsc::Sender<Published>,
    wanted: bool,
    event: impl FnOnce() -> Published,
) -> bool {
    if !wanted {
        return !events.is_closed();
    }
    !matches!(
        events.try_send(event()),
        Err(mpsc::error::TrySendError::Closed(_))
    )
}

type Outgoing = futures_util::stream::SplitSink<WebSocketStream<TcpStream>, Message>;

/// Sends `event` if the connection subscribed to it; false if the socket failed.
async fn notify(outgoing: &mut Outgoing, connection: &Connection, event: &Published) -> bool {
    match connection.notification(event) {
        Some(notification) => outgoing.send(Message::text(notification)).await.is_ok(),
        None => true,
    }
}
