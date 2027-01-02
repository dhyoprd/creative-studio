//! Providers and their Endpoints (ADR-0004): what can fulfil a Capability,
//! and the registry the composition root fills with every Provider adapter.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, PoisonError, RwLock};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::accounts::{VoiceCloner, VoiceDirectory};
use crate::date::Date;
use crate::faces::SamePerson;
use crate::fitting::{Fitted, LimitUnmet, Limits, Wishes};
use crate::jobs::{
    CancelOutcome, FailureKind, JobFailure, JobHandle, JobId, JobRequest, JobStatus, JobWorkspace,
};
use crate::machine::DeviceNeed;
use crate::money::Usd;
use crate::pricing::{Estimate, Extent, Price};

/// A kind of generation or analysis a Node asks for, independent of which
/// Model fulfils it. Adding one is an additive change to core (ADR-0019).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    TextToVideo,
    TextToImage,
    ImageToVideo,
    TextToSoundEffect,
    TextToMusic,
    /// The effects and ambience that go with a video, as a sound of its own
    /// that is as long.
    VideoToAudio,
    /// A video again, with the lips of whoever is seen in it moving to a sound.
    LipSync,
    /// A still come to life: whoever is seen in it says what is heard.
    TalkingVideo,
    /// A mesh or a splat of what one or more images show.
    #[serde(rename = "image_to_3d")]
    ImageTo3D,
    /// A text said in a Voice. An Endpoint that makes video with sound of its
    /// own doesn't offer it: what is said there is in nobody's Voice.
    TextToSpeech,
    /// A voice of the Provider's own from sounds of somebody speaking, which an
    /// Endpoint of the same set of voices can speak in from then on.
    VoiceClone,
    /// When each word of a text is said in a sound.
    Alignment,
    /// How near each part of a picture is, as a depth Control Map.
    DepthEstimation,
    /// Where the faces are in each Frame.
    FaceDetection,
    /// What tells one face from others.
    FaceEmbedding,
    /// How the people in each Frame hold themselves, as a Pose Track.
    PoseEstimation,
}

impl Capability {
    /// Whether a `duration` of 0 leaves the length of what is made to the Model.
    pub fn leaves_length_open(self) -> bool {
        match self {
            Capability::TextToSoundEffect | Capability::TextToMusic => true,
            Capability::TextToVideo
            | Capability::TextToImage
            | Capability::ImageToVideo
            | Capability::VideoToAudio
            | Capability::LipSync
            | Capability::TalkingVideo
            | Capability::ImageTo3D
            | Capability::TextToSpeech
            | Capability::VoiceClone
            | Capability::Alignment
            | Capability::DepthEstimation
            | Capability::FaceDetection
            | Capability::FaceEmbedding
            | Capability::PoseEstimation => false,
        }
    }

    /// Whether what is made for it is as long as the video it is given, and the
    /// sound it is given along with that is filled up with silence to its end.
    pub(crate) fn fills_up_its_sound(self) -> bool {
        match self {
            Capability::LipSync => true,
            Capability::TextToVideo
            | Capability::TextToImage
            | Capability::ImageToVideo
            | Capability::TextToSoundEffect
            | Capability::TextToMusic
            | Capability::VideoToAudio
            | Capability::TalkingVideo
            | Capability::ImageTo3D
            | Capability::TextToSpeech
            | Capability::VoiceClone
            | Capability::Alignment
            | Capability::DepthEstimation
            | Capability::FaceDetection
            | Capability::FaceEmbedding
            | Capability::PoseEstimation => false,
        }
    }

    /// Whether a Node asking for it has an optional `audio` input whose sound
    /// drives the generated video.
    pub(crate) fn takes_driving_audio(self) -> bool {
        match self {
            Capability::TextToVideo | Capability::ImageToVideo => true,
            Capability::TextToImage
            | Capability::TextToSoundEffect
            | Capability::TextToMusic
            | Capability::VideoToAudio
            | Capability::LipSync
            | Capability::TalkingVideo
            | Capability::ImageTo3D
            | Capability::TextToSpeech
            | Capability::VoiceClone
            | Capability::Alignment
            | Capability::DepthEstimation
            | Capability::FaceDetection
            | Capability::FaceEmbedding
            | Capability::PoseEstimation => false,
        }
    }

    /// Whether what is made for it goes by a seed, if the Endpoint takes one.
    /// What is found in media, and a voice made from sounds, has none.
    pub(crate) fn goes_by_seed(self) -> bool {
        match self {
            Capability::TextToVideo
            | Capability::TextToImage
            | Capability::ImageToVideo
            | Capability::TextToSoundEffect
            | Capability::TextToMusic
            | Capability::VideoToAudio
            | Capability::LipSync
            | Capability::TalkingVideo
            | Capability::ImageTo3D
            | Capability::TextToSpeech => true,
            Capability::VoiceClone
            | Capability::Alignment
            | Capability::DepthEstimation
            | Capability::FaceDetection
            | Capability::FaceEmbedding
            | Capability::PoseEstimation => false,
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Capability::TextToVideo => "text_to_video",
            Capability::TextToImage => "text_to_image",
            Capability::ImageToVideo => "image_to_video",
            Capability::TextToSoundEffect => "text_to_sound_effect",
            Capability::TextToMusic => "text_to_music",
            Capability::VideoToAudio => "video_to_audio",
            Capability::LipSync => "lip_sync",
            Capability::TalkingVideo => "talking_video",
            Capability::ImageTo3D => "image_to_3d",
            Capability::TextToSpeech => "text_to_speech",
            Capability::VoiceClone => "voice_clone",
            Capability::Alignment => "alignment",
            Capability::DepthEstimation => "depth_estimation",
            Capability::FaceDetection => "face_detection",
            Capability::FaceEmbedding => "face_embedding",
            Capability::PoseEstimation => "pose_estimation",
        })
    }
}

/// An Endpoint's id: one Model on one Provider, such as `test/text-to-video`.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct EndpointId(pub String);

/// A Provider's id, such as `test` or `fal`.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct ProviderId(pub String);

/// A Model's id, such as `wan-2.2`.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct ModelId(pub String);

impl fmt::Display for EndpointId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// One Model as served by one Provider: the thing a Job is routed to.
///
/// It is plain data. Write one as what it says beyond
/// [`EndpointDescriptor::new`], or read it from its serde form; a field
/// added later then changes neither.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EndpointDescriptor {
    pub id: EndpointId,
    pub provider: ProviderId,
    pub model: ModelId,
    /// The weights hash or the Provider's model version. It is part of the
    /// cache key (ADR-0006).
    pub model_hash: String,
    pub capabilities: Vec<Capability>,
    /// Whether the Endpoint runs on this machine.
    pub local: bool,
    /// What a typical Job costs, in US dollars, for listings. What a Node
    /// costs is on the compiled Node.
    pub est_cost_usd: f32,
    /// The Model's quality from the curated table, not a Provider's own score.
    pub quality: f32,
    /// What it charges. Without a price every Job costs `est_cost_usd`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<Price>,
    /// What it can take and make.
    #[serde(default)]
    pub limits: Limits,
    /// How long a typical Job takes, in seconds: the catalog's figure, never
    /// a measured one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typical_latency_secs: Option<f32>,
    /// What its output may be used for. `None` if nobody has checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_rights: Option<OutputRights>,
    /// What its Provider's terms allow. `None` if nobody has checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_terms: Option<UsageTerms>,
    /// For one that isn't on this machine, what becomes of media it is sent:
    /// how long its Provider keeps it, and who else can open it. The user is
    /// told before they agree to send any. `None` if nobody has checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_terms: Option<String>,
    /// Whether it takes a Node's seed.
    #[serde(default)]
    pub takes_seed: bool,
    /// Whether the same request, seed included, gives the same output.
    #[serde(default)]
    pub reproducible: bool,
    /// When it goes away, if its Provider has said so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retirement: Option<Retirement>,
    /// For one that runs on this machine, the devices it can run on, any one
    /// of which will do. Empty if it runs on any machine.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceNeed>,
    /// For one that embeds faces, how alike those of one person are to it.
    /// `None` if nobody has said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_person: Option<SamePerson>,
}

/// What the output of a Model may be used for, by the Model's own licence
/// (ADR-0023).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutputRights {
    /// Anything, paid work included.
    Commercial,
    /// Nothing that earns money.
    NonCommercial,
}

/// What a Provider's terms allow of an Endpoint (ADR-0027).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UsageTerms {
    /// Commercial use.
    Commercial,
    /// Commercial use with exceptions, which `note` tells the user.
    Restricted { note: String },
    /// No commercial use.
    NonCommercial,
}

/// The end of an Endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Retirement {
    /// The first day it takes no more Jobs.
    pub on: Date,
    /// The Endpoint to use instead, if there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement: Option<EndpointId>,
}

/// What an Endpoint would make of a Node's wishes, and for how much.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quote {
    /// What it would be asked for.
    pub fitted: Fitted,
    /// How large and long what it makes is.
    pub made: Extent,
    /// What it would bill for that.
    pub cost: Estimate,
}

impl EndpointDescriptor {
    /// A cloud Endpoint that costs nothing, has no limits and promises
    /// nothing: what a descriptor says is what it changes of this one.
    pub fn new(
        id: &str,
        provider: &str,
        model: &str,
        model_hash: &str,
        capabilities: &[Capability],
    ) -> EndpointDescriptor {
        EndpointDescriptor {
            id: EndpointId(id.to_owned()),
            provider: ProviderId(provider.to_owned()),
            model: ModelId(model.to_owned()),
            model_hash: model_hash.to_owned(),
            capabilities: capabilities.to_vec(),
            local: false,
            est_cost_usd: 0.0,
            quality: 0.0,
            price: None,
            limits: Limits::default(),
            typical_latency_secs: None,
            output_rights: None,
            usage_terms: None,
            media_terms: None,
            takes_seed: false,
            reproducible: false,
            retirement: None,
            devices: Vec::new(),
            same_person: None,
        }
    }

    /// Whether this Endpoint fulfils `capability`.
    pub fn offers(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability)
    }

    /// Fits `wishes` to this Endpoint's limits and prices the result, or
    /// says which limit rules it out. It looks at nothing else, so Routing
    /// can ask it of every candidate.
    pub fn quote(&self, wishes: &Wishes) -> Result<Quote, LimitUnmet> {
        let mut fitted = self.limits.fit(wishes)?;
        let speech = &self.limits.speech;
        if let Some(wished) = &wishes.speech {
            fitted.voice = speech.fit(&self.provider, wished)?;
        }
        if let Some(length) = wishes.source.text_length {
            speech.take_text(length)?;
        }
        let mut made = wishes.made(&fitted);
        if wishes.any_duration {
            // The Model decides, so it may be its longest.
            made.duration = self.limits.durations.longest();
        }
        let any_length = self.price.as_ref().and_then(|price| price.any_length);
        let cost = match (&self.price, any_length) {
            (Some(price), Some(usd)) if wishes.any_duration => Estimate {
                usd,
                minimum: price.in_doubt.is_some(),
            },
            _ => self.estimate(&made, fitted.resolution),
        };
        Ok(Quote { fitted, made, cost })
    }

    /// What a Job of it that makes `made` costs, at `resolution` if it offers
    /// several.
    pub fn estimate(&self, made: &Extent, resolution: Option<crate::Resolution>) -> Estimate {
        let typical = || Estimate::exactly(Usd::from_f32(self.est_cost_usd));
        (self.price.as_ref()).map_or_else(typical, |price| price.estimate(made, resolution))
    }
}

/// A boxed future, so [`Provider`] stays object-safe while its calls are
/// async (ADR-0019). The Job layer polls it on its tokio runtime, so an
/// adapter may use tokio's timers and blocking pool.
pub type ProviderFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Why a Provider could not take, or report on, a Job. A Job that ran and
/// failed is [`JobStatus::Failed`] instead.
///
/// From a submission, every variant but [`ProviderError::Unanswered`] says
/// that the Provider made no Job, so nothing was billed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// The Endpoint isn't one this Provider serves, such as one it retired.
    #[error("this Provider has no Endpoint {endpoint}")]
    UnknownEndpoint { endpoint: EndpointId },
    /// The Endpoint can't fulfil this request.
    #[error("the Endpoint cannot take this request: {reason}")]
    Unsupported { reason: String },
    /// This Provider knows no such Job, and can't find it from its handle.
    #[error("this Provider has no Job {job}")]
    UnknownJob { job: JobId },
    /// The Provider said no, or couldn't be reached at all. From a poll it
    /// says nothing about the Job, which may still be running.
    #[error("{0}")]
    Failed(JobFailure),
    /// The Job was cancelled before the Provider took it.
    #[error("it was cancelled before it was submitted")]
    Cancelled,
    /// The submission was sent and its answer was lost, so the Provider may
    /// be running the Job, and billing it.
    #[error("the answer to the submission was lost: {reason}")]
    Unanswered { reason: String },
}

impl ProviderError {
    /// What went wrong, if a [`FailureKind`] fits. A lost answer has none: to
    /// call it unavailable would invite another submission, and a second bill.
    pub fn kind(&self) -> Option<FailureKind> {
        match self {
            ProviderError::Unsupported { .. } => Some(FailureKind::InvalidRequest),
            ProviderError::Failed(failure) => failure.kind,
            ProviderError::UnknownEndpoint { .. } => Some(FailureKind::Unavailable),
            ProviderError::UnknownJob { .. }
            | ProviderError::Cancelled
            | ProviderError::Unanswered { .. } => None,
        }
    }
}

/// Anything that executes Jobs: a cloud API, a Remote Worker or the local
/// machine. Every adapter lives in `studio-ml` (ADR-0004). Its calls are
/// async: core's Job layer drives them on its tokio runtime (ADR-0019).
pub trait Provider: Send + Sync {
    /// This Provider's id, which its Endpoints name as their Provider.
    fn id(&self) -> ProviderId;
    /// The Endpoints this Provider serves, with the prices and retirements
    /// that are last known.
    fn endpoints(&self) -> Vec<EndpointDescriptor>;
    /// Whether it is time to [`Provider::refresh`]. It is quick, and never so
    /// for one whose prices don't change under a release.
    fn is_refresh_due(&self) -> bool {
        false
    }
    /// Asks the Provider what its Endpoints cost now and which of them it
    /// retires, and says whether that is news. [`Provider::endpoints`] says it
    /// from then on. If the Provider doesn't answer, nothing changes.
    fn refresh(&self) -> ProviderFuture<'_, bool> {
        Box::pin(async { false })
    }
    /// Whether another instance of this Provider, such as after a restart,
    /// can carry on with a Job from its handle alone. One that runs its Jobs
    /// in this process can't: there, its handles name an
    /// [`ProviderError::UnknownJob`].
    fn can_resume(&self) -> bool;
    /// What looks after the clones in the user's account with it. `None` if it
    /// keeps none, and then none of its Endpoints clones voices.
    fn cloner(&self) -> Option<&dyn VoiceCloner> {
        None
    }
    /// Ready-made voices the Provider offers and their preview samples. `None`
    /// if it offers none.
    fn voice_directory(&self) -> Option<&dyn VoiceDirectory> {
        None
    }
    /// How many Jobs it runs at once for an account of its smallest kind that
    /// can pay, which the engine keeps to unless the user says otherwise.
    /// `None` if it has no such limit.
    fn jobs_at_once(&self) -> Option<u32> {
        None
    }
    /// Starts a Job for `request` on `endpoint`, one of this Provider's,
    /// working from the inputs in `workspace`.
    fn submit<'a>(
        &'a self,
        endpoint: &'a EndpointDescriptor,
        request: &'a JobRequest,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobHandle, ProviderError>>;
    /// Reports where a submitted Job is at. Output files are put in
    /// `workspace`: the one it was submitted with or, for a resumed Job, a
    /// new one. Once it reports a terminal status, it reports the same one
    /// on every later poll.
    fn poll<'a>(
        &'a self,
        job: &'a JobHandle,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobStatus, ProviderError>>;
    /// Asks for a submitted Job to be stopped, as best the Provider can, and
    /// says whether it was. Either way, polls say how the Job ended.
    fn cancel<'a>(
        &'a self,
        job: &'a JobHandle,
    ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>>;
    /// Says that whoever submitted `job` is done with it, however it ended,
    /// and has its result if it wanted one. What this instance holds of it in
    /// memory is to go: that can be large, or identify a person. It is no
    /// [`Provider::cancel`]. One that can resume its Jobs still answers for
    /// this one from its handle.
    fn forget(&self, job: &JobHandle) {
        let _ = job;
    }
}

/// A Provider that runs Jobs on the user's own account with it, and so takes
/// a Provider Key (ADR-0034).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyedProvider {
    /// The id its adapter answers to.
    pub id: ProviderId,
    /// Its name, to show.
    pub name: String,
    /// The environment variable a headless engine reads its key from.
    pub key_variable: String,
}

/// Every Provider the composition root injected, and their Endpoints.
#[derive(Clone, Default)]
pub struct ProviderRegistry {
    providers: Vec<Arc<dyn Provider>>,
    /// Replaced whole, so that whoever goes by them has them all of one time.
    endpoints: Arc<RwLock<Arc<[EndpointDescriptor]>>>,
    keyed: Vec<KeyedProvider>,
}

impl ProviderRegistry {
    /// The registry of `providers`, with their Endpoints as they are now. None
    /// is ever added, and only what one costs and when it retires changes.
    pub fn new(providers: Vec<Arc<dyn Provider>>) -> ProviderRegistry {
        let endpoints = providers.iter().flat_map(|p| p.endpoints()).collect();
        ProviderRegistry {
            providers,
            endpoints: Arc::new(RwLock::new(endpoints)),
            keyed: Vec::new(),
        }
    }

    /// Takes over what the Endpoints of `provider` cost now and when they
    /// retire. Whatever else it says of them is not for it to change.
    pub(crate) fn take_terms_of(&self, provider: &dyn Provider) {
        let (id, news) = (provider.id(), provider.endpoints());
        let mut endpoints = self
            .endpoints
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let updated = endpoints.iter().cloned().map(|mut endpoint| {
            let new = news.iter().find(|new| new.id == endpoint.id);
            if let Some(new) = new.filter(|_| endpoint.provider == id) {
                endpoint.est_cost_usd = new.est_cost_usd;
                endpoint.price = new.price.clone();
                endpoint.retirement = new.retirement.clone();
            }
            endpoint
        });
        *endpoints = updated.collect();
    }

    /// The same registry, with `keyed` as the Providers that take a key. One
    /// may be listed before this build has its adapter.
    pub fn with_keyed(mut self, keyed: Vec<KeyedProvider>) -> ProviderRegistry {
        self.keyed = keyed;
        self
    }

    /// Every Endpoint of every Provider, in registration order, as they are
    /// known now.
    pub fn endpoints(&self) -> Arc<[EndpointDescriptor]> {
        self.endpoints
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Every registered Provider, for the Job layer to submit to.
    pub fn providers(&self) -> &[Arc<dyn Provider>] {
        &self.providers
    }

    /// The Providers that take a Provider Key.
    pub fn keyed(&self) -> &[KeyedProvider] {
        &self.keyed
    }

    /// The Provider `id`, if it is here.
    pub(crate) fn provider(&self, id: &ProviderId) -> Option<Arc<dyn Provider>> {
        let mut providers = self.providers.iter();
        providers.find(|provider| provider.id() == *id).cloned()
    }
}

impl fmt::Debug for ProviderRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderRegistry")
            .field("endpoints", &self.endpoints())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fitting::{Durations, ResolutionChoice};
    use crate::model::{Format, Resolution};
    use crate::pricing::{PriceUnit, ResolutionPrice};
    use crate::time::Rational;

    fn usd(written: &str) -> Usd {
        written.parse().unwrap()
    }

    /// An Endpoint that makes 5 or 10 seconds at 720p for $0.10 a second, or
    /// at 1080p for $0.20.
    fn metered() -> EndpointDescriptor {
        let resolution = |short| Resolution::new(short).unwrap();
        EndpointDescriptor {
            price: Some(Price {
                by_resolution: vec![ResolutionPrice {
                    resolution: resolution(1080),
                    amount: usd("0.20"),
                }],
                ..Price::new(
                    usd("0.10"),
                    PriceUnit::OutputSecond,
                    Date::new(2026, 12, 23).unwrap(),
                )
            }),
            limits: Limits {
                resolutions: vec![resolution(720), resolution(1080)],
                durations: Durations::OneOf(vec![Rational::whole(5), Rational::whole(10)]),
                ..Limits::default()
            },
            est_cost_usd: 0.5,
            ..EndpointDescriptor::new("metered", "test", "m", "1", &[Capability::TextToVideo])
        }
    }

    fn wishes(resolution: ResolutionChoice, seconds: i64) -> Wishes {
        Wishes {
            frame_size: Some(Format::new(1080, 1920).unwrap()),
            resolution,
            duration: Some(Rational::whole(seconds)),
            ..Wishes::default()
        }
    }

    #[test]
    fn a_quote_is_for_what_will_be_billed_not_for_what_was_asked() {
        let quote = |resolution, seconds| {
            let quote = metered().quote(&wishes(resolution, seconds)).unwrap();
            (quote.made, quote.cost)
        };
        let made = |width, height, seconds| Extent {
            frame_size: Some(Format::new(width, height).unwrap()),
            duration: Some(Rational::whole(seconds)),
            ..Extent::default()
        };
        let hd = ResolutionChoice::Named(Resolution::new(720).unwrap());

        assert_eq!(
            quote(ResolutionChoice::Auto, 6),
            (made(1080, 1920, 10), Estimate::exactly(usd("2.00")))
        );
        assert_eq!(
            quote(hd, 4),
            (made(720, 1280, 5), Estimate::exactly(usd("0.50")))
        );
        assert!(metered().quote(&wishes(hd, 11)).is_err());
    }

    #[test]
    fn a_length_left_to_the_model_costs_its_own_price_or_as_much_as_the_longest() {
        let left_open = Wishes {
            any_duration: true,
            ..Wishes::default()
        };
        let limitless = EndpointDescriptor {
            limits: Limits::default(),
            ..metered()
        };

        let mut flat = metered();
        flat.price.as_mut().unwrap().any_length = Some(usd("0.07"));

        let quote = metered().quote(&left_open).unwrap();
        let unbounded = limitless.quote(&left_open).unwrap();
        let flat = flat.quote(&left_open).unwrap();

        assert_eq!(quote.fitted.duration, None, "nothing is asked for");
        assert_eq!(quote.made.duration, Some(Rational::whole(10)));
        assert_eq!(quote.cost, Estimate::exactly(usd("1.00")));
        assert!(unbounded.cost.minimum);
        assert_eq!(flat.cost, Estimate::exactly(usd("0.07")));

        let mut in_doubt = metered();
        let price = in_doubt.price.as_mut().unwrap();
        (price.any_length, price.in_doubt) = (Some(usd("0.07")), Some(usd("9")));
        assert!(in_doubt.quote(&left_open).unwrap().cost.minimum);
    }

    #[test]
    fn an_endpoint_without_a_price_costs_its_typical_job() {
        let flat = EndpointDescriptor {
            price: None,
            ..metered()
        };

        let quote = flat.quote(&wishes(ResolutionChoice::Auto, 6)).unwrap();

        assert_eq!(quote.cost, Estimate::exactly(usd("0.50")));
    }

    #[test]
    fn a_descriptor_is_data_that_says_only_what_it_must() {
        let descriptor: EndpointDescriptor = serde_json::from_str(
            r#"{
                "id": "fal/a-model",
                "provider": "fal",
                "model": "a-model",
                "model_hash": "1",
                "capabilities": ["text_to_image"],
                "local": false,
                "est_cost_usd": 0.0,
                "quality": 0.0
            }"#,
        )
        .unwrap();

        let plain = EndpointDescriptor::new(
            "fal/a-model",
            "fal",
            "a-model",
            "1",
            &[Capability::TextToImage],
        );
        assert_eq!(descriptor, plain);

        let full = EndpointDescriptor {
            typical_latency_secs: Some(40.0),
            output_rights: Some(OutputRights::Commercial),
            usage_terms: Some(UsageTerms::Restricted {
                note: "No film or TV".to_owned(),
            }),
            takes_seed: true,
            retirement: Some(Retirement {
                on: Date::new(2027, 1, 4).unwrap(),
                replacement: Some(plain.id),
            }),
            ..metered()
        };
        let wire = serde_json::to_string(&full).unwrap();
        assert_eq!(
            serde_json::from_str::<EndpointDescriptor>(&wire).unwrap(),
            full
        );
    }
}
