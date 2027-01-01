//! Stands in for the hosts of Providers in tests: a server on this machine
//! that replays recorded exchanges and misbehaves on request. Only a build
//! with the `test-provider` feature has it, and only there can the HTTP
//! client be pointed at it
//! ([`ProvidersConfig::loopback_port`](crate::ProvidersConfig)). The client
//! then sends every request here instead of to the host it names, so a test
//! never reaches the internet, whatever URL an adapter is given.
//!
//! ```no_run
//! # use std::time::Duration;
//! use studio_ml::loopback::{Fault, Loopback, Recording};
//!
//! let vendor = Loopback::replay([Recording::load("fal/key_works")]);
//! vendor.script("api.fal.ai", [Fault::busy(1), Fault::Drop]);
//! // ... use an engine whose `loopback_port` is `Some(vendor.port())` ...
//! assert_eq!(vendor.requests().len(), 3);
//! ```
//!
//! An exchange whose recorded answer has the header `accept-ranges: bytes` is
//! replayed the way a file host serves a file: a request for a range of it
//! gets that range, unless its `if-range` names another `etag`.
//!
//! Dropping the [`Loopback`] fails the test if any request matched no
//! recording. The [`Recorder`] makes the recordings.

mod form;
mod recorder;
mod recording;
mod secrets;
mod server;

use std::collections::{BTreeMap, VecDeque};
use std::net::TcpListener;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

pub use form::{Field, Sent};
pub use recorder::{RecordError, Recorder};
pub use recording::{Asked, Body, Exchange, Recording, Reply, Source};
pub use secrets::{Scrubber, find_secrets, scan_recordings};
pub use server::Received;

use server::{Reaction, Server};

/// Replays recordings. See the [module](self).
pub struct Loopback {
    server: Server,
    state: Arc<Mutex<State>>,
}

/// What to do about one request instead of simply answering it.
#[derive(Debug, Clone, PartialEq)]
pub enum Fault {
    /// Answers as recorded, after this long.
    Delay(Duration),
    /// Answers as recorded, once the [`Gate`] is open. The request is among
    /// [`Loopback::requests`] from the start.
    Hold(Gate),
    /// Answers this instead, such as an error or a redirect.
    Answer(Reply),
    /// Reads the request, then closes the connection without an answer.
    Drop,
    /// Promises the recorded body and sends only this many bytes of it.
    Truncate(usize),
    /// Sends a body as long as the recorded one, with a byte changed.
    Corrupt,
    /// Sends this many bytes of the body, and the rest after this long.
    Pause(usize, Duration),
    /// Sends the recorded body over and over without saying how long it is,
    /// until the client hangs up.
    Endless,
}

/// Holds up the answers that wait for it ([`Fault::Hold`]) until a test opens
/// it, so that what happens meanwhile needn't happen within a time.
#[derive(Debug, Clone, Default)]
pub struct Gate(Arc<(Mutex<bool>, Condvar)>);

impl Gate {
    /// Lets every answer go, those to come included.
    pub fn open(&self) {
        let (open, opened) = &*self.0;
        *lock(open) = true;
        opened.notify_all();
    }

    fn wait(&self) {
        let (open, opened) = &*self.0;
        let _open = opened
            .wait_while(lock(open), |open| !*open)
            .unwrap_or_else(|e| e.into_inner());
    }
}

impl PartialEq for Gate {
    /// Whether it is the very same gate.
    fn eq(&self, other: &Gate) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// What an answer waits for.
enum Hold {
    For(Duration),
    Until(Gate),
}

impl Fault {
    /// The Provider says "not now", and to come back after this many seconds.
    pub fn busy(retry_after: u32) -> Fault {
        Fault::status(429, [("retry-after", retry_after.to_string())])
    }

    /// The Provider sends the client on to `url`.
    pub fn redirect(url: &str) -> Fault {
        Fault::status(302, [("location", url.to_owned())])
    }

    /// The Provider answers `status`, with `headers` and no body.
    pub fn status<const N: usize>(status: u16, headers: [(&str, String); N]) -> Fault {
        Fault::Answer(Reply {
            status,
            headers: headers
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
            body: None,
        })
    }
}

#[derive(Default)]
struct State {
    exchanges: Vec<Exchange>,
    /// Which exchanges were replayed.
    replayed: Vec<bool>,
    /// The faults to come, each with the part of a URL it waits for.
    faults: VecDeque<(String, Fault)>,
    requests: Vec<Received>,
    /// The requests that matched no recording.
    unmatched: Vec<Received>,
}

impl Loopback {
    /// Serves the exchanges of `recordings`. Where several match a request,
    /// they are replayed in order, and the last one again after that: so a
    /// Job can be polled any number of times.
    pub fn replay(recordings: impl IntoIterator<Item = Recording>) -> Loopback {
        let exchanges: Vec<_> = recordings
            .into_iter()
            .flat_map(|recording| recording.exchanges)
            .collect();
        let state = Arc::new(Mutex::new(State {
            replayed: vec![false; exchanges.len()],
            exchanges,
            ..State::default()
        }));
        let shared = state.clone();
        let server = Server::start(Arc::new(move |received| {
            let (hold, reaction) = lock(&shared).react(received);
            match hold {
                Hold::For(delay) => std::thread::sleep(delay),
                Hold::Until(gate) => gate.wait(),
            }
            reaction
        }));
        Loopback { server, state }
    }

    /// Where it listens, on `127.0.0.1`.
    pub fn port(&self) -> u16 {
        self.server.port
    }

    /// Applies `faults`, one to each coming request whose URL contains
    /// `part`, in order. An exchange that a fault replaced or spoiled is
    /// still there to be replayed. A whole answer needs no exchange to replace.
    pub fn script(&self, part: &str, faults: impl IntoIterator<Item = Fault>) {
        let faults = faults.into_iter().map(|fault| (part.to_owned(), fault));
        lock(&self.state).faults.extend(faults);
    }

    /// Every request so far, in the order they came.
    pub fn requests(&self) -> Vec<Received> {
        lock(&self.state).requests.clone()
    }

    /// A port on this machine that nobody listens on.
    pub fn nobody() -> u16 {
        TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .expect("a free loopback port")
            .port()
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        let unmatched = std::mem::take(&mut lock(&self.state).unmatched);
        if !unmatched.is_empty() && !std::thread::panicking() {
            panic!("no recording matches these requests: {unmatched:#?}");
        }
    }
}

impl State {
    /// What to do about `received`, and what to wait for first.
    fn react(&mut self, received: Received) -> (Hold, Reaction) {
        self.requests.push(received.clone());
        let matching = |(_, exchange): &(usize, &Exchange)| exchange.request.matches(&received);
        let found = self
            .exchanges
            .iter()
            .enumerate()
            .filter(matching)
            .map(|(at, _)| at)
            .reduce(|first, next| if self.replayed[first] { next } else { first });
        let mut faults = self.faults.iter();
        let fault = faults.position(|(part, _)| received.url.as_str().contains(part));
        let Some(at) = found else {
            // An answer that was scripted for it needs no recorded one.
            let is_answer = |at: &usize| matches!(self.faults[*at].1, Fault::Answer(_));
            let scripted = fault
                .filter(is_answer)
                .and_then(|at| self.faults.remove(at));
            if let Some((_, Fault::Answer(reply))) = scripted {
                let reaction = answer(&reply, |_| {}, usize::MAX);
                return (Hold::For(Duration::ZERO), reaction);
            }
            self.unmatched.push(received);
            let reply = Reply {
                status: 501,
                headers: BTreeMap::new(),
                body: Some(Body::Text("no recording matches this request".to_owned())),
            };
            return (
                Hold::For(Duration::ZERO),
                answer(&reply, |_| {}, usize::MAX),
            );
        };
        let recorded = &ranged(&self.exchanges[at].response, &received);
        let fault = fault.and_then(|at| self.faults.remove(at));
        let fault = fault.map(|(_, fault)| fault);
        let mut hold = Hold::For(Duration::ZERO);
        let reaction = match fault {
            Some(Fault::Answer(reply)) => answer(&reply, |_| {}, usize::MAX),
            Some(Fault::Drop) => Reaction::Drop,
            Some(Fault::Truncate(sent)) => answer(recorded, |_| {}, sent),
            Some(Fault::Corrupt) => answer(recorded, corrupt, usize::MAX),
            Some(Fault::Pause(at, wait)) => {
                let mut whole = answer(recorded, |_| {}, usize::MAX);
                if let Reaction::Answer { pause, .. } = &mut whole {
                    *pause = Some((at, wait));
                }
                whole
            }
            Some(Fault::Endless) => Reaction::Endless {
                status: recorded.status,
                body: recorded.body.as_ref().map(Body::bytes).unwrap_or_default(),
            },
            None | Some(Fault::Delay(_) | Fault::Hold(_)) => {
                match fault {
                    Some(Fault::Delay(wait)) => hold = Hold::For(wait),
                    Some(Fault::Hold(gate)) => hold = Hold::Until(gate),
                    _ => {}
                }
                self.replayed[at] = true;
                answer(recorded, |_| {}, usize::MAX)
            }
        };
        (hold, reaction)
    }
}

/// `reply` with its body as `change` leaves it, of which `sent` bytes go out.
fn answer(reply: &Reply, change: impl FnOnce(&mut [u8]), sent: usize) -> Reaction {
    let mut body = reply.body.as_ref().map(Body::bytes).unwrap_or_default();
    change(&mut body);
    Reaction::Answer {
        status: reply.status,
        headers: reply.headers.clone().into_iter().collect(),
        body,
        sent,
        pause: None,
    }
}

/// `reply`, or the part of it that `received` asks for if it is a file whose
/// host serves parts.
fn ranged(reply: &Reply, received: &Received) -> Reply {
    let says = |name: &str| reply.headers.get(name).map(String::as_str);
    let start = received
        .header("range")
        .and_then(|range| range.strip_prefix("bytes="))
        .and_then(|range| range.strip_suffix('-'))
        .and_then(|start| start.parse::<usize>().ok());
    let current = received
        .header("if-range")
        .is_none_or(|etag| says("etag") == Some(etag));
    let (Some(start), true, Some("bytes")) = (start, current, says("accept-ranges")) else {
        return reply.clone();
    };
    let body = reply.body.as_ref().map(Body::bytes).unwrap_or_default();
    let (status, range, part) = match body.get(start..) {
        Some(part) if !part.is_empty() => (
            206,
            format!("bytes {start}-{}/{}", body.len() - 1, body.len()),
            Body::of(part),
        ),
        _ => (416, format!("bytes */{}", body.len()), None),
    };
    let mut headers = reply.headers.clone();
    headers.insert("content-range".to_owned(), range);
    Reply {
        status,
        headers,
        body: part,
    }
}

/// Changes the byte in the middle of `body`.
fn corrupt(body: &mut [u8]) {
    let middle = body.len() / 2;
    if let Some(byte) = body.get_mut(middle) {
        *byte ^= 0xff;
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}
