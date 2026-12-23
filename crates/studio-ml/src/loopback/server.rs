//! A small HTTP/1.1 server on this machine's loopback address. It works on
//! plain sockets, so it can also misbehave in ways an HTTP library won't. It
//! speaks no TLS: only a client in a build with the test feature talks to it.

use std::fmt;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use reqwest::Url;

/// How long the server waits for a client that stopped talking.
const PATIENCE: Duration = Duration::from_secs(30);

/// The headers Providers take keys in.
pub(super) const KEY_HEADERS: [&str; 2] = ["authorization", "xi-api-key"];

/// A request as the server got it.
#[derive(Clone)]
pub struct Received {
    pub method: String,
    /// Where the client meant it to go.
    pub url: Url,
    /// Names are in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Received {
    /// The value of the header `name`, given in lower case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header == name)
            .map(|(_, value)| value.as_str())
    }

    /// The header that brought a key, if one did.
    pub fn key_header(&self) -> Option<&str> {
        self.headers
            .iter()
            .map(|(name, _)| name.as_str())
            .find(|name| KEY_HEADERS.contains(name))
    }
}

impl fmt::Debug for Received {
    /// Without the headers' values and the query, which may hold a key.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let host = self.url.host_str().unwrap_or_default();
        write!(f, "{} {host}{} [", self.method, self.url.path())?;
        for (at, (name, _)) in self.headers.iter().enumerate() {
            write!(f, "{}{name}", if at == 0 { "" } else { ", " })?;
        }
        write!(f, "] and {} bytes", self.body.len())
    }
}

/// What the server does about a request.
pub(super) enum Reaction {
    Answer {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        /// How much of the body to send before closing the connection. The
        /// headers promise all of it either way.
        sent: usize,
        /// How much of the body to send before a pause, and how long that is.
        pause: Option<(usize, Duration)>,
    },
    /// Sends the body over and over without saying how long it is, until the
    /// client hangs up.
    Endless { status: u16, body: Vec<u8> },
    /// Closes the connection without a word.
    Drop,
}

/// Decides what to do about each request. It may take its time: every
/// connection has a thread of its own.
pub(super) type Handler = dyn Fn(Received) -> Reaction + Send + Sync;

/// The running server. It stops when dropped.
pub(super) struct Server {
    pub port: u16,
    stopping: Arc<AtomicBool>,
    accepting: Option<JoinHandle<()>>,
}

impl Server {
    /// Serves on a free port.
    pub fn start(handler: Arc<Handler>) -> Server {
        let listener =
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind a free loopback port");
        let port = listener.local_addr().expect("a bound address").port();
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = stopping.clone();
        let accepting = std::thread::spawn(move || {
            for connection in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(connection) = connection else { continue };
                let handler = handler.clone();
                std::thread::spawn(move || {
                    // A client that hung up has nobody left to tell.
                    let _ = serve(connection, &*handler);
                });
            }
        });
        Server {
            port,
            stopping,
            accepting: Some(accepting),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        // Wakes the thread that is waiting for a connection.
        let _ = TcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, self.port)));
        if let Some(accepting) = self.accepting.take() {
            let _ = accepting.join();
        }
    }
}

/// Serves the one request of `connection`.
fn serve(connection: TcpStream, handler: &Handler) -> std::io::Result<()> {
    connection.set_read_timeout(Some(PATIENCE))?;
    let mut reader = BufReader::new(connection.try_clone()?);
    let Some(received) = read_request(&mut reader)? else {
        return Ok(());
    };
    let (status, headers, body, sent, pause) = match handler(received) {
        Reaction::Answer {
            status,
            headers,
            body,
            sent,
            pause,
        } => (status, headers, body, sent, pause),
        Reaction::Endless { status, body } => {
            let mut writer = &connection;
            writer.write_all(
                format!("HTTP/1.1 {status} Scripted\r\nconnection: close\r\n\r\n").as_bytes(),
            )?;
            loop {
                writer.write_all(&body)?;
            }
        }
        Reaction::Drop => return Ok(()),
    };
    let mut head = format!("HTTP/1.1 {status} Scripted\r\n");
    for (name, value) in &headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!(
        "content-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    ));
    let mut writer = &connection;
    writer.write_all(head.as_bytes())?;
    let body = &body[..sent.min(body.len())];
    let (before, after) = body.split_at(pause.map_or(0, |(at, _)| at.min(body.len())));
    writer.write_all(before)?;
    if let Some((_, pause)) = pause {
        writer.flush()?;
        std::thread::sleep(pause);
    }
    writer.write_all(after)?;
    writer.flush()?;
    connection.shutdown(std::net::Shutdown::Write)?;
    // Waits for the client to close too. Closing first with something of its
    // still unread would reset the connection, and may lose the answer.
    let _ = reader.read(&mut [0]);
    Ok(())
}

/// The next request, or none if the client closed the connection.
fn read_request(reader: &mut impl BufRead) -> std::io::Result<Option<Received>> {
    let malformed = |what: &str| std::io::Error::new(ErrorKind::InvalidData, what.to_owned());
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        return Err(malformed("no request line"));
    };
    let (method, target) = (method.to_owned(), target.to_owned());
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').ok_or_else(|| malformed("a header"))?;
        headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
    }
    let mut received = Received {
        method,
        url: Url::parse("https://unnamed.invalid").expect("a URL"),
        headers,
        body: Vec::new(),
    };
    let host = received
        .header("host")
        .ok_or_else(|| malformed("no host"))?;
    received.url =
        Url::parse(&format!("https://{host}{target}")).map_err(|_| malformed("the target"))?;
    received.body = if received.header("transfer-encoding") == Some("chunked") {
        read_chunks(reader)?
    } else {
        let length = received.header("content-length").unwrap_or("0");
        let length = length.parse().map_err(|_| malformed("the length"))?;
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        body
    };
    Ok(Some(received))
}

/// A body sent in chunks.
fn read_chunks(reader: &mut impl BufRead) -> std::io::Result<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let mut size = String::new();
        reader.read_line(&mut size)?;
        let size = usize::from_str_radix(size.trim(), 16)
            .map_err(|_| std::io::Error::new(ErrorKind::InvalidData, "a chunk's size"))?;
        let mut chunk = vec![0; size + 2];
        reader.read_exact(&mut chunk)?;
        if size == 0 {
            return Ok(body);
        }
        body.extend_from_slice(&chunk[..size]);
    }
}
