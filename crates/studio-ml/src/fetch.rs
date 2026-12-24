//! Fetching what a cloud Provider made, from the URL it gave, into a file.
//!
//! The request carries no Provider Key, goes over HTTPS only and follows a
//! few redirects at most, which [`Http`] sees to. The bytes are kept as they
//! come. What they are is for whoever ingests the file to find out.
//!
//! The URL is the Provider's word, and may name any host. That is let be: a
//! host has to prove its name with a certificate this computer trusts, which
//! one on a private network can't do for a name it doesn't own; the request
//! says nothing about the user; and what comes back is only ever decoded as
//! media, for the user alone.

use std::path::Path;

use tokio::fs::{self, File};
use tokio::io::AsyncWriteExt;

use crate::http::{Call, Http, HttpError};

/// Why a file wasn't fetched.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum FetchError {
    /// Its host couldn't be reached, had trouble or broke off. It may work
    /// later.
    #[error("{0}")]
    Interrupted(String),
    /// Its host doesn't have it, or not any more.
    #[error("{0} no longer has it")]
    Gone(String),
    /// It can't be had, however often it is asked for.
    #[error("{0}")]
    Refused(String),
    /// It can't be written down here.
    #[error("it cannot be written: {0}")]
    Disk(String),
}

/// Fetches what is at `url` into `file`, which is there only once it is
/// complete. If it already is, nothing is asked for again. Anything over
/// `limit` bytes is refused.
pub(crate) async fn fetch(
    http: &Http,
    url: &str,
    file: &Path,
    limit: u64,
) -> Result<(), FetchError> {
    if fs::try_exists(file).await.map_err(disk)? {
        return Ok(());
    }
    let partial = file.with_extension("partial");
    let mut fetched = receive(http, url, &partial, limit).await;
    if fetched.is_ok() {
        fetched = fs::rename(&partial, file).await.map_err(disk);
    }
    if fetched.is_err() {
        // There may be none. The Job's folder goes soon anyway.
        let _ = fs::remove_file(&partial).await;
    }
    fetched
}

async fn receive(http: &Http, url: &str, file: &Path, limit: u64) -> Result<(), FetchError> {
    let call = Call::get(url).map_err(read)?;
    let mut answer = http.open(&call).await.map_err(read)?;
    let mut written = File::create(file).await.map_err(disk)?;
    let mut length = 0;
    while let Some(chunk) = answer.chunk().await.map_err(read)? {
        length += chunk.len() as u64;
        if length > limit {
            return Err(FetchError::Refused(format!(
                "it is over {limit} bytes long"
            )));
        }
        written.write_all(&chunk).await.map_err(disk)?;
    }
    // A write may still be under way, and its error is told here.
    written.flush().await.map_err(disk)?;
    drop(written.into_std().await);
    Ok(())
}

fn read(error: HttpError) -> FetchError {
    let said = error.to_string();
    match error {
        HttpError::Unreachable { .. } | HttpError::Unanswered { .. } => {
            FetchError::Interrupted(said)
        }
        HttpError::Refused(refusal) => match refusal.status {
            404 | 410 => FetchError::Gone(refusal.host),
            408 | 429 | 500.. => FetchError::Interrupted(said),
            _ => FetchError::Refused(said),
        },
        HttpError::Redirected { .. } | HttpError::TooLong { .. } | HttpError::NotHttps => {
            FetchError::Refused(said)
        }
    }
}

fn disk(error: std::io::Error) -> FetchError {
    FetchError::Disk(error.to_string())
}
