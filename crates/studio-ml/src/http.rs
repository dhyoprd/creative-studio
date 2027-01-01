//! The HTTP client every cloud adapter and download uses, so that timeouts,
//! retries and errors are the same for all of them.
//!
//! - It speaks HTTPS only, with rustls, and trusts what the operating
//!   system's certificate store trusts.
//! - A [`Call`] carries its Provider Key apart from everything else. The key
//!   goes into a request last, and never to another host than the call names,
//!   whatever that host redirects to.
//! - No [`HttpError`] holds a URL, a header or the words of a library that
//!   may quote one. What a Provider itself says is in [`Refusal::body`], with
//!   the key taken out.
//! - A call that isn't idempotent, such as one that submits a Job, is sent
//!   again only if it certainly didn't reach the Provider, or was told "not
//!   now".
//! - [`Http::send`] holds a whole answer in memory. [`Http::open`] hands over
//!   the body as it arrives, for files too large for that, and [`Call::file`]
//!   and [`Call::form`] send theirs as they are read.

mod form;

use std::collections::VecDeque;
use std::fmt;
use std::io::ErrorKind;
use std::ops::Deref;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use bytes::Bytes;
use http_body::{Body, Frame, SizeHint};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, LOCATION, RETRY_AFTER};
use reqwest::{Client, Method, Request, Response, StatusCode, Url, redirect};
use studio_core::ProviderKey;
use tokio::fs::File;
use tokio::io::{AsyncRead, ReadBuf};
use tokio::time::{Instant, sleep, timeout_at};

pub use form::Form;

use crate::ProvidersConfig;

/// How often a call is sent at most.
const ATTEMPTS: u32 = 3;
/// How long to wait before the second attempt. It doubles for the third.
const FIRST_WAIT: Duration = Duration::from_millis(500);
/// The longest `Retry-After` the client waits out by itself. After a longer
/// one the caller decides, which may have something better to do.
const LONGEST_WAIT: Duration = Duration::from_secs(5);
/// How long connecting may take, TLS included.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a call may take with all its attempts, unless it says otherwise.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// The longest answer a call takes, unless it says otherwise.
const DEFAULT_LIMIT: usize = 4 * 1024 * 1024;
/// How much of a refusal's body is kept.
const REFUSAL_LIMIT: usize = 64 * 1024;
const MAX_REDIRECTS: usize = 5;
/// The slowest that the bytes of a large body may go, in each second: a
/// megabit.
const SLOWEST: u64 = 125_000;
/// How much of a file is read at a time to send it.
const PIECE: usize = 64 * 1024;
/// How long an [`Opened`] answer may go without a byte before it counts as
/// dropped.
const STALLED: Duration = Duration::from_secs(30);

/// The client. Clones share its connections.
#[derive(Clone, Default)]
pub struct Http {
    /// Made by the first call, so an engine that makes none never reads the
    /// certificate store.
    client: Arc<Mutex<Option<Client>>>,
    /// The port on this machine that stands in for every host.
    #[cfg(feature = "test-provider")]
    loopback_port: Option<u16>,
}

/// How a Provider takes its key: the header, and what goes before the key.
#[derive(Debug, Clone, Copy)]
pub struct KeyHeader {
    /// In lower case.
    pub name: &'static str,
    pub scheme: &'static str,
}

/// One thing to ask a Provider, however many requests it takes.
#[derive(Clone)]
pub struct Call {
    method: Method,
    url: Url,
    headers: HeaderMap,
    /// The body.
    payload: Vec<Part>,
    key: Option<(KeyHeader, ProviderKey)>,
    timeout: Duration,
    limit: usize,
    waits_out_busy: bool,
}

/// A part of the body of a [`Call`].
#[derive(Clone)]
enum Part {
    Bytes(Vec<u8>),
    /// The first `length` bytes of a file.
    File {
        file: PathBuf,
        length: u64,
    },
}

/// A complete answer with a 2xx status.
#[derive(Debug, Clone)]
pub struct Answer {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

/// An answer with a 2xx status whose body is still to come.
pub struct Opened {
    pub status: u16,
    pub headers: HeaderMap,
    response: Response,
    host: String,
    /// When the last of the body arrived.
    heard: Instant,
}

/// An answer that says no.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub host: String,
    pub status: u16,
    /// How long the Provider asks to wait, if it says so in seconds.
    pub retry_after: Option<Duration>,
    /// As they came: they aren't searched for the key, so don't quote them.
    pub headers: HeaderMap,
    /// What the Provider says about it, without the key it was sent. It may
    /// be cut short.
    pub body: String,
}

/// Why a [`Call`] has no [`Answer`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HttpError {
    /// No connection was made, so the host certainly didn't get the request.
    #[error("cannot connect to {host}: {reason}")]
    Unreachable { host: String, reason: &'static str },
    /// The request was sent and no complete answer came back. The host may
    /// have acted on it.
    #[error("no complete answer from {host}: {reason}")]
    Unanswered { host: String, reason: &'static str },
    /// The host answered with an error status.
    #[error("{} answered with status {}", .0.host, .0.status)]
    Refused(Refusal),
    /// The host redirects somewhere this call may not go.
    #[error("{host} redirects somewhere this request may not go")]
    Redirected { host: String },
    /// The answer is longer than the call takes.
    #[error("the answer from {host} is over {limit} bytes long")]
    TooLong { host: String, limit: usize },
    /// The URL isn't an `https` one. It isn't quoted, as it may be signed.
    #[error("that is no https URL")]
    NotHttps,
}

impl Call {
    /// Asks for what is at `url`.
    pub fn get(url: &str) -> Result<Call, HttpError> {
        Call::new(Method::GET, url)
    }

    /// Sends `method` to `url`, which must be `https`, in every build.
    pub fn new(method: Method, url: &str) -> Result<Call, HttpError> {
        let url = Url::parse(url).map_err(|_| HttpError::NotHttps)?;
        if !is_https(&url) {
            return Err(HttpError::NotHttps);
        }
        Ok(Call {
            method,
            url,
            headers: HeaderMap::new(),
            payload: Vec::new(),
            key: None,
            timeout: DEFAULT_TIMEOUT,
            limit: DEFAULT_LIMIT,
            waits_out_busy: true,
        })
    }

    /// With the header `name`. Never put a key in one: use [`Call::key`].
    pub fn header(mut self, name: HeaderName, value: HeaderValue) -> Call {
        self.headers.insert(name, value);
        self
    }

    pub fn body(mut self, body: Vec<u8>) -> Call {
        self.payload = vec![Part::Bytes(body)];
        self
    }

    /// With the `length` bytes of `file` for a body, which are never all in
    /// memory. If they can't be read, the call is as good as cut off.
    pub fn file(mut self, file: PathBuf, length: u64) -> Call {
        self.payload = vec![Part::File { file, length }];
        self
    }

    /// With `form` for a body, and the header that says so. Its files are read
    /// as [`Call::file`] does.
    pub fn form(mut self, form: Form) -> Call {
        let (media_type, parts) = form.into_parts();
        self.payload = parts;
        self.header(CONTENT_TYPE, media_type)
    }

    /// With `key`, which the host takes in `header`.
    pub fn key(mut self, header: KeyHeader, key: ProviderKey) -> Call {
        self.key = Some((header, key));
        self
    }

    /// Gives up after `timeout`, counted over every attempt.
    pub fn timeout(mut self, timeout: Duration) -> Call {
        self.timeout = timeout;
        self
    }

    /// Gives up after `timeout` and the time that its body takes on a slow
    /// line, counted over every attempt. For a call that has its body already.
    pub fn timeout_beside_upload(self, timeout: Duration) -> Call {
        let length = |part: &Part| match part {
            Part::Bytes(bytes) => bytes.len() as u64,
            Part::File { length, .. } => *length,
        };
        let upload: u64 = self.payload.iter().map(length).sum();
        self.timeout(timeout + Duration::from_secs(upload / SLOWEST))
    }

    /// Takes an answer of up to `limit` bytes.
    pub fn limit(mut self, limit: usize) -> Call {
        self.limit = limit;
        self
    }

    /// Hands a "not now" to the caller at once, who knows what else it is
    /// about than this call.
    pub fn busy_is_final(mut self) -> Call {
        self.waits_out_busy = false;
        self
    }

    /// How long to wait before sending this again after `error`, if it may be
    /// sent again. `wait` is how long unless the host says.
    fn retry(&self, error: &HttpError, wait: Duration) -> Option<Duration> {
        match error {
            HttpError::Unreachable { .. } => Some(wait),
            HttpError::Unanswered { .. } => self.method.is_idempotent().then_some(wait),
            HttpError::Refused(refusal) => {
                let again = match refusal.status {
                    429 => self.waits_out_busy,
                    502..=504 => self.method.is_idempotent(),
                    _ => false,
                };
                let wait = refusal.retry_after.unwrap_or(wait);
                (again && wait <= LONGEST_WAIT).then_some(wait)
            }
            HttpError::Redirected { .. } | HttpError::TooLong { .. } | HttpError::NotHttps => None,
        }
    }

    /// Whether this call may follow its host's redirect to `url`. Only one
    /// that reads may, and with a key only on the same host and port.
    fn may_follow(&self, url: &Url) -> bool {
        self.method.is_safe()
            && is_https(url)
            && (self.key.is_none() || url.origin() == self.url.origin())
    }

    /// What `text` says, without this call's key.
    fn without_key(&self, text: String) -> String {
        match &self.key {
            Some((_, key)) => text.replace(key.expose(), "[Provider Key]"),
            None => text,
        }
    }
}

impl fmt::Debug for Call {
    /// Without the path and query, which may be signed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Call")
            .field("method", &self.method)
            .field("host", &host(&self.url))
            .finish_non_exhaustive()
    }
}

impl Http {
    /// The client of a build and configuration. Only a build with the
    /// `test-provider` feature can send requests anywhere but to the hosts
    /// they name.
    pub fn new(config: &ProvidersConfig) -> Http {
        #[cfg(feature = "test-provider")]
        {
            Http {
                client: Arc::default(),
                loopback_port: config.loopback_port,
            }
        }
        #[cfg(not(feature = "test-provider"))]
        {
            let _ = config;
            Http::default()
        }
    }

    /// Sends `call`, again where that is safe, and returns its whole answer.
    pub async fn send(&self, call: &Call) -> Result<Answer, HttpError> {
        let mut attempts = Attempts::at(call);
        loop {
            let answer = async {
                let (host, response) = self.follow(call).await?;
                read(call, host, response).await
            };
            match attempts.once(answer).await {
                Ok(answer) => return Ok(answer),
                Err(error) => attempts.wait_after(error).await?,
            }
        }
    }

    /// Sends `call`, again where that is safe, and returns its answer as soon
    /// as it begins. The call's timeout is for that; its limit is the
    /// caller's to keep, and so is what to do about a body that breaks off.
    pub async fn open(&self, call: &Call) -> Result<Opened, HttpError> {
        let mut attempts = Attempts::at(call);
        loop {
            let answer = async {
                let (host, response) = self.follow(call).await?;
                open(call, host, response).await
            };
            match attempts.once(answer).await {
                Ok(opened) => return Ok(opened),
                Err(error) => attempts.wait_after(error).await?,
            }
        }
    }

    /// Sends `call` once, following its redirects, and returns the answer and
    /// the host it is from.
    async fn follow(&self, call: &Call) -> Result<(String, Response), HttpError> {
        let mut url = call.url.clone();
        for _ in 0..=MAX_REDIRECTS {
            let response = self.request(call, &url).await?;
            if !is_redirect(response.status()) {
                return Ok((host(&url), response));
            }
            let target = response
                .headers()
                .get(LOCATION)
                .and_then(|location| location.to_str().ok())
                .and_then(|location| url.join(location).ok())
                .filter(|target| call.may_follow(target));
            match target {
                Some(target) => url = target,
                None => break,
            }
        }
        Err(HttpError::Redirected { host: host(&url) })
    }

    /// Sends one request for `call` to `url`.
    async fn request(&self, call: &Call, url: &Url) -> Result<Response, HttpError> {
        let mut request = Request::new(call.method.clone(), url.clone());
        *request.headers_mut() = call.headers.clone();
        *request.body_mut() = match &call.payload[..] {
            [] => None,
            [Part::Bytes(bytes)] if bytes.is_empty() => None,
            [Part::Bytes(bytes)] => Some(bytes.clone().into()),
            parts => Some(reqwest::Body::wrap(PartsBody::open(parts).await)),
        };
        let key = call.key.as_ref().map(|(header, key)| {
            let mut value = HeaderValue::from_str(&format!("{}{}", header.scheme, key.expose()))
                .expect("a key is visible ASCII");
            value.set_sensitive(true);
            (HeaderName::from_static(header.name), value)
        });
        self.execute(request, key).await
    }

    /// Sends `request` with `key`, which is added here, last of all.
    async fn execute(
        &self,
        mut request: Request,
        key: Option<(HeaderName, HeaderValue)>,
    ) -> Result<Response, HttpError> {
        let host = host(request.url());
        let client = self.client().map_err(|reason| HttpError::Unreachable {
            host: host.clone(),
            reason,
        })?;
        #[cfg(feature = "test-provider")]
        if let Some(port) = self.loopback_port {
            to_loopback(&mut request, port);
        }
        if let Some((name, value)) = key {
            request.headers_mut().insert(name, value);
        }
        client.execute(request).await.map_err(|error| {
            let reason = reason(&error);
            if error.is_connect() {
                HttpError::Unreachable { host, reason }
            } else {
                HttpError::Unanswered { host, reason }
            }
        })
    }

    /// The client, made now if there is none yet, or why it can't be.
    fn client(&self) -> Result<Client, &'static str> {
        // No panic leaves it half-made.
        let mut made = self.client.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(client) = &*made {
            return Ok(client.clone());
        }
        let builder = Client::builder()
            .user_agent("creative-studio")
            .connect_timeout(CONNECT_TIMEOUT)
            // `follow` follows them, as reqwest would send a key that isn't
            // in the `Authorization` header on to another host.
            .redirect(redirect::Policy::none());
        #[cfg(feature = "test-provider")]
        let builder = match self.loopback_port {
            Some(_) => builder.no_proxy(),
            None => builder.https_only(true),
        };
        #[cfg(not(feature = "test-provider"))]
        let builder = builder.https_only(true);
        let client = builder
            .build()
            .map_err(|_| "this computer's certificate store can't be used")?;
        Ok(made.insert(client).clone())
    }
}

/// Turns `request` into one over plain HTTP to `port` on this machine. Its
/// `Host` header still names the host it was for.
#[cfg(feature = "test-provider")]
fn to_loopback(request: &mut Request, port: u16) {
    use reqwest::header::HOST;

    let url = request.url_mut();
    let named = HeaderValue::from_str(&authority(url)).expect("a parsed URL's host is ASCII");
    url.set_scheme("http").expect("https can become http");
    url.set_ip_host(std::net::Ipv4Addr::LOCALHOST.into())
        .expect("an http URL has a host");
    url.set_port(Some(port)).expect("an http URL has a port");
    request.headers_mut().insert(HOST, named);
}

/// The host in `url`, with its port if it isn't HTTPS's own.
#[cfg(feature = "test-provider")]
fn authority(url: &Url) -> String {
    match url.port() {
        Some(port) => format!("{}:{port}", host(url)),
        None => host(url),
    }
}

#[cfg(feature = "test-provider")]
impl Http {
    /// Passes a request on as it is, once, and returns whatever answer
    /// comes, redirects and refusals included: for the recorder.
    pub(crate) async fn pass_on(
        &self,
        method: Method,
        url: Url,
        headers: HeaderMap,
        body: Vec<u8>,
    ) -> Result<Answer, HttpError> {
        let host = host(&url);
        let mut request = Request::new(method, url);
        *request.headers_mut() = headers;
        *request.body_mut() = Some(body.into());
        let mut response = self.execute(request, None).await?;
        let body = read_up_to(&mut response, usize::MAX, &host).await?;
        Ok(Answer {
            status: response.status().as_u16(),
            headers: std::mem::take(response.headers_mut()),
            body,
        })
    }
}

/// Parts of a body on their way out.
struct PartsBody {
    parts: VecDeque<Outgoing>,
    /// What is read of a file next.
    piece: Vec<u8>,
}

/// One of them, and what is still to be sent of it.
enum Outgoing {
    Bytes(Bytes),
    File {
        /// None if it can't be opened.
        file: Option<File>,
        left: u64,
    },
}

impl Outgoing {
    fn left(&self) -> u64 {
        match self {
            Outgoing::Bytes(bytes) => bytes.len() as u64,
            Outgoing::File { left, .. } => *left,
        }
    }
}

impl PartsBody {
    async fn open(parts: &[Part]) -> PartsBody {
        let mut outgoing = VecDeque::new();
        for part in parts {
            outgoing.push_back(match part {
                Part::Bytes(bytes) => Outgoing::Bytes(bytes.clone().into()),
                Part::File { file, length } => Outgoing::File {
                    file: File::open(file).await.ok(),
                    left: *length,
                },
            });
        }
        PartsBody {
            parts: outgoing,
            piece: vec![0; PIECE],
        }
    }

    /// How many bytes are still to be sent.
    fn left(&self) -> u64 {
        self.parts.iter().map(Outgoing::left).sum()
    }
}

impl Body for PartsBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
        let this = self.get_mut();
        while this.parts.front().is_some_and(|part| part.left() == 0) {
            this.parts.pop_front();
        }
        let (file, left) = match this.parts.front_mut() {
            None => return Poll::Ready(None),
            Some(Outgoing::Bytes(bytes)) => {
                return Poll::Ready(Some(Ok(Frame::data(std::mem::take(bytes)))));
            }
            Some(Outgoing::File { file: None, .. }) => {
                return Poll::Ready(Some(Err(ErrorKind::NotFound.into())));
            }
            Some(Outgoing::File {
                file: Some(file),
                left,
            }) => (file, left),
        };
        let next = usize::try_from(*left).map_or(PIECE, |left| left.min(PIECE));
        let mut piece = ReadBuf::new(&mut this.piece[..next]);
        ready!(Pin::new(file).poll_read(cx, &mut piece))?;
        let read = Bytes::copy_from_slice(piece.filled());
        if read.is_empty() {
            return Poll::Ready(Some(Err(ErrorKind::UnexpectedEof.into())));
        }
        *left -= read.len() as u64;
        Poll::Ready(Some(Ok(Frame::data(read))))
    }

    fn is_end_stream(&self) -> bool {
        self.left() == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left())
    }
}

/// The attempts at one call, and how long is left for them.
struct Attempts<'a> {
    call: &'a Call,
    deadline: Instant,
    /// How long to wait before the next one, unless the host says.
    wait: Duration,
    made: u32,
}

impl Attempts<'_> {
    fn at(call: &Call) -> Attempts<'_> {
        Attempts {
            call,
            deadline: Instant::now() + call.timeout,
            wait: FIRST_WAIT,
            made: 0,
        }
    }

    /// What comes of one attempt, if it is in time.
    async fn once<T>(
        &mut self,
        attempt: impl Future<Output = Result<T, HttpError>>,
    ) -> Result<T, Failed> {
        self.made += 1;
        match timeout_at(self.deadline, attempt).await {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(error)) => Err(Failed::Attempt(error)),
            Err(_) => Err(Failed::OutOfTime),
        }
    }

    /// Waits until the call may be sent again after `failed`, or returns why
    /// it may not.
    async fn wait_after(&mut self, failed: Failed) -> Result<(), HttpError> {
        let error = match failed {
            Failed::Attempt(error) => error,
            Failed::OutOfTime => {
                return Err(HttpError::Unanswered {
                    host: host(&self.call.url),
                    reason: TOO_SLOW,
                });
            }
        };
        match self.call.retry(&error, self.wait) {
            Some(pause) if self.made < ATTEMPTS && Instant::now() + pause < self.deadline => {
                sleep(pause).await;
                self.wait *= 2;
                Ok(())
            }
            _ => Err(error),
        }
    }
}

/// How one attempt failed.
enum Failed {
    Attempt(HttpError),
    /// The call's time is up.
    OutOfTime,
}

/// The answer in `response`, which `host` gave to `call`, with its body still
/// to come.
async fn open(call: &Call, host: String, mut response: Response) -> Result<Opened, HttpError> {
    if !response.status().is_success() {
        return Err(refused(call, host, response).await);
    }
    Ok(Opened {
        status: response.status().as_u16(),
        headers: std::mem::take(response.headers_mut()),
        response,
        host,
        heard: Instant::now(),
    })
}

/// The answer in `response`, which `host` gave to `call`.
async fn read(call: &Call, host: String, mut response: Response) -> Result<Answer, HttpError> {
    let status = response.status();
    if status.is_success() {
        let body = read_up_to(&mut response, call.limit, &host).await?;
        return Ok(Answer {
            status: status.as_u16(),
            headers: std::mem::take(response.headers_mut()),
            body,
        });
    }
    Err(refused(call, host, response).await)
}

/// What `response`, with which `host` refused `call`, says.
async fn refused(call: &Call, host: String, mut response: Response) -> HttpError {
    let retry_after = response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse().ok())
        .map(Duration::from_secs);
    // The status alone is an answer, so whatever of the body arrives will do.
    let mut body = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        body.extend_from_slice(&chunk);
        if body.len() >= REFUSAL_LIMIT {
            break;
        }
    }
    let body = call.without_key(String::from_utf8_lossy(&body).into_owned());
    let headers = response.headers().clone();
    HttpError::Refused(Refusal {
        host,
        status: response.status().as_u16(),
        retry_after,
        headers,
        body,
    })
}

impl Opened {
    /// The next of the body, or none once it is complete. Dropping the future
    /// loses nothing, so a caller can stop waiting and ask again.
    pub async fn chunk(&mut self) -> Result<Option<impl Deref<Target = [u8]> + use<>>, HttpError> {
        let unanswered = |reason| HttpError::Unanswered {
            host: self.host.clone(),
            reason,
        };
        let chunk = timeout_at(self.heard + STALLED, self.response.chunk())
            .await
            .map_err(|_| unanswered(TOO_SLOW))?
            .map_err(|_| unanswered(CUT_SHORT))?;
        self.heard = Instant::now();
        Ok(chunk)
    }
}

/// The whole body of `response`, if it is `limit` bytes long at most.
async fn read_up_to(
    response: &mut Response,
    limit: usize,
    host: &str,
) -> Result<Vec<u8>, HttpError> {
    let mut body = Vec::new();
    loop {
        let chunk = response.chunk().await.map_err(|_| HttpError::Unanswered {
            host: host.to_owned(),
            reason: CUT_SHORT,
        })?;
        let Some(chunk) = chunk else {
            return Ok(body);
        };
        if body.len() + chunk.len() > limit {
            return Err(HttpError::TooLong {
                host: host.to_owned(),
                limit,
            });
        }
        body.extend_from_slice(&chunk);
    }
}

fn is_https(url: &Url) -> bool {
    url.scheme() == "https" && url.has_host()
}

fn is_redirect(status: StatusCode) -> bool {
    matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
}

fn host(url: &Url) -> String {
    url.host_str().unwrap_or_default().to_owned()
}

const TOO_SLOW: &str = "it took too long";
const CUT_SHORT: &str = "the answer was cut short";

/// What went wrong, in words of our own: a library's may quote the URL.
fn reason(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        return TOO_SLOW;
    }
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(error) = cause {
        if let Some(io) = error.downcast_ref::<std::io::Error>() {
            match io.kind() {
                // How tokio-rustls reports a TLS failure, such as a
                // certificate nobody vouches for.
                ErrorKind::InvalidData => return "a secure connection could not be made",
                ErrorKind::ConnectionRefused => return "it refused the connection",
                ErrorKind::NetworkUnreachable | ErrorKind::HostUnreachable => {
                    return "this computer is offline";
                }
                ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted
                | ErrorKind::BrokenPipe
                | ErrorKind::UnexpectedEof => return "the connection was dropped",
                _ => {}
            }
        }
        // hyper-util's own type for this is private.
        if error.to_string().starts_with("dns error") {
            return "its address could not be found";
        }
        cause = error.source();
    }
    if error.is_connect() {
        "the connection failed"
    } else {
        "the connection was dropped"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_that_is_not_https_is_refused_in_every_build_and_not_quoted() {
        for url in [
            "http://api.fal.ai/v1",
            "http://127.0.0.1:9/v1?token=not-a-real-key",
            "file:///etc/passwd",
            "not a url",
        ] {
            let refused = Call::get(url).unwrap_err();
            assert_eq!(refused, HttpError::NotHttps);
            assert!(!refused.to_string().contains("not-a-real-key"));
        }
    }

    #[test]
    fn a_calls_debug_form_shows_neither_its_key_nor_its_path() {
        let call = Call::get("https://api.fal.ai/v1?sig=signed").unwrap().key(
            KeyHeader {
                name: "authorization",
                scheme: "Key ",
            },
            ProviderKey::parse("not-a-real-key").unwrap(),
        );

        assert_eq!(
            format!("{call:?}"),
            r#"Call { method: GET, host: "api.fal.ai", .. }"#
        );
    }

    /// Run alone (`cargo test -p studio-ml`), nothing turns the feature on,
    /// as in a release build of `studio-app`. There, no configuration sends a
    /// request, and the key in it, to this machine.
    #[cfg(not(feature = "test-provider"))]
    #[test]
    fn without_the_feature_a_loopback_port_changes_nothing() {
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let config = ProvidersConfig {
            loopback_port: Some(listener.local_addr().unwrap().port()),
            ..ProvidersConfig::default()
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        // RFC 6761: a name in `.invalid` never resolves, so nothing is sent.
        let call = Call::get("https://nobody.invalid/")
            .unwrap()
            .timeout(Duration::from_secs(2));

        let error = runtime.block_on(Http::new(&config).send(&call));

        assert!(error.is_err());
        let came = listener.accept().map(|_| ()).map_err(|e| e.kind());
        assert_eq!(came, Err(std::io::ErrorKind::WouldBlock));
    }
}
