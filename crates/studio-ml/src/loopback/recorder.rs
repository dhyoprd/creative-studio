//! Records exchanges with real Providers. It stands where a [`Loopback`]
//! stands in a test: the adapters talk to it, and it passes each request on
//! to the host it was for and each answer back. So what is recorded is what
//! the shipped code sends.
//!
//! [`Loopback`]: super::Loopback

use std::sync::{Arc, Mutex};

use reqwest::Method;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use studio_core::ProviderKey;
use tokio::runtime::Runtime;

use super::form::Field;
use super::lock;
use super::recording::{Asked, Body, Exchange, Recording, Reply, Source};
use super::secrets::{Scrubber, find_secrets};
use super::server::{Reaction, Received, Server};
use crate::ProvidersConfig;
use crate::http::{Answer, Http, HttpError};

/// Headers that are about one connection, not about what is said over it.
const HOP: [&str; 5] = [
    "connection",
    "content-length",
    "host",
    "keep-alive",
    "transfer-encoding",
];

/// Passes requests on to their hosts and keeps the exchanges in memory.
pub struct Recorder {
    server: Server,
    passed: Arc<Mutex<Passed>>,
}

/// What went through a recorder.
#[derive(Default)]
struct Passed {
    /// Holds secrets, so it goes nowhere before it is scrubbed.
    exchanges: Vec<Exchange>,
    failure: Option<HttpError>,
}

/// Why there is no recording.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RecordError {
    /// A request could not be passed on, or its answer didn't arrive.
    #[error(transparent)]
    Host(#[from] HttpError),
    /// Scrubbing left something that looks like a secret. It says where, but
    /// not what.
    #[error("this still looks like a secret: {}", .0.join("; "))]
    Secrets(Vec<String>),
}

impl Recorder {
    /// Starts passing requests on, to their real hosts. Only with a
    /// `loopback_port` in `hosts` do they go to that port instead, which is
    /// how the recorder itself is tested.
    pub fn start(hosts: &ProvidersConfig) -> std::io::Result<Recorder> {
        let http = Http::new(hosts);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let passed = Arc::new(Mutex::new(Passed::default()));
        let kept = passed.clone();
        let server = Server::start(Arc::new(move |received| {
            pass_on(&runtime, &http, received, &kept)
        }));
        Ok(Recorder { server, passed })
    }

    /// Where it listens, on `127.0.0.1`: the `loopback_port` of the adapters
    /// to record.
    pub fn port(&self) -> u16 {
        self.server.port
    }

    /// The exchanges so far as a recording, without `keys`, account ids and
    /// signed URLs. Nothing is recorded unless every answer arrived whole
    /// and the search for secrets then finds nothing. The next recording
    /// starts from here.
    pub fn take(&self, keys: &[ProviderKey]) -> Result<Recording, RecordError> {
        let Passed { exchanges, failure } = std::mem::take(&mut *lock(&self.passed));
        if let Some(failure) = failure {
            return Err(failure.into());
        }
        let recording = Recording {
            source: Source::Recorded,
            exchanges: Scrubber::new(keys).scrub(exchanges),
        };
        match find_secrets(&recording) {
            left if left.is_empty() => Ok(recording),
            left => Err(RecordError::Secrets(left)),
        }
    }
}

/// Passes `received` on and keeps the exchange.
fn pass_on(runtime: &Runtime, http: &Http, received: Received, passed: &Mutex<Passed>) -> Reaction {
    let method = Method::from_bytes(received.method.as_bytes()).expect("a method was received");
    let mut headers = HeaderMap::new();
    for (name, value) in &received.headers {
        if let (Ok(name), Ok(value)) = (HeaderName::try_from(name), HeaderValue::from_str(value))
            && !HOP.contains(&name.as_str())
        {
            headers.append(name, value);
        }
    }
    let answer = http.pass_on(method, received.url.clone(), headers, received.body.clone());
    let answer = match runtime.block_on(answer) {
        Ok(answer) => answer,
        Err(error) => {
            lock(passed).failure = Some(error);
            return Reaction::Drop;
        }
    };
    let Answer {
        status,
        headers,
        body,
    } = answer;
    let headers: Vec<(String, String)> = headers
        .iter()
        .filter(|(name, _)| !HOP.contains(&name.as_str()))
        .filter_map(|(name, value)| Some((name.to_string(), value.to_str().ok()?.to_owned())))
        .collect();
    let form = received.form();
    let form = form.map(|sent| sent.into_iter().map(Field::of).collect());
    lock(passed).exchanges.push(Exchange {
        request: Asked {
            method: received.method.clone(),
            url: received.url.to_string(),
            key_header: received.key_header().map(str::to_owned),
            headers: received.headers.into_iter().collect(),
            body: match form {
                Some(fields) => Some(Body::Form(fields)),
                None => Body::of(&received.body),
            },
        },
        response: Reply {
            status,
            headers: headers.iter().cloned().collect(),
            body: Body::of(&body),
        },
    });
    let sent = body.len();
    Reaction::Answer {
        status,
        headers,
        body,
        sent,
        pause: None,
    }
}
