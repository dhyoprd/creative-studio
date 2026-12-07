//! The headless server: the Command/Event API as JSON-RPC 2.0 over
//! WebSocket, on the loopback interface only (ADR-0008, ADR-0034). Text
//! frames only: binary frames come with chunked upload, after M1.

mod admission;
mod jsonrpc;
mod session;

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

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
use session::Session;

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

    /// Accepts connections until the future is dropped. Needs a
    /// multi-threaded tokio runtime: requests block on the engine in place.
    pub async fn serve(self) -> io::Result<()> {
        let listener = TcpListener::from_std(self.listener)?;
        loop {
            let (stream, _) = listener.accept().await?;
            tokio::spawn(connection(stream, self.engine.clone(), self.token.clone()));
        }
    }
}

/// Serves one connection from its upgrade to its close.
async fn connection(stream: TcpStream, engine: Engine, token: Arc<AccessToken>) {
    let admit = |request: &Request, response: Response| {
        admission::admit(request, &token).map(|()| response)
    };
    let Ok(socket) = tokio_tungstenite::accept_hdr_async(stream, admit).await else {
        return;
    };
    let (events_tx, mut events) = mpsc::unbounded_channel();
    engine.subscribe_with(move |event| events_tx.send(event.clone()).is_ok());
    let mut session = Session::new(engine, token.role());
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
                let response = tokio::task::block_in_place(|| session.handle(text.as_str()));
                // The writer published this request's events before it
                // replied, so they are already queued: send them first.
                while let Ok(event) = events.try_recv() {
                    if !notify(&mut outgoing, &mut session, &event).await {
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
                if !notify(&mut outgoing, &mut session, &event).await {
                    return;
                }
            }
        }
    }
}

type Outgoing = futures_util::stream::SplitSink<WebSocketStream<TcpStream>, Message>;

/// Sends `event` if the session subscribed to it; false if the socket failed.
async fn notify(
    outgoing: &mut Outgoing,
    session: &mut Session,
    event: &studio_core::api::Event,
) -> bool {
    match session.notification(event) {
        Some(notification) => outgoing.send(Message::text(notification)).await.is_ok(),
        None => true,
    }
}
