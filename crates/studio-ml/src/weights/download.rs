//! Getting the bytes of one file from its source, over as many requests as it
//! takes. What arrives is only counted and hashed here; nothing reads it until
//! the hash is right.

use std::time::Duration;

use reqwest::StatusCode;
use reqwest::header::{
    ACCEPT_ENCODING, CONTENT_LENGTH, CONTENT_RANGE, ETAG, HeaderMap, HeaderName, HeaderValue,
    IF_RANGE, RANGE,
};
use studio_core::{WeightError, WeightFailure, WeightFile};
use tokio::time::timeout;

use super::partial::Partial;
use super::pulse::{Pulse, TICK};
use super::store;
use crate::http::{Call, Http, HttpError, Opened};

/// How many requests in a row may bring next to nothing.
const ATTEMPTS: u32 = 3;
/// How much a request must add to what there ever was, not to be one of those.
const PROGRESS: u64 = 1 << 20;
/// How long to wait before the second attempt. It doubles for the third.
const FIRST_WAIT: Duration = Duration::from_millis(500);

/// One file on its way.
pub(super) struct Download<'a> {
    pub file: &'a WeightFile,
    pub http: Http,
}

/// How a request ended, short of a failure that another one would meet too.
enum Ended {
    /// The source sent all it has.
    Complete,
    /// It stopped early, for this reason.
    Broken(String),
}

impl Download<'_> {
    /// Adds to `partial` until it is as long as the file should be.
    pub async fn finish(
        &self,
        partial: &mut Partial<'_>,
        pulse: &mut Pulse<'_, '_>,
    ) -> Result<(), WeightError> {
        let mut longest = partial.len();
        let mut fruitless = 0;
        let mut wait = FIRST_WAIT;
        while partial.len() < self.file.size {
            let reason = match self.request(partial, pulse).await? {
                Ended::Complete if partial.len() < self.file.size => {
                    return Err(self.wrong_size(Some(partial.len())));
                }
                Ended::Complete => break,
                Ended::Broken(reason) => reason,
            };
            if partial.len() >= longest + PROGRESS {
                longest = partial.len();
                fruitless = 0;
                wait = FIRST_WAIT;
                continue;
            }
            fruitless += 1;
            if fruitless == ATTEMPTS {
                return Err(self.failed(reason));
            }
            waiting(tokio::time::sleep(wait), partial.len(), pulse).await?;
            wait *= 2;
        }
        Ok(())
    }

    /// Asks for what `partial` lacks, and adds what comes.
    async fn request(
        &self,
        partial: &mut Partial<'_>,
        pulse: &mut Pulse<'_, '_>,
    ) -> Result<Ended, WeightError> {
        let from = partial.len();
        let call = self.call(partial)?;
        let opened = waiting(self.http.open(&call), from, pulse).await?;
        let mut answer = match opened {
            Ok(answer) => answer,
            Err(HttpError::Refused(refusal)) if from > 0 && refusal.status == 416 => {
                partial.start_over().map_err(store)?;
                return Ok(Ended::Broken(
                    "its source no longer has what an earlier download began".to_owned(),
                ));
            }
            Err(error) => return Err(self.failed(error.to_string())),
        };
        if answer.status == StatusCode::PARTIAL_CONTENT.as_u16() && from > 0 {
            let part = Part::of(&answer.headers);
            let same = match (partial.version(), etag(&answer.headers)) {
                (Some(before), Some(now)) => before == now,
                _ => true,
            };
            match part {
                Some(part) if part.from == from && same => {
                    if part.of.is_some_and(|size| size != self.file.size) {
                        return Err(self.wrong_size(part.of));
                    }
                }
                _ => {
                    partial.start_over().map_err(store)?;
                    return Ok(Ended::Broken(
                        "its source sent another part than it was asked for".to_owned(),
                    ));
                }
            }
        } else if answer.status == StatusCode::OK.as_u16() {
            if from > 0 {
                // The source sends no parts, or has another file by now.
                partial.start_over().map_err(store)?;
            }
            let length = number(&answer.headers, CONTENT_LENGTH);
            if length.is_some_and(|size| size != self.file.size) {
                return Err(self.wrong_size(length));
            }
        } else {
            return Err(self.failed(format!(
                "its source gave an unexpected answer (status {})",
                answer.status
            )));
        }
        let remembered = partial.remember_version(etag(&answer.headers));
        remembered.map_err(|error| partial.failure(error))?;
        let ended = self.receive(&mut answer, partial, pulse).await?;
        if answer.status == StatusCode::PARTIAL_CONTENT.as_u16() && partial.len() < self.file.size {
            // A part may be shorter than what was asked for.
            return Ok(match ended {
                Ended::Complete => Ended::Broken("its source sent too short a part".to_owned()),
                broken => broken,
            });
        }
        Ok(ended)
    }

    /// Adds the body of `answer` to `partial`, but never more than the file
    /// should have.
    async fn receive(
        &self,
        answer: &mut Opened,
        partial: &mut Partial<'_>,
        pulse: &mut Pulse<'_, '_>,
    ) -> Result<Ended, WeightError> {
        loop {
            let chunk = match waiting(answer.chunk(), partial.len(), pulse).await? {
                Ok(Some(chunk)) => chunk,
                Ok(None) => return Ok(Ended::Complete),
                Err(error) => return Ok(Ended::Broken(error.to_string())),
            };
            if partial.len() + chunk.len() as u64 > self.file.size {
                return Err(self.wrong_size(None));
            }
            partial.append(&chunk)?;
            pulse.beat(partial.len())?;
        }
    }

    /// The request for what `partial` lacks. It never carries a Provider Key.
    fn call(&self, partial: &Partial<'_>) -> Result<Call, WeightError> {
        let call = Call::get(&self.file.source).map_err(|error| self.failed(error.to_string()))?;
        // The hash is of the file itself, not of a compressed form.
        let call = call.header(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        if partial.len() == 0 {
            return Ok(call);
        }
        let range = HeaderValue::from_str(&format!("bytes={}-", partial.len()));
        let call = call.header(RANGE, range.expect("digits are a header's value"));
        let version = partial
            .version()
            .and_then(|etag| HeaderValue::from_str(&etag).ok());
        Ok(match version {
            Some(etag) => call.header(IF_RANGE, etag),
            None => call,
        })
    }

    fn wrong_size(&self, actual: Option<u64>) -> WeightError {
        WeightError::Failed(WeightFailure::WrongSize {
            file: self.file.name.clone(),
            expected: self.file.size,
            actual,
        })
    }

    fn failed(&self, reason: String) -> WeightError {
        WeightError::Failed(WeightFailure::Source {
            file: self.file.name.clone(),
            reason,
        })
    }
}

/// The part of a file that an answer holds, from its `Content-Range`.
struct Part {
    from: u64,
    /// How long the whole file is, if the source says.
    of: Option<u64>,
}

impl Part {
    fn of(headers: &HeaderMap) -> Option<Part> {
        let range = headers.get(CONTENT_RANGE)?.to_str().ok()?;
        let (place, whole) = range.strip_prefix("bytes ")?.split_once('/')?;
        Some(Part {
            from: place.split_once('-')?.0.trim().parse().ok()?,
            of: whole.trim().parse().ok(),
        })
    }
}

/// The `ETag` in `headers` if it is a strong one, which alone can vouch for a
/// part of a file.
fn etag(headers: &HeaderMap) -> Option<&str> {
    let etag = headers.get(ETAG)?.to_str().ok()?;
    etag.starts_with('"').then_some(etag)
}

fn number(headers: &HeaderMap, name: HeaderName) -> Option<u64> {
    headers.get(name)?.to_str().ok()?.trim().parse().ok()
}

/// What `future` comes to, with `pulse` beating meanwhile at `done` bytes.
async fn waiting<T>(
    future: impl Future<Output = T>,
    done: u64,
    pulse: &mut Pulse<'_, '_>,
) -> Result<T, WeightError> {
    let mut future = std::pin::pin!(future);
    loop {
        match timeout(TICK, &mut future).await {
            Ok(value) => return Ok(value),
            Err(_) => pulse.beat(done)?,
        }
    }
}
