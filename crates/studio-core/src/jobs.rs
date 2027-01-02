//! Jobs: the Provider-neutral request each Capability takes (ADR-0019),
//! and what a Provider says about a Job it runs. Features build requests and
//! every adapter in `studio-ml` consumes them.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::camera::CameraPath;
use crate::cloning::MadeClone;
use crate::control::ControlMap;
use crate::exec::{MediaRef, Value};
use crate::faces::FaceLandmarks;
use crate::image_to_3d::{SideView, ThreeDKind, ThreeDWish};
use crate::media::{MediaReader, MediaWriter};
use crate::model::{EditRate, Format, Resolution};
use crate::preview::PreviewSink;
use crate::providers::Capability;
use crate::time::Rational;
use crate::words::Word;

/// One serde variant per Capability. Adding a Capability adds a variant.
///
/// The frame size a request gives is the one its picture must have. Compile
/// has already fitted it to the Endpoint: it is in one of the shapes the
/// Endpoint makes ([`Limits::aspect_of`] says which), and its shorter side is
/// the `resolution`, which is there if the Endpoint offers several.
///
/// [`Limits::aspect_of`]: crate::Limits::aspect_of
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "capability", rename_all = "snake_case")]
pub enum JobRequest {
    /// Video from a text prompt. The frame size follows the project's primary
    /// Format and the rate is its Edit Rate, which compile resolves into the
    /// Node's params; they refine ADR-0019's shape additively.
    TextToVideo {
        prompt: String,
        /// Seconds.
        duration: Rational,
        frame_size: Format,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolution: Option<Resolution>,
        rate: EditRate,
        /// How the camera is to move, as the Shot's author set it. An adapter
        /// turns it into what its Endpoint takes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        camera: Option<CameraPath>,
        /// Who is to be recognisable. An adapter ties each name to its images
        /// in the terms of its Endpoint.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        characters: Vec<CharacterImages>,
        /// What steers the layout, at most one map of each kind.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        controls: Vec<ControlMap>,
        /// Sound that drives the video from the start, as long as `duration`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio: Option<MediaRef>,
        seed: u64,
    },
    /// A still from a text prompt.
    TextToImage {
        prompt: String,
        frame_size: Format,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolution: Option<Resolution>,
        /// Who is to be recognisable. An adapter ties each name to its images
        /// in the terms of its Endpoint.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        characters: Vec<CharacterImages>,
        /// What steers the layout, at most one map of each kind.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        controls: Vec<ControlMap>,
        seed: u64,
    },
    /// Video that starts on a still and goes on as a text prompt says.
    ImageToVideo {
        /// The still, by reference. The Provider reads it from the Job's
        /// [`JobWorkspace::inputs`].
        first_image: MediaRef,
        prompt: String,
        /// Seconds.
        duration: Rational,
        frame_size: Format,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolution: Option<Resolution>,
        rate: EditRate,
        /// How the camera is to move, as the Shot's author set it. An adapter
        /// turns it into what its Endpoint takes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        camera: Option<CameraPath>,
        /// Who is to be recognisable. An adapter ties each name to its images
        /// in the terms of its Endpoint.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        characters: Vec<CharacterImages>,
        /// What steers the layout, at most one map of each kind.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        controls: Vec<ControlMap>,
        /// Sound that drives the video from the start, as long as `duration`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio: Option<MediaRef>,
        seed: u64,
    },
    /// A sound effect from a text prompt.
    TextToSoundEffect {
        prompt: String,
        /// Seconds. Without them the Model decides, by the prompt.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration: Option<Rational>,
        seed: u64,
    },
    /// Music from a text prompt.
    TextToMusic {
        prompt: String,
        /// Seconds. Without them the Model decides, by the prompt.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration: Option<Rational>,
        /// Whether nobody may sing in it. Otherwise that is up to the prompt.
        instrumental: bool,
        seed: u64,
    },
    /// The effects and ambience that go with `video`, as a sound that is as
    /// long. The one output is that sound alone.
    VideoToAudio {
        /// By reference, as every input is.
        video: MediaRef,
        /// What is to be heard. Without it the Model goes by the picture.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
        seed: u64,
    },
    /// `video` again, as large and as long and at the same rate, with the lips
    /// of whoever is seen in it moving to `audio`.
    LipSync {
        /// By reference, as every input is.
        video: MediaRef,
        /// What is to be seen said, which is as long as the video.
        audio: MediaRef,
        seed: u64,
    },
    /// Whoever is seen in `image` saying what is heard in `audio`, as a video in
    /// the shape of the one and as long as the other, with the sound in it.
    TalkingVideo {
        /// By reference, as every input is.
        image: MediaRef,
        audio: MediaRef,
        /// What else is to be seen. Without it the Model goes by the sound.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
        seed: u64,
    },
    /// The thing that images show, as 3D media with its textures. The one
    /// output is of the `kind` asked for.
    #[serde(rename = "image_to_3d")]
    ImageTo3D {
        /// By reference, as every input is.
        front: MediaRef,
        /// The same thing from other sides, each at most once.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sides: Vec<SideImage>,
        kind: ThreeDKind,
        /// Whether its materials have to be physically based.
        pbr_materials: bool,
        seed: u64,
    },
    /// `text` said aloud, word for word, in one Voice. After the sound comes
    /// a [`JobOutput::Words`], if the Endpoint gives any.
    TextToSpeech {
        /// As its author wrote it, with whatever the Model reads into it.
        text: String,
        voice: VoiceSource,
        /// A tag such as `en`. Without one the Model tells by the text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language: Option<String>,
        seed: u64,
    },
    /// A voice of the Provider's own, made from sounds of somebody speaking,
    /// that the user's account with it then has. The one output is a
    /// [`JobOutput::Clone`]. No Node asks for it.
    VoiceClone {
        /// What the Provider is to call it.
        name: String,
        /// The sounds, by reference.
        references: Vec<MediaRef>,
    },
    /// When each word of `text` is said in `audio`, which the Node passes on.
    /// The one output is a [`JobOutput::Words`].
    Alignment {
        /// By reference, as every input is.
        audio: MediaRef,
        /// What is said in it, word for word.
        text: String,
    },
    /// The depth Control Map of `media`: media of the same kind and size, in
    /// greys that are brighter the nearer what they stand for is. Depth is
    /// relative. The nearest of the whole input is white and the farthest is
    /// black, so greys of two maps can't be compared.
    DepthEstimation {
        /// By reference, as every input is.
        media: MediaRef,
    },
    /// Where the faces are in each Frame of `media`, an image or a video. The
    /// one output is a [`Value::Faces`].
    FaceDetection {
        /// By reference, as every input is.
        media: MediaRef,
    },
    /// What tells the face in `crop` from others. The one output is a
    /// [`Value::FaceEmbedding`].
    ///
    /// Each Model wants the face turned and scaled in its own way, so the crop
    /// can be cut as roughly as the asker likes: the landmarks say how the
    /// face sits in it.
    FaceEmbedding {
        /// An image with the face, by reference.
        crop: MediaRef,
        /// Where the face is in the crop, such as [`JobRequest::FaceDetection`]
        /// finds it.
        landmarks: FaceLandmarks,
    },
    /// How the people in each Frame of `media`, an image or a video, hold
    /// themselves. The one output is a [`Value::PoseTrack`].
    PoseEstimation {
        /// By reference, as every input is.
        media: MediaRef,
    },
}

/// A Character as a request shows it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct CharacterImages {
    /// What the prompt calls it.
    pub name: String,
    /// The images that show it, by reference. The first is the main view.
    pub images: Vec<MediaRef>,
}

/// What a thing looks like from one side.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct SideImage {
    pub view: SideView,
    /// By reference.
    pub image: MediaRef,
}

/// What a request says of the Voice to speak in.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VoiceSource {
    /// The voice that its Provider knows by this id.
    Id(String),
    /// Whoever speaks in these sounds, by reference. The first counts most.
    References(Vec<MediaRef>),
}

impl JobRequest {
    /// The Capability this request asks for.
    pub fn capability(&self) -> Capability {
        match self {
            JobRequest::TextToVideo { .. } => Capability::TextToVideo,
            JobRequest::TextToImage { .. } => Capability::TextToImage,
            JobRequest::ImageToVideo { .. } => Capability::ImageToVideo,
            JobRequest::TextToSoundEffect { .. } => Capability::TextToSoundEffect,
            JobRequest::TextToMusic { .. } => Capability::TextToMusic,
            JobRequest::VideoToAudio { .. } => Capability::VideoToAudio,
            JobRequest::LipSync { .. } => Capability::LipSync,
            JobRequest::TalkingVideo { .. } => Capability::TalkingVideo,
            JobRequest::ImageTo3D { .. } => Capability::ImageTo3D,
            JobRequest::TextToSpeech { .. } => Capability::TextToSpeech,
            JobRequest::VoiceClone { .. } => Capability::VoiceClone,
            JobRequest::Alignment { .. } => Capability::Alignment,
            JobRequest::DepthEstimation { .. } => Capability::DepthEstimation,
            JobRequest::FaceDetection { .. } => Capability::FaceDetection,
            JobRequest::FaceEmbedding { .. } => Capability::FaceEmbedding,
            JobRequest::PoseEstimation { .. } => Capability::PoseEstimation,
        }
    }

    /// The Characters this request shows, in order.
    pub fn characters(&self) -> &[CharacterImages] {
        match self {
            JobRequest::TextToVideo { characters, .. }
            | JobRequest::TextToImage { characters, .. }
            | JobRequest::ImageToVideo { characters, .. } => characters,
            JobRequest::TextToSoundEffect { .. }
            | JobRequest::TextToMusic { .. }
            | JobRequest::VideoToAudio { .. }
            | JobRequest::LipSync { .. }
            | JobRequest::TalkingVideo { .. }
            | JobRequest::ImageTo3D { .. }
            | JobRequest::TextToSpeech { .. }
            | JobRequest::VoiceClone { .. }
            | JobRequest::Alignment { .. }
            | JobRequest::DepthEstimation { .. }
            | JobRequest::FaceDetection { .. }
            | JobRequest::FaceEmbedding { .. }
            | JobRequest::PoseEstimation { .. } => &[],
        }
    }

    /// The Control Maps that steer this request.
    pub fn controls(&self) -> &[ControlMap] {
        match self {
            JobRequest::TextToVideo { controls, .. }
            | JobRequest::TextToImage { controls, .. }
            | JobRequest::ImageToVideo { controls, .. } => controls,
            JobRequest::TextToSoundEffect { .. }
            | JobRequest::TextToMusic { .. }
            | JobRequest::VideoToAudio { .. }
            | JobRequest::LipSync { .. }
            | JobRequest::TalkingVideo { .. }
            | JobRequest::ImageTo3D { .. }
            | JobRequest::TextToSpeech { .. }
            | JobRequest::VoiceClone { .. }
            | JobRequest::Alignment { .. }
            | JobRequest::DepthEstimation { .. }
            | JobRequest::FaceDetection { .. }
            | JobRequest::FaceEmbedding { .. }
            | JobRequest::PoseEstimation { .. } => &[],
        }
    }

    /// The driving sound on a video-making request, if any.
    pub fn driving_audio(&self) -> Option<&MediaRef> {
        match self {
            JobRequest::TextToVideo { audio, .. } | JobRequest::ImageToVideo { audio, .. } => {
                audio.as_ref()
            }
            _ => None,
        }
    }

    /// The media this request works from, by reference. The Job layer puts
    /// each in the Job's [`JobWorkspace`] as a [`JobInput`], in this order: a
    /// first image, then the images of each Character, then the Control Maps,
    /// and then any driving sound. A picture comes before its sound, and the front
    /// of a thing before its sides. Speech and cloning work from the sounds of
    /// their Voice.
    pub fn inputs(&self) -> Vec<&MediaRef> {
        let first = match self {
            JobRequest::ImageToVideo { first_image, .. } => Some(first_image),
            _ => None,
        };
        let audio = self.driving_audio();
        match self {
            JobRequest::TextToSoundEffect { .. } | JobRequest::TextToMusic { .. } => Vec::new(),
            JobRequest::VideoToAudio { video, .. } => vec![video],
            JobRequest::LipSync { video, audio, .. } => vec![video, audio],
            JobRequest::TalkingVideo { image, audio, .. } => vec![image, audio],
            JobRequest::ImageTo3D { front, sides, .. } => {
                let sides = sides.iter().map(|side| &side.image);
                [front].into_iter().chain(sides).collect()
            }
            JobRequest::TextToSpeech { voice, .. } => match voice {
                VoiceSource::Id(_) => Vec::new(),
                VoiceSource::References(sounds) => sounds.iter().collect(),
            },
            JobRequest::VoiceClone { references, .. } => references.iter().collect(),
            JobRequest::TextToVideo { .. }
            | JobRequest::TextToImage { .. }
            | JobRequest::ImageToVideo { .. } => {
                let shown = self.characters().iter();
                let shown = shown.flat_map(|character| &character.images);
                let maps = self.controls().iter().map(|control| &control.media);
                first
                    .into_iter()
                    .chain(shown)
                    .chain(maps)
                    .chain(audio)
                    .collect()
            }
            JobRequest::DepthEstimation { media }
            | JobRequest::FaceDetection { media }
            | JobRequest::PoseEstimation { media } => vec![media],
            JobRequest::FaceEmbedding { crop, .. } => vec![crop],
            JobRequest::Alignment { audio, .. } => vec![audio],
        }
    }

    /// The input that its Node puts out as it is, before what the Job makes.
    pub fn passed_on(&self) -> Option<&MediaRef> {
        match self {
            JobRequest::Alignment { audio, .. } => Some(audio),
            _ => None,
        }
    }

    /// What it asks of an Endpoint in 3D, if anything.
    pub fn three_d(&self) -> Option<ThreeDWish> {
        let JobRequest::ImageTo3D {
            sides,
            kind,
            pbr_materials,
            ..
        } = self
        else {
            return None;
        };
        Some(ThreeDWish {
            kind: *kind,
            views: sides.iter().map(|side| side.view).collect(),
            pbr_materials: *pbr_materials,
        })
    }

    /// Whether the Job makes a clone, which belongs to the account of whoever
    /// asked: two such Jobs never make the same.
    pub fn makes_clone(&self) -> bool {
        matches!(self, JobRequest::VoiceClone { .. })
    }
}

/// A Job's id, as the Provider that runs it assigned it.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct JobId(pub String);

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// What a Provider answers a submission with, and all it needs to poll or
/// cancel the Job later, even in another engine session. It is plain data to
/// be stored, so it never holds a Provider Key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobHandle {
    /// The Job's id, which clients see.
    pub id: JobId,
    /// What else the Provider needs to find the Job again. Only the Provider
    /// that made it reads it.
    state: serde_json::Value,
}

impl JobHandle {
    /// The handle of the Job `id`, with the Provider's own `state`: plain
    /// data, such as the URLs to poll. Panics if it can't be written as JSON.
    pub fn new(id: JobId, state: impl Serialize) -> JobHandle {
        JobHandle {
            id,
            state: serde_json::to_value(state).expect("a handle's state is plain data"),
        }
    }

    /// The Provider's `state`, if it is a `T`.
    pub fn state<T: DeserializeOwned>(&self) -> Option<T> {
        T::deserialize(&self.state).ok()
    }
}

/// What a Job is doing. Not every Job goes through every phase, and only
/// [`JobPhase::Saving`] has a fixed place: it is the last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobPhase {
    /// Waiting for one of the Jobs its Provider runs at once to finish.
    WaitingForSlot,
    /// Waiting for its turn on the GPU or the CPU of this machine.
    WaitingForDevice,
    /// Downloading the Model's weights.
    DownloadingWeights,
    /// Sending its inputs to the Provider.
    Uploading,
    /// In the Provider's own queue.
    Queued,
    /// The Model is at work.
    Running,
    /// Fetching or writing its outputs.
    Saving,
}

/// What a Job's failure says about where else, or whether at all, the same
/// request could work. A failure that fits none of these has no kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    /// The Endpoint is down, gone or can't be reached.
    Unavailable,
    /// The Provider has too much to do and said "not now".
    Overloaded,
    /// The Provider won't make this content.
    RefusedContent,
    /// The request, or one of its inputs, isn't one the Endpoint takes.
    InvalidRequest,
    /// The Provider Key is missing or was rejected.
    BadKey,
    /// The Provider account can't pay for the Job.
    NoCredit,
    /// The Job finished, but the Provider no longer has its output.
    Expired,
    /// The Model doesn't fit in the device's memory.
    OutOfMemory,
    /// The Model's weights are not on this machine, and the Job could not
    /// download them or may not. Another Endpoint is no answer to that
    /// without asking: it could take the user's media elsewhere.
    NotDownloaded,
}

impl FailureKind {
    /// Every kind.
    pub const ALL: [FailureKind; 9] = [
        FailureKind::Unavailable,
        FailureKind::Overloaded,
        FailureKind::RefusedContent,
        FailureKind::InvalidRequest,
        FailureKind::BadKey,
        FailureKind::NoCredit,
        FailureKind::Expired,
        FailureKind::OutOfMemory,
        FailureKind::NotDownloaded,
    ];
}

impl fmt::Display for FailureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            FailureKind::Unavailable => "the Endpoint is unavailable",
            FailureKind::Overloaded => "the Provider is overloaded",
            FailureKind::RefusedContent => "the Provider refused the content",
            FailureKind::InvalidRequest => "the request is invalid",
            FailureKind::BadKey => "the Provider Key was not accepted",
            FailureKind::NoCredit => "the Provider account has no credit",
            FailureKind::Expired => "the output has expired",
            FailureKind::OutOfMemory => "the device ran out of memory",
            FailureKind::NotDownloaded => "the Model is not downloaded",
        })
    }
}

/// Why a Job has no result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobFailure {
    /// What went wrong, for the engine to act on. `None` if no kind fits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<FailureKind>,
    /// What the Provider said, for people to read. It never holds a key.
    pub reason: String,
}

impl JobFailure {
    /// A failure of `kind`, for `reason`.
    pub fn new(kind: FailureKind, reason: impl Into<String>) -> JobFailure {
        JobFailure {
            kind: Some(kind),
            reason: reason.into(),
        }
    }

    /// A failure no [`FailureKind`] fits, for `reason`.
    pub fn other(reason: impl Into<String>) -> JobFailure {
        JobFailure {
            kind: None,
            reason: reason.into(),
        }
    }
}

impl fmt::Display for JobFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(kind) = self.kind {
            write!(f, "{kind}: ")?;
        }
        f.write_str(&self.reason)
    }
}

/// One thing a Job made.
#[derive(Debug, Clone, PartialEq)]
pub enum JobOutput {
    /// Media: a file in the Job's [`JobWorkspace`], for the Job layer to
    /// ingest byte-exact as an Asset (ADR-0015).
    File(PathBuf),
    /// What an analysis found, by value. Never [`Value::Media`]: media is a
    /// file. Nor [`Value::Words`], which nobody has checked yet.
    Value(Value),
    /// When each word is said in the sound before it, as the Provider says.
    /// The Job layer holds it against that sound.
    Words(Vec<Word>),
    /// The voice that a [`JobRequest::VoiceClone`] came to. The project keeps
    /// it, and no cache does.
    Clone(MadeClone),
}

/// Where a Job is at, as its Provider reports it on a poll.
#[derive(Debug, Clone, PartialEq)]
pub enum JobStatus {
    /// Still running, `progress` of the way through, from 0 to 1.
    Running { progress: f32 },
    /// Finished, with these outputs in the order its Capability gives them.
    Succeeded { outputs: Vec<JobOutput> },
    /// Finished without a result.
    Failed(JobFailure),
    /// Stopped before it had a result, because it was cancelled.
    Cancelled,
}

impl JobStatus {
    /// Whether the Job has finished, one way or the other. A finished Job
    /// stays finished: polling it again reports the same status.
    pub fn is_terminal(&self) -> bool {
        !matches!(self, JobStatus::Running { .. })
    }
}

/// What came of asking a Provider to cancel a Job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOutcome {
    /// The Provider confirmed that it stopped: polls now report
    /// [`JobStatus::Cancelled`].
    Honoured,
    /// It did not confirm it: it can't cancel, was too late, or only took
    /// note. The Job may still finish and be billed, and polls say how it
    /// ends.
    NotHonoured,
}

/// Whether anybody still wants a Job. Its clones all share one signal, which
/// is set once and for good.
#[derive(Debug, Clone, Default)]
pub struct CancelSignal(Arc<AtomicBool>);

impl CancelSignal {
    /// Says that nobody wants the Job any more.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// Whether nobody wants the Job any more.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Where a Provider reports what it learns about a Job while it runs, beside
/// the statuses its polls answer with: the phase it is in, and what it cost.
pub trait PhaseSink: Send + Sync {
    /// The Job is in `phase` from now on. Entering the same one again says
    /// nothing new.
    fn enter(&self, phase: JobPhase);

    /// The Provider charged `usd` US dollars for the Job, all told, whether it
    /// succeeds or not. Nothing is a charge too: `0.0` says that the Job was
    /// free. Without a report, the Job counts as what it was estimated to
    /// cost.
    ///
    /// Report it before the poll that says how the Job ended returns, and
    /// just as the Provider gave it. The last usable report stands: one that
    /// is negative, no number or absurdly high is ignored.
    fn charged(&self, usd: f64) {
        let _ = usd;
    }

    /// The Provider said "not now", and to ask again in `wait`, such as in a
    /// `Retry-After` header. Report it before the submission or poll returns
    /// its [`FailureKind::Overloaded`]. It is believed up to a minute.
    fn asked_to_wait(&self, wait: Duration) {
        let _ = wait;
    }
}

/// Media a Job works from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobInput {
    /// What it is, as the request names it: its content hash and its spec.
    pub media: MediaRef,
    /// Its bytes, to read and never to write: often the project's own copy.
    /// The name says nothing of the format, which the spec gives.
    pub file: PathBuf,
}

/// What the Job layer gives a Provider for one Job: the media it works
/// from, a folder of its own to put output files in, and the engine's
/// services an adapter may use.
#[derive(Clone)]
pub struct JobWorkspace {
    /// An existing folder that only this Job writes to.
    pub dir: PathBuf,
    /// The media the request refers to, as [`JobRequest::inputs`] lists it.
    /// None for a resumed Job, whose Provider was given it before.
    pub inputs: Vec<JobInput>,
    /// `studio-media`'s reader, to decode an input with.
    pub media_reader: Arc<dyn MediaReader>,
    /// `studio-media`'s writer, to encode an output with.
    pub media_writer: Arc<dyn MediaWriter>,
    /// Where the Job shows Frames of work in progress. Each one pushed is
    /// announced as its Node's Preview.
    pub previews: Arc<dyn PreviewSink>,
    /// Where the Provider reports the Job's phase, from its submission on,
    /// and what it cost.
    pub phases: Arc<dyn PhaseSink>,
    /// Set once nobody wants the Job any more. A submission still under way
    /// stops with [`ProviderError::Cancelled`] if the request was not sent
    /// yet: that says there is no Job, so once it was sent the answer is
    /// waited for. A Job this process runs stops at its next step. One that
    /// runs elsewhere needs [`Provider::cancel`], and if it finishes anyway a
    /// poll still fetches its output, whatever this says.
    ///
    /// [`Provider::cancel`]: crate::Provider::cancel
    /// [`ProviderError::Cancelled`]: crate::ProviderError::Cancelled
    pub cancel: CancelSignal,
}

impl fmt::Debug for JobWorkspace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JobWorkspace")
            .field("dir", &self.dir)
            .field("inputs", &self.inputs)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blobs::BlobHash;
    use crate::media::{ImageSpec, MediaSpec};
    use crate::positions::Point;

    #[test]
    fn a_text_to_video_request_carries_its_frame_size_and_rate() {
        let request = JobRequest::TextToVideo {
            audio: None,
            controls: Vec::new(),
            characters: Vec::new(),
            prompt: "A lighthouse at dusk".into(),
            duration: Rational::whole(4),
            frame_size: Format::new(1080, 1920).unwrap(),
            resolution: None,
            rate: EditRate::new(24, 1).unwrap(),
            camera: None,
            seed: 7,
        };

        let json = serde_json::to_value(&request).unwrap();

        assert_eq!(
            json,
            serde_json::json!({
                "capability": "text_to_video",
                "prompt": "A lighthouse at dusk",
                "duration": { "num": 4, "den": 1 },
                "frame_size": { "width": 1080, "height": 1920 },
                "rate": { "num": 24, "den": 1 },
                "seed": 7
            })
        );
        assert_eq!(serde_json::from_value::<JobRequest>(json).unwrap(), request);
    }

    #[test]
    fn a_resolution_is_the_pixels_along_the_shorter_side() {
        let request = JobRequest::TextToImage {
            controls: Vec::new(),
            characters: Vec::new(),
            prompt: "A lighthouse at dusk".into(),
            frame_size: Format::new(1080, 1920).unwrap(),
            resolution: Resolution::new(720),
            seed: 7,
        };

        let json = serde_json::to_value(&request).unwrap();

        assert_eq!(
            json,
            serde_json::json!({
                "capability": "text_to_image",
                "prompt": "A lighthouse at dusk",
                "frame_size": { "width": 1080, "height": 1920 },
                "resolution": 720,
                "seed": 7
            })
        );
        assert_eq!(serde_json::from_value::<JobRequest>(json).unwrap(), request);
        assert_eq!(Resolution::new(720).unwrap().to_string(), "720p");
        assert_eq!(Resolution::new(0), None);
    }

    #[test]
    fn a_sound_effect_may_be_as_long_as_the_model_likes() {
        let request = |duration| JobRequest::TextToSoundEffect {
            prompt: "A foghorn".into(),
            duration,
            seed: 7,
        };
        let half = Rational::new(1, 2).unwrap();

        for (request, json) in [
            (
                request(None),
                serde_json::json!({
                    "capability": "text_to_sound_effect",
                    "prompt": "A foghorn",
                    "seed": 7
                }),
            ),
            (
                request(Some(half)),
                serde_json::json!({
                    "capability": "text_to_sound_effect",
                    "prompt": "A foghorn",
                    "duration": { "num": 1, "den": 2 },
                    "seed": 7
                }),
            ),
        ] {
            assert_eq!(serde_json::to_value(&request).unwrap(), json);
            assert_eq!(serde_json::from_value::<JobRequest>(json).unwrap(), request);
        }
    }

    #[test]
    fn an_image_to_video_request_names_its_still_by_reference() {
        let still = MediaRef {
            blob: BlobHash::of(b"a still"),
            spec: MediaSpec::Image(ImageSpec {
                width: 2,
                height: 2,
                codec: "png".to_owned(),
            }),
        };
        let request = JobRequest::ImageToVideo {
            audio: None,
            controls: Vec::new(),
            characters: Vec::new(),
            first_image: still.clone(),
            prompt: "The lamp turns".into(),
            duration: Rational::whole(4),
            frame_size: Format::new(1080, 1920).unwrap(),
            resolution: None,
            rate: EditRate::new(24, 1).unwrap(),
            camera: None,
            seed: 7,
        };

        let json = serde_json::to_value(&request).unwrap();

        assert_eq!(
            json,
            serde_json::json!({
                "capability": "image_to_video",
                "first_image": {
                    "blob": BlobHash::of(b"a still").to_hex(),
                    "spec": { "kind": "image", "width": 2, "height": 2, "codec": "png" }
                },
                "prompt": "The lamp turns",
                "duration": { "num": 4, "den": 1 },
                "frame_size": { "width": 1080, "height": 1920 },
                "rate": { "num": 24, "den": 1 },
                "seed": 7
            })
        );
        assert_eq!(request.inputs(), [&still]);
        assert_eq!(serde_json::from_value::<JobRequest>(json).unwrap(), request);
    }

    #[test]
    fn a_depth_request_names_the_media_it_is_of() {
        let still = MediaRef {
            blob: BlobHash::of(b"a still"),
            spec: MediaSpec::Image(ImageSpec {
                width: 2,
                height: 2,
                codec: "png".to_owned(),
            }),
        };
        let request = JobRequest::DepthEstimation {
            media: still.clone(),
        };

        let json = serde_json::to_value(&request).unwrap();

        assert_eq!(
            json,
            serde_json::json!({
                "capability": "depth_estimation",
                "media": {
                    "blob": BlobHash::of(b"a still").to_hex(),
                    "spec": { "kind": "image", "width": 2, "height": 2, "codec": "png" }
                }
            })
        );
        assert_eq!(request.inputs(), [&still]);
        assert_eq!(serde_json::from_value::<JobRequest>(json).unwrap(), request);
    }

    #[test]
    fn a_face_request_names_the_crop_and_where_the_face_is_in_it() {
        let crop = MediaRef {
            blob: BlobHash::of(b"a crop"),
            spec: MediaSpec::Image(ImageSpec {
                width: 2,
                height: 2,
                codec: "png".to_owned(),
            }),
        };
        let point = |x, y| Point::new(x, y).unwrap();
        let request = JobRequest::FaceEmbedding {
            crop: crop.clone(),
            landmarks: FaceLandmarks {
                right_eye: point(0.25, 0.25),
                left_eye: point(0.75, 0.25),
                nose: point(0.5, 0.5),
                right_mouth: point(0.25, 0.75),
                left_mouth: point(0.75, 0.75),
            },
        };

        let json = serde_json::to_value(&request).unwrap();

        assert_eq!(
            json,
            serde_json::json!({
                "capability": "face_embedding",
                "crop": {
                    "blob": BlobHash::of(b"a crop").to_hex(),
                    "spec": { "kind": "image", "width": 2, "height": 2, "codec": "png" }
                },
                "landmarks": {
                    "right_eye": [250000, 250000],
                    "left_eye": [750000, 250000],
                    "nose": [500000, 500000],
                    "right_mouth": [250000, 750000],
                    "left_mouth": [750000, 750000]
                }
            })
        );
        assert_eq!(request.inputs(), [&crop]);
        assert_eq!(serde_json::from_value::<JobRequest>(json).unwrap(), request);
    }

    #[test]
    fn a_stored_handle_gives_its_provider_the_same_state_back() {
        let handle = JobHandle::new(JobId("job-1".into()), ("queue/7", 3_u32));

        let stored = serde_json::to_string(&handle).unwrap();
        let read: JobHandle = serde_json::from_str(&stored).unwrap();

        assert_eq!(read, handle);
        assert_eq!(read.state(), Some(("queue/7".to_owned(), 3_u32)));
        assert_eq!(read.state::<u32>(), None, "another Provider's state");
    }

    #[test]
    fn video_requests_leave_out_audio_when_absent_and_list_it_when_present() {
        let sound = MediaRef {
            blob: BlobHash::of(b"line"),
            spec: MediaSpec::Audio(crate::AudioSpec {
                duration: Rational::whole(4),
                sample_rate: 48_000,
                channels: 1,
                codec: "pcm_s16le".to_owned(),
            }),
        };
        let mut request = JobRequest::TextToVideo {
            prompt: "Mara speaks".to_owned(),
            duration: Rational::whole(4),
            frame_size: Format::new(128, 96).unwrap(),
            resolution: None,
            rate: EditRate::new(24, 1).unwrap(),
            camera: None,
            characters: Vec::new(),
            controls: Vec::new(),
            audio: None,
            seed: 7,
        };
        let without = serde_json::to_value(&request).unwrap();
        assert!(without.get("audio").is_none());
        assert!(request.inputs().is_empty());

        if let JobRequest::TextToVideo { audio, .. } = &mut request {
            *audio = Some(sound.clone());
        }
        assert_eq!(request.inputs(), [&sound]);
        let with = serde_json::to_value(&request).unwrap();
        assert!(with.get("audio").is_some());
        assert_eq!(serde_json::from_value::<JobRequest>(with).unwrap(), request);
    }
}
