//! fal, a cloud Provider (ADR-0004). [`queue`] speaks its queue API,
//! [`models`] has what it offers, and [`storage`] gets the user's media
//! there. What is special to depth maps is in [`depth`], to Control Maps for a
//! video in [`steady`], and to 3D media in [`three_d`].
//!
//! What a Job has made is fal's to keep, so this holds nothing about any Job:
//! every poll and cancel goes by the handle alone, in this engine or the next.
//! All it remembers is what [`links`] and [`terms`] have, which it can do
//! without.

mod client;
mod depth;
mod links;
mod models;
mod picture;
mod queue;
mod sound;
mod steady;
mod storage;
mod terms;
mod three_d;

use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::HeaderMap;
use serde_json::Value;
use studio_core::{
    BlobHash, CancelOutcome, EndpointDescriptor, FailureKind, JobFailure, JobHandle, JobOutput,
    JobPhase, JobRequest, JobStatus, JobWorkspace, KeyCheck, KeyReader, MediaSpec, PhaseSink,
    Price, Provider, ProviderError, ProviderFuture, ProviderId, ProviderKey,
};
use tokio::time::timeout;

use crate::FAL;
use crate::fetch::{FetchError, fetch};
use crate::http::{Http, KeyHeader, Refusal};
use crate::job_input::given;
use crate::key_check::{KeyQuestion, read_key};
use client::Client;
use depth::{NoMap, Source};
use links::{Links, MediaId};
use models::Takes;
use queue::{Ended, Outcome, Queue, Queued, Standing};
use steady::Steady;
use storage::{Storage, Upload};
pub(crate) use terms::Terms;

/// How fal takes a key.
/// <https://fal.ai/docs/api-reference/platform-apis/authentication>
pub(crate) const KEY: KeyHeader = KeyHeader {
    name: "authorization",
    scheme: "Key ",
};

/// The price of one Model. fal says of this call that it takes "Required
/// permissions: none. Any authenticated caller can use this API", so a key
/// limited to some Models or uses passes too, and that it answers a request
/// without a valid key with 401. It only reads a price list; nothing is
/// generated, and generations are what fal bills.
/// <https://fal.ai/docs/platform-apis/v1/models/pricing>, read 2026-12-23.
pub(crate) const KEY_QUESTION: KeyQuestion = KeyQuestion {
    provider: FAL,
    name: "fal",
    url: "https://api.fal.ai/v1/models/pricing?endpoint_id=fal-ai/flux/dev",
    key: KEY,
    read: read_refusal,
};

/// fal documents 401 for a key that is wrong or revoked, and 403 for one that
/// "does not carry the permission the endpoint requires".
/// <https://fal.ai/docs/api-reference/platform-apis/authentication#troubleshooting>
fn read_refusal(refusal: &Refusal) -> Option<KeyCheck> {
    match refusal.status {
        401 => Some(KeyCheck::Rejected),
        403 => Some(KeyCheck::Restricted {
            reason: "fal knows this key but didn't allow it to be checked. It may still \
                     generate; see its permissions at fal.ai/dashboard/keys"
                .to_owned(),
        }),
        _ => None,
    }
}

/// "Every new account starts with a concurrency limit of 2", and what is over
/// it waits in fal's queue.
/// <https://fal.ai/docs/documentation/model-apis/concurrency-limits>, read
/// 2026-12-23.
const JOBS_AT_ONCE: u32 = 2;

/// How long after a Job is given up its upload may still go on.
const NOTICED: Duration = Duration::from_millis(50);

/// The adapter.
pub(crate) struct Fal {
    http: Http,
    keys: Arc<dyn KeyReader>,
    storage: Storage,
    terms: Terms,
}

impl Fal {
    /// One that remembers in `links_file`, if it is given one, what fal has
    /// of the user's media, and that goes by `terms`.
    pub fn new(
        http: Http,
        keys: Arc<dyn KeyReader>,
        links_file: Option<PathBuf>,
        terms: Terms,
    ) -> Fal {
        Fal {
            http,
            keys,
            storage: Storage::new(Links::new(links_file)),
            terms,
        }
    }

    /// fal, with the key as it is now, for a Job that reports to `phases`.
    /// fal lets some Models be used without a key, which is not for a Job: it
    /// would be nobody's.
    async fn client<'a>(
        &'a self,
        phases: Option<&'a dyn PhaseSink>,
    ) -> Result<Client<'a>, ProviderError> {
        let no_key = |reason| ProviderError::Failed(JobFailure::new(FailureKind::BadKey, reason));
        let key = read_key(&self.keys, &self.id())
            .await
            .map_err(|error| no_key(format!("the fal Provider Key can't be read: {error}")))?
            .ok_or_else(|| no_key("no fal Provider Key is set".to_owned()))?;
        Ok(Client {
            http: &self.http,
            key,
            phases,
        })
    }

    async fn submit_job(
        &self,
        endpoint: &EndpointDescriptor,
        request: &JobRequest,
        workspace: &JobWorkspace,
    ) -> Result<JobHandle, ProviderError> {
        let id = &endpoint.id;
        let model = models::model(&id.0).ok_or_else(|| ProviderError::UnknownEndpoint {
            endpoint: id.clone(),
        })?;
        let limits = (model.endpoint)().limits;
        limits
            .take_driving_audio(request.driving_audio().is_some())
            .and_then(|()| limits.take_three_d(request.three_d().as_ref()))
            .map_err(|unmet| ProviderError::Unsupported {
                reason: format!("{id}: {unmet}"),
            })?;
        let mut input = (model.input)(request)?;
        let client = self.client(Some(&*workspace.phases)).await?;
        let mut source = None;
        let mut links = Vec::new();
        for media in request.inputs() {
            let given = given(workspace, media)?;
            if let Takes::Several { largest, .. } = model.takes
                && let MediaSpec::Image(_) = media.spec
            {
                // So that none is sent if another can't be.
                Upload::picture(given, largest.picture, workspace).await?;
            }
        }
        for media in request.inputs() {
            let given = given(workspace, media)?;
            let (field, link) = match model.takes {
                Takes::Words => {
                    return Err(ProviderError::Unsupported {
                        reason: "it takes no media".to_owned(),
                    });
                }
                Takes::Picture { field, largest } => {
                    let picture = Upload::picture(given, largest, workspace).await?;
                    let picture = std::future::ready(Ok(picture));
                    let how = picture::how(media);
                    let link = self.storage.link(&client, media, how, picture, workspace);
                    (field, unless_cancelled(workspace, link).await?)
                }
                Takes::Several { largest, .. } => {
                    let link = match &media.spec {
                        MediaSpec::Video(video) => {
                            let steady = Steady::of(request, video)?;
                            let copy = steady.copy(given, workspace);
                            let how = steady.to_string();
                            let link = self.storage.link(&client, media, &how, copy, workspace);
                            unless_cancelled(workspace, link).await?
                        }
                        MediaSpec::Audio(_) => {
                            let how = largest
                                .sound
                                .map(|largest| format!(" in {largest} bytes"))
                                .unwrap_or_default();
                            let largest = largest.sound.unwrap_or(u64::MAX);
                            let sound = Upload::sound(given, largest, workspace);
                            let link = self.storage.link(&client, media, &how, sound, workspace);
                            unless_cancelled(workspace, link).await?
                        }
                        MediaSpec::Image(_) => {
                            let picture = Upload::picture(given, largest.picture, workspace);
                            let how = picture::how(media);
                            let link = self.storage.link(&client, media, how, picture, workspace);
                            unless_cancelled(workspace, link).await?
                        }
                        MediaSpec::Mesh(_) | MediaSpec::Splat(_) => {
                            let reason = "no Endpoint here is sent 3D media".to_owned();
                            return Err(ProviderError::Unsupported { reason });
                        }
                    };
                    links.push(link);
                    continue;
                }
                Takes::VideoToMap { field, frames } => {
                    let video = Source::of(given, frames, workspace);
                    let video = unless_cancelled(workspace, video).await?;
                    let copy = video.copy(given, workspace);
                    let link = self.storage.link(&client, media, "", copy, workspace);
                    let link = unless_cancelled(workspace, link).await?;
                    source = Some(video);
                    (field, link)
                }
            };
            input[field] = link.into();
        }
        if let Takes::Several { place, .. } = model.takes {
            place(request, links, &mut input);
        }
        if workspace.cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        Queue(client).submit(&id.0, &input, source).await
    }

    async fn poll_job(
        &self,
        handle: &JobHandle,
        workspace: &JobWorkspace,
    ) -> Result<JobStatus, ProviderError> {
        // fal doesn't say how far a request is.
        let running = |phase| {
            workspace.phases.enter(phase);
            Ok(JobStatus::Running { progress: 0.0 })
        };
        let queued = known(handle)?;
        let queue = Queue(self.client(Some(&*workspace.phases)).await?);
        let error = match queue.standing(&queued).await? {
            Standing::Waiting => return running(JobPhase::Queued),
            Standing::Running => return running(JobPhase::Running),
            Standing::Over(error) => error,
        };
        let Outcome { ended, headers } = queue.result(&queued, error).await?;
        let price = models::model(&queued.model)
            .filter(|model| model.bills_by_price)
            .and_then(|model| self.terms.endpoint(model).price);
        if let Some(usd) = price.and_then(|price| billed(&headers, &price)) {
            workspace.phases.charged(usd);
        }
        match ended {
            Ended::NotYet => running(JobPhase::Running),
            Ended::Failed(failure) => Ok(JobStatus::Failed(failure)),
            Ended::Cancelled => Ok(JobStatus::Cancelled),
            Ended::Made(output) => {
                let key = &queue.0.key;
                self.save(handle, &queued, &output, key, workspace).await
            }
        }
    }

    /// Fetches the file that `made`, a Model's output, names into `workspace`.
    async fn save(
        &self,
        handle: &JobHandle,
        queued: &Queued,
        made: &[u8],
        key: &ProviderKey,
        workspace: &JobWorkspace,
    ) -> Result<JobStatus, ProviderError> {
        let model = models::model(&queued.model);
        let outputs = model.map_or(&OUTPUTS[..], |model| model.outputs);
        let (url, output) = match output(made, outputs) {
            Ok(found) => found,
            Err(failure) => return Ok(JobStatus::Failed(failure)),
        };
        workspace.phases.enter(JobPhase::Saving);
        let file = workspace.dir.join(&handle.id.0);
        let map = workspace.dir.join(format!("{}.mkv", handle.id));
        if queued.source.is_some() && tokio::fs::try_exists(&map).await.unwrap_or(false) {
            return Ok(JobStatus::Succeeded {
                outputs: vec![JobOutput::File(map)],
            });
        }
        let words = |error: &FetchError| format!("the output can't be fetched: {error}");
        match fetch(&self.http, &url, &file, output.largest).await {
            Ok(()) => {
                if let Some(source) = &queued.source {
                    let mapped = source.map(&file, &map, workspace).await;
                    // It is only in the way now.
                    let _ = tokio::fs::remove_file(&file).await;
                    return match mapped {
                        Ok(()) => Ok(JobStatus::Succeeded {
                            outputs: vec![JobOutput::File(map)],
                        }),
                        Err(NoMap::Wrong(failure)) => Ok(JobStatus::Failed(failure)),
                        Err(NoMap::Unwritten(failure)) => Err(ProviderError::Failed(failure)),
                    };
                }
                if let (true, Some(made)) = (output.is_picture, queued.submitted_at)
                    && let Some(content) = hash(&file).await
                {
                    let media = MediaId::new(key, &content);
                    self.storage.made(media, url, made).await;
                }
                Ok(JobStatus::Succeeded {
                    outputs: vec![JobOutput::File(file)],
                })
            }
            // The Job is paid for, and its output still there.
            Err(error @ FetchError::Interrupted(_)) => Err(ProviderError::Failed(JobFailure::new(
                FailureKind::Unavailable,
                words(&error),
            ))),
            Err(error @ FetchError::Disk(_)) => {
                Err(ProviderError::Failed(JobFailure::other(words(&error))))
            }
            Err(error @ FetchError::Gone(_)) => Ok(JobStatus::Failed(JobFailure::new(
                FailureKind::Expired,
                words(&error),
            ))),
            Err(error @ FetchError::Refused(_)) => {
                Ok(JobStatus::Failed(JobFailure::other(words(&error))))
            }
        }
    }
}

impl Provider for Fal {
    fn id(&self) -> ProviderId {
        ProviderId(FAL.to_owned())
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        let models = models::MODELS.iter();
        models.map(|model| self.terms.endpoint(model)).collect()
    }

    fn is_refresh_due(&self) -> bool {
        self.terms.is_due()
    }

    fn refresh(&self) -> ProviderFuture<'_, bool> {
        Box::pin(async {
            match read_key(&self.keys, &self.id()).await {
                Ok(Some(key)) => self.terms.refresh(&self.http, key).await,
                _ => false,
            }
        })
    }

    fn can_resume(&self) -> bool {
        true
    }

    fn jobs_at_once(&self) -> Option<u32> {
        Some(JOBS_AT_ONCE)
    }

    fn submit<'a>(
        &'a self,
        endpoint: &'a EndpointDescriptor,
        request: &'a JobRequest,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobHandle, ProviderError>> {
        Box::pin(self.submit_job(endpoint, request, workspace))
    }

    fn poll<'a>(
        &'a self,
        job: &'a JobHandle,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobStatus, ProviderError>> {
        Box::pin(self.poll_job(job, workspace))
    }

    fn cancel<'a>(
        &'a self,
        job: &'a JobHandle,
    ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>> {
        Box::pin(async move {
            let queued = known(job)?;
            Queue(self.client(None).await?).cancel(&queued).await
        })
    }
}

/// The request in fal's queue that `handle` names.
fn known(handle: &JobHandle) -> Result<Queued, ProviderError> {
    Queued::of(handle).ok_or_else(|| ProviderError::UnknownJob {
        job: handle.id.clone(),
    })
}

/// What comes of `work`, unless nobody wants the Job any more before it is
/// done. Then it is dropped where it is.
async fn unless_cancelled<T>(
    workspace: &JobWorkspace,
    work: impl Future<Output = Result<T, ProviderError>>,
) -> Result<T, ProviderError> {
    let mut work = pin!(work);
    while !workspace.cancel.is_cancelled() {
        if let Ok(done) = timeout(NOTICED, work.as_mut()).await {
            return done;
        }
    }
    Err(ProviderError::Cancelled)
}

/// Where in its answer a Model says what it made.
struct Output {
    /// A JSON pointer to the URL.
    at: &'static str,
    /// The largest file that is taken, in bytes.
    largest: u64,
    /// Whether another Job here can work from it.
    is_picture: bool,
}

/// fal's Models answer in one of these forms. Those that make 3D media have
/// forms of their own, in [`three_d`].
///
/// A PNG of 8.3 megapixels, the most any of its Models here makes, has at most
/// 67 million bytes of pixels, at 16 bits a channel. Somebody
/// talks for five minutes at most, and that fits at 200 megabits a second, many
/// times what any Model spends on 1080p. A video whose lips are moved is as long
/// and as large as it was: in 4K at 100 megabits a second, eleven minutes fit. It
/// is paid for by then, so what is refused is only what can't be meant. The
/// longest sound that is asked for is ten minutes, which as
/// stereo at 48 kHz in 32 bits is 230 megabytes.
const OUTPUTS: [Output; 5] = [
    Output {
        at: "/images/0/url",
        largest: 128 << 20,
        is_picture: true,
    },
    Output {
        at: "/video/url",
        largest: 8 << 30,
        is_picture: false,
    },
    Output {
        at: "/audio/url",
        largest: LARGEST_SOUND,
        is_picture: false,
    },
    // Mirelo's, which makes one or several.
    Output {
        at: "/audio/0/url",
        largest: LARGEST_SOUND,
        is_picture: false,
    },
    // Chatterbox Turbo's page has the URL itself in its example, and so has
    // Stable Audio's.
    Output {
        at: "/audio",
        largest: LARGEST_SOUND,
        is_picture: false,
    },
];

const LARGEST_SOUND: u64 = 256 << 20;

/// The URL of what a Model made, which is at one of `outputs` in its answer in
/// `body`, or why there is none to use. The first that is there counts.
fn output(
    body: &[u8],
    outputs: &'static [Output],
) -> Result<(String, &'static Output), JobFailure> {
    let answer: Value = serde_json::from_slice(body).unwrap_or_default();
    // "Images flagged as unsafe are returned as black images."
    if answer["has_nsfw_concepts"][0] == true {
        return Err(JobFailure::new(
            FailureKind::RefusedContent,
            "fal's safety checker blacked the picture out",
        ));
    }
    let found = outputs.iter().find_map(|output| {
        let url = answer.pointer(output.at)?.as_str()?;
        Some((url.to_owned(), output))
    });
    found.ok_or_else(|| JobFailure::other("fal's answer names nothing that it made"))
}

/// The content of `file`, if it can be read.
async fn hash(file: &Path) -> Option<BlobHash> {
    let bytes = tokio::fs::read(file).await.ok()?;
    Some(BlobHash::of(&bytes))
}

/// Seconds since 1970.
fn unix_now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_secs()
}

/// What a request cost in US dollars by `headers`, those of its result, at
/// `price`: "Billing units charged for this request", in the unit of the
/// Model's price. Not every Model reports them.
/// <https://fal.ai/docs/documentation/model-apis/common-parameters>, read
/// 2026-12-23.
fn billed(headers: &HeaderMap, price: &Price) -> Option<f64> {
    let units = headers.get("x-fal-billable-units")?.to_str().ok()?;
    let units: f64 = units.trim().parse().ok()?;
    Some(units * (price.amount.as_nanos() as f64 / 1e9))
}

#[cfg(test)]
mod tests {
    use reqwest::header::HeaderValue;
    use serde_json::json;

    use super::*;

    #[test]
    fn what_a_request_cost_is_its_billable_units_at_the_models_price() {
        let price = models::model("fal-ai/z-image/turbo")
            .and_then(|model| (model.endpoint)().price)
            .unwrap();
        let cost = |units: Option<&'static str>| {
            let units = units.map(HeaderValue::from_static);
            let name = |value| ("x-fal-billable-units".parse().unwrap(), value);
            billed(&units.map(name).into_iter().collect(), &price)
        };

        assert_eq!(cost(Some("3")), Some(0.015));
        assert_eq!(cost(Some("0")), Some(0.0));
        let part = cost(Some("0.065536")).unwrap();
        assert!((part - 0.000_327_68).abs() < 1e-12, "{part}");
        assert_eq!(cost(Some("-1")), Some(-0.005), "core judges it");
        for nothing in [None, Some(""), Some("two")] {
            assert_eq!(cost(nothing), None, "{nothing:?}");
        }
    }

    #[test]
    fn a_picture_that_was_blacked_out_is_refused_content() {
        let made = |flagged: &str| {
            let body = format!(
                r#"{{ "images": [{{ "url": "https://v3b.fal.media/files/a.png" }}],
                      "has_nsfw_concepts": {flagged} }}"#
            );
            let found = output(body.as_bytes(), &OUTPUTS).map(|(url, _)| url);
            found.map_err(|failure| failure.kind)
        };
        let url = "https://v3b.fal.media/files/a.png".to_owned();

        assert_eq!(made("[false]"), Ok(url.clone()));
        assert_eq!(made("[]"), Ok(url));
        assert_eq!(made("[true]"), Err(Some(FailureKind::RefusedContent)));
        for body in ["", "{}", r#"{ "images": [] }"#, r#"{ "video": null }"#] {
            assert!(output(body.as_bytes(), &OUTPUTS).is_err(), "{body}");
        }
    }

    #[test]
    fn a_video_is_found_and_may_be_larger_than_a_picture() {
        let body = br#"{ "video": { "url": "https://v3b.fal.media/files/a.mp4" } }"#;

        let (url, found) = output(body, &OUTPUTS).unwrap();

        assert_eq!(url, "https://v3b.fal.media/files/a.mp4");
        assert!(!found.is_picture);
        assert!(found.largest > OUTPUTS[0].largest);
    }

    #[test]
    fn a_sound_is_found_in_every_form() {
        let url = "https://v3b.fal.media/files/a.wav";
        for body in [
            json!({ "audio": { "url": url, "content_type": "audio/wav" } }),
            json!({ "audio": url }),
            json!({ "audio": [{ "url": url, "content_type": "audio/wav" }] }),
        ] {
            let found = output(body.to_string().as_bytes(), &OUTPUTS).map(|(url, _)| url);
            assert_eq!(found.as_deref(), Ok(url), "{body}");
        }
    }

    /// What a Model makes beside what was asked for is never taken for it.
    #[test]
    fn of_several_files_the_one_of_the_kind_asked_for_is_taken() {
        let at = |name: &str| json!({ "url": format!("https://v3b.fal.media/files/{name}") });
        let found = |id: &str, answer: Value| {
            let outputs = models::model(id).unwrap().outputs;
            let (url, _) = output(answer.to_string().as_bytes(), outputs).ok()?;
            Some(url.rsplit('/').next().unwrap().to_owned())
        };
        let (idol, tripo) = ("speridlabs/idol", "tripo3d/h3.5/image-to-3d");

        let mut splat = json!({
            "model_mesh": at("splat.ply"),
            "model_glb": at("points.glb"),
            "model_splat_glb": at("splat.glb"),
            "preprocessed_image": at("cut_out.png"),
        });
        assert_eq!(found(idol, splat.clone()).as_deref(), Some("splat.glb"));
        splat["model_splat_glb"] = Value::Null;
        assert_eq!(found(idol, splat).as_deref(), Some("splat.ply"));
        assert_eq!(found(idol, json!({ "model_glb": at("points.glb") })), None);

        let mut mesh = json!({
            "model_mesh": at("chair.fbx"),
            "model_urls": {
                "glb": at("chair.glb"),
                "fbx": at("chair.fbx"),
                "base_model": at("grey.glb"),
                "pbr_model": at("chair_pbr.glb"),
            },
            "rendered_image": at("chair.webp"),
        });
        let found_in = found(tripo, mesh.clone());
        assert_eq!(found_in.as_deref(), Some("chair_pbr.glb"));
        mesh["model_urls"]["pbr_model"] = Value::Null;
        let found_in = found(tripo, mesh.clone());
        assert_eq!(found_in.as_deref(), Some("chair.glb"));
        mesh["model_urls"]["glb"] = Value::Null;
        assert_eq!(found(tripo, mesh), None);
        let rodin = json!({
            "model_mesh": at("chair.glb"),
            "model_meshes": [at("shaded.glb")],
            "textures": [at("colour.png")],
        });
        let rodin = found("fal-ai/hyper3d/rodin/v2.5", rodin);
        assert_eq!(rodin.as_deref(), Some("chair.glb"));
        let trellis = found("fal-ai/trellis-2", json!({ "model_glb": at("chair.glb") }));
        assert_eq!(trellis.as_deref(), Some("chair.glb"));
    }
}
