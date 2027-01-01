//! Getting a Job's input to fal: by the link fal has for it already, or by
//! an upload to fal's storage. No Job exists yet while this is under way, so
//! whatever goes wrong here costs nothing, and may be tried again.
//!
//! <https://fal.ai/docs/documentation/model-apis/fal-cdn>,
//! <https://fal.ai/docs/documentation/model-apis/file-access-controls> and
//! <https://fal.ai/docs/documentation/model-apis/media-expiration>, read
//! 2026-12-23. They say that an uploaded file is "Public by default -- anyone
//! with the URL can download", and that its life is what the upload asks for.
//! They don't say that a Model could read a file closed to others, so none is
//! closed here, and the Endpoint's `media_terms` tell the user.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use reqwest::Method;
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue, RANGE};
use serde::Deserialize;
use serde_json::json;
use studio_core::{
    FailureKind, JobFailure, JobInput, JobPhase, JobWorkspace, MediaRef, MediaSpec, ProviderError,
};
use tempfile::TempPath;
use tokio::sync::Mutex as Gate;

use super::client::Client;
use super::links::{Links, MediaId};
use super::queue::trouble;
use super::unix_now;
use crate::http::{Call, Http, HttpError};

/// Where an upload begins. The key goes here, and not where the bytes go.
const INITIATE: &str = "https://rest.fal.ai/storage/upload/initiate?storage_type=fal-cdn-v3";

/// How long an upload is to live, as JSON.
const LIFECYCLE: HeaderName = HeaderName::from_static("x-fal-object-lifecycle-preference");

const HOUR: u64 = 60 * 60;

/// How long an uploaded file is to live, which [`MEDIA_TERMS`] say too.
const LIFE: u64 = 24 * HOUR;

/// What becomes of the user's media at fal, as far as its pages say, read
/// 2026-12-24. An account may have other defaults.
///
/// - The 24 hours are what the upload asks for, in the header that
///   <https://fal.ai/docs/documentation/model-apis/media-expiration> has for
///   it: "Expired files are permanently deleted".
/// - The same page: "Request inputs and outputs are stored in the platform for
///   90 days by default." The input has the prompt and the link in it.
/// - What a Model makes is "available for at least 7 days by default",
///   <https://fal.ai/docs/documentation/model-apis/faq>, and "By default, CDN
///   URLs are publicly accessible to anyone with the link",
///   <https://fal.ai/docs/documentation/model-apis/file-access-controls>.
pub(super) const MEDIA_TERMS: &str = "fal is asked to delete the uploaded file after 24 hours, \
     and until then anyone with its link can open it. By default, fal keeps the request, with the \
     prompt and that link, for 90 days, and what it makes for at least 7 days, open to anyone \
     with the link to it";

/// [`MEDIA_TERMS`] for an Endpoint that works from a video. Its copy is [`super::depth::copy`]'s.
pub(super) const VIDEO_TERMS: &str = "fal gets a copy of the video without its sound, and is \
     asked to delete it after 24 hours. Until then anyone with its link can open it. By default, \
     fal keeps the request, with that link, for 90 days, and what it makes for at least 7 days, \
     open to anyone with the link to it";

/// [`MEDIA_TERMS`] for an Endpoint that takes Control Maps for a video.
pub(super) const MAP_TERMS: &str = "fal gets a copy of each Control Map and of the first image, and \
     is asked to delete every uploaded file after 24 hours. Until then anyone with its link can open it. By default, \
     fal keeps the request, with the prompt and those links, for 90 days, and what it makes for \
     at least 7 days, open to anyone with the link to it";

/// [`MEDIA_TERMS`] for an Endpoint that works from a recording. Its copy is
/// [`super::sound`]'s.
pub(super) const SOUND_TERMS: &str = "fal gets the recording, or an uncompressed copy of it, and is \
     asked to delete it after 24 hours. Until then anyone with its link can open it. By default, \
     fal keeps the request, with the text and that link, for 90 days, and what it makes for at \
     least 7 days, open to anyone with the link to it";

/// [`MEDIA_TERMS`] for an Endpoint that makes a video by a sound, from a picture,
/// another video or neither.
pub(super) const SPOKEN_TERMS: &str = "fal gets the sound, and the image as it is or a copy of \
     the video without its own sound, and is asked to delete every uploaded file after 24 hours. \
     Until then anyone with its link can open it. By default, fal keeps the request, with the \
     prompt and those links, for 90 days, and what it makes for at least 7 days, open to anyone \
     with the link to it";

/// A Job may wait in fal's queue before its Model reads the file, so a link
/// that ends sooner than this isn't used any more.
const UPLOAD_MARGIN: u64 = 6 * HOUR;

/// How long fal keeps what its Models made: "available for at least 7 days
/// by default". An account may keep it for less, so a link is tried before
/// it is used.
const OUTPUT_LIFE: u64 = 7 * 24 * HOUR;
const OUTPUT_MARGIN: u64 = 24 * HOUR;

/// How long one upload may take, beside what its bytes do.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// How long trying a link may take.
const TRY_TIMEOUT: Duration = Duration::from_secs(10);

/// What fal's storage has of the user's, for every Job of an adapter.
pub(super) struct Storage {
    links: Links,
    /// The media on their way there now, so that Jobs that need the same
    /// upload it once.
    under_way: Mutex<HashMap<MediaId, Weak<Gate<()>>>>,
}

/// A file to upload.
pub(super) struct Upload {
    /// For people, such as `picture`.
    pub what: &'static str,
    /// Such as `image/png`.
    pub content_type: &'static str,
    pub file: PathBuf,
    pub length: u64,
    /// Removes the file afterwards, if it was made for this.
    pub _made: Option<TempPath>,
}

impl Upload {
    /// `input`, a picture of `largest` bytes at most, as it is.
    pub async fn picture(input: &JobInput, largest: u64) -> Result<Upload, ProviderError> {
        let content_type = content_type(input)?;
        let length = tokio::fs::metadata(&input.file).await;
        let length = length
            .map_err(|error| {
                let reason = format!("the picture can't be read: {error}");
                ProviderError::Failed(JobFailure::new(FailureKind::InvalidRequest, reason))
            })?
            .len();
        if length > largest {
            return Err(unsupported(format!(
                "its picture has {length} bytes, and the Model takes {largest} at most"
            )));
        }
        Ok(Upload {
            what: "picture",
            content_type,
            file: input.file.clone(),
            length,
            _made: None,
        })
    }
}

impl Storage {
    pub fn new(links: Links) -> Storage {
        Storage {
            links,
            under_way: Mutex::default(),
        }
    }

    /// A link that leads to `media`, or to the copy of it that `file` makes.
    /// That is waited for only if there is no link yet. If copies of several
    /// kinds are made of such media, `how` tells them apart, and is otherwise
    /// empty.
    pub async fn link(
        &self,
        client: &Client<'_>,
        media: &MediaRef,
        how: &str,
        file: impl Future<Output = Result<Upload, ProviderError>>,
        workspace: &JobWorkspace,
    ) -> Result<String, ProviderError> {
        let media = MediaId::copied(&client.key, &media.blob, how);
        let gate = self.gate(&media);
        let _alone = gate.lock().await;
        if let Some(url) = self.links.find(&media, unix_now()).await {
            if leads_somewhere(client.http, &url).await {
                return Ok(url);
            }
            self.links.forget(&media, unix_now()).await;
        }
        workspace.phases.enter(JobPhase::Uploading);
        let file = file.await?;
        let began = unix_now();
        let url = upload(client, &file).await?;
        let until = began + LIFE - UPLOAD_MARGIN;
        self.links.keep(&media, url.clone(), until, began).await;
        Ok(url)
    }

    /// Remembers that fal has `input` at `url`, as the output of a request
    /// submitted at `made`.
    pub async fn made(&self, media: MediaId, url: String, made: u64) {
        let now = unix_now();
        let until = made.min(now) + OUTPUT_LIFE - OUTPUT_MARGIN;
        if until > now {
            self.links.keep(&media, url, until, now).await;
        }
    }

    /// Who holds this is the only one to upload `media`.
    fn gate(&self, media: &MediaId) -> Arc<Gate<()>> {
        let mut under_way = self
            .under_way
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        under_way.retain(|_, gate| gate.strong_count() > 0);
        if let Some(gate) = under_way.get(media).and_then(Weak::upgrade) {
            return gate;
        }
        let gate = Arc::new(Gate::default());
        under_way.insert(media.clone(), Arc::downgrade(&gate));
        gate
    }
}

/// What kind of picture `input` is, for the ones fal's Models read.
fn content_type(input: &JobInput) -> Result<&'static str, ProviderError> {
    let codec = match &input.media.spec {
        MediaSpec::Image(image) => &*image.codec,
        _ => return Err(unsupported("it takes a picture".to_owned())),
    };
    match codec {
        "png" => Ok("image/png"),
        "jpeg" => Ok("image/jpeg"),
        "webp" => Ok("image/webp"),
        other => Err(unsupported(format!(
            "its picture is a {other}, and fal takes PNG, JPEG and WebP"
        ))),
    }
}

/// Whether there is still something at `url`: only its first byte is asked
/// for, and without the key.
async fn leads_somewhere(http: &Http, url: &str) -> bool {
    let Ok(call) = Call::get(url) else {
        return false;
    };
    let call = call
        .header(RANGE, HeaderValue::from_static("bytes=0-0"))
        .timeout(TRY_TIMEOUT);
    http.open(&call).await.is_ok()
}

/// Uploads `file`, and returns the link to it. fal is told what kind of file
/// it is, and no name of the user's.
async fn upload(client: &Client<'_>, file: &Upload) -> Result<String, ProviderError> {
    #[derive(Deserialize)]
    struct Initiated {
        upload_url: String,
        file_url: String,
    }
    let kind = file.content_type;
    let file_name = match kind {
        "audio/mpeg" => "audio.mp3".to_owned(),
        _ => kind.replace('/', "."),
    };
    let wanted = json!({ "file_name": file_name, "content_type": kind });
    let lifecycle = json!({ "expiration_duration_seconds": LIFE }).to_string();
    let lifecycle = HeaderValue::from_str(&lifecycle).expect("JSON in ASCII");
    let call = client
        .call(Method::POST, INITIATE)
        .map_err(trouble)?
        .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
        .header(LIFECYCLE, lifecycle)
        .body(wanted.to_string().into_bytes());
    let answer = client.send(call).await.map_err(trouble)?;
    let initiated = serde_json::from_slice::<Initiated>(&answer.body).ok();
    let place = initiated.and_then(
        |Initiated {
             upload_url,
             file_url,
         }| {
            // Both have to be https, and are never shown.
            Call::get(&file_url).ok()?;
            Some((Call::new(Method::PUT, &upload_url).ok()?, file_url))
        },
    );
    let Some((put, file_url)) = place else {
        let what = file.what;
        let reason = format!("fal's answer doesn't say where to upload the {what} to");
        return Err(ProviderError::Failed(JobFailure::other(reason)));
    };
    let put = put
        .header(CONTENT_TYPE, HeaderValue::from_static(kind))
        .file(file.file.clone(), file.length)
        .timeout_beside_upload(UPLOAD_TIMEOUT);
    let sent = client.http.send(&put).await;
    sent.map_err(|error| not_uploaded(file.what, error))?;
    Ok(file_url)
}

/// What it means that the bytes didn't get through. The place for them was
/// for this upload alone and has no key, so a refusal is about neither the
/// key nor the account.
fn not_uploaded(what: &str, error: HttpError) -> ProviderError {
    let words = format!("the {what} can't be uploaded: {error}");
    let kind = match &error {
        HttpError::Unreachable { .. } | HttpError::Unanswered { .. } => {
            Some(FailureKind::Unavailable)
        }
        HttpError::Refused(refusal) if refusal.status == 429 || refusal.status >= 500 => {
            Some(FailureKind::Unavailable)
        }
        _ => None,
    };
    ProviderError::Failed(JobFailure {
        kind,
        reason: words,
    })
}

fn unsupported(reason: String) -> ProviderError {
    ProviderError::Unsupported { reason }
}
