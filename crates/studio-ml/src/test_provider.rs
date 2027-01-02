//! The deterministic test Provider: a real local Provider whose Endpoints,
//! one for each Capability, render procedural frames, so the whole path runs
//! with no keys, network or GPU. Compiled only with the `test-provider`
//! feature. With [`TestProviderConfig::metered`] it serves three more, with
//! limits, and prices of every other unit, with
//! [`TestProviderConfig::other_model`] one of another Model, and with
//! [`TestProviderConfig::steered`] one that follows a Camera Path, one that
//! knows Camera Moves by name, one that takes Characters and one that makes
//! nothing without any. The others take a camera in words. With
//! [`TestProviderConfig::faces`] it finds [`MadeUpFace`]s and embeds them, and
//! with [`TestProviderConfig::sounds`] it makes [`Tone`]s for sound effects and
//! speech, which says whose it is, as [`SpokenStamp::read`] reads it, and finds
//! the words of a text in any sound. With [`TestProviderConfig::three_d`] it
//! makes meshes and splats, whose [`ShapeStamp`] says of which images. It syncs
//! lips in a video too, as far as
//! stamping it goes. With [`TestProviderConfig::accounts`] it
//! takes a Provider Key, which says whose account it is for, and clones Voices
//! there. With
//! [`TestProviderConfig::cloud`] they all pass for cloud ones.
//!
//! A Job writes the [`Frames`] of its request, and of its inputs if it has
//! any, through the workspace's `MediaWriter`: a video as FFV1 in Matroska
//! and an image as a lossless still, so decoded frames match
//! [`Frames::frame`] bit for bit. Only a video with sound is VP9 in WebM. Those
//! made from images say which, as
//! [`read_input_stamp`] reads it, and those that follow a Camera Path say
//! where the camera is, or which Move it was told, as [`read_camera_stamp`]
//! does. Its first
//! [`TestProviderConfig::progress_steps`] polls report progress; the next one
//! finishes it. The polls share the configured latency between them.
//!
//! Markers in the prompt script what else a Job does: it fails with
//! [`FAIL_MARKER`] or a [`fail_marker`], is turned away with a
//! [`refuse_marker`], loses its answer with [`LOSE_ANSWER_MARKER`], shows a
//! Preview with [`PREVIEW_MARKER`], reports a value with [`ANALYSE_MARKER`],
//! gets the last of its Word Timings wrong with a [`mistime_marker`] and
//! reports what it cost with a [`charge_marker`]. Otherwise it says
//! nothing of its cost. Image to 3D has no prompt, so its markers are behind the
//! end of the file of its front image, as [`marked`] puts them. There it also
//! makes the [`WRONG_KIND_MARKER`] and the [`CUT_SHORT_MARKER`]. Inside [`only_on`] they count on one Endpoint alone.

mod clones;
mod faces;
mod frames;
mod shapes;
mod tones;

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use studio_core::{
    Aspect, BlobHash, CameraForm, CancelOutcome, CancelSignal, Capability, CharacterLimits,
    ControlKind, ControlLimits, Date, DrivingAudio, Durations, EndpointDescriptor, Extent,
    FailureKind, FrameRequest, JobFailure, JobHandle, JobId, JobInput, JobOutput, JobPhase,
    JobRequest, JobStatus, JobWorkspace, KeyReader, Limits, MediaError, MediaKind, MediaReader,
    MediaRef, MediaSink, Millionths, ModelId, MoveDirection, OutputRights, PictureLimits,
    PixelFormat, Price, PriceUnit, Provider, ProviderError, ProviderFuture, ProviderId,
    ProviderVoice, Rational, ReadyMadeVoice, RequestPart, Resolution, ResolutionPrice, SamePerson,
    ShapeRange, SideRange, SideView, Similarity, SoundFormat, SpeechLimits, StrengthRange,
    ThreeDKind, ThreeDLimits, UsageTerms, Usd, Value, VideoCodec, VideoEncoding, VoiceCloner,
    VoiceDirectory, VoiceSet, VoiceSource,
};

pub use clones::{ACCOUNT_PERMISSION, BLIND_KEY, UNREACHABLE_KEY, UNVERIFIED_KEY, account_of_key};
use clones::{Clones, Holder};
pub use faces::{MadeUpFace, embedding_of};
pub use frames::{
    CameraStamp, Frames, InputStamp, MIN_SIDE, Stamp, read_camera_stamp, read_input_stamp,
    read_stamp,
};
use serde::{Deserialize, Serialize};
use shapes::Shape;
pub use shapes::ShapeStamp;
use tones::Tones;
pub use tones::{LEVEL as TONE_LEVEL, SoundStamp, SpokenStamp, Tone};

use crate::{TestProviderConfig, camera, characters};

/// The test Provider's id.
pub const PROVIDER: &str = "test";
/// Its Endpoint for `Capability::TextToVideo`.
pub const ENDPOINT: &str = "test/text-to-video";
/// Its Endpoint for `Capability::TextToImage`.
pub const TEXT_TO_IMAGE_ENDPOINT: &str = "test/text-to-image";
/// Its Endpoint for `Capability::ImageToVideo`.
pub const IMAGE_TO_VIDEO_ENDPOINT: &str = "test/image-to-video";
/// A metered Endpoint for `Capability::TextToVideo`: 9:16, 1:1 or 16:9, in
/// 1, 2 or 4 seconds, for $0.10 a second at 96p and $0.25 at 192p.
pub const METERED_TEXT_TO_VIDEO_ENDPOINT: &str = "test/metered-text-to-video";
/// A metered Endpoint for `Capability::TextToImage`: any shape at 96p or
/// 192p, for $2.00 a megapixel.
pub const METERED_TEXT_TO_IMAGE_ENDPOINT: &str = "test/metered-text-to-image";
/// A metered Endpoint for `Capability::ImageToVideo`: any shape and size, in
/// half seconds from 1 to 3, for $1.50 a megapixel for each second.
pub const METERED_IMAGE_TO_VIDEO_ENDPOINT: &str = "test/metered-image-to-video";
/// An Endpoint of [`OTHER_MODEL`] for `Capability::TextToVideo`, which makes
/// whatever it is asked for, for $0.02.
pub const OTHER_MODEL_ENDPOINT: &str = "test/other-model-text-to-video";
/// The Model of [`OTHER_MODEL_ENDPOINT`], which renders the same frames.
pub const OTHER_MODEL: &str = "test-procedural-other";
/// An Endpoint that follows a Camera Path, lens and all, for both
/// `Capability::TextToVideo` and `Capability::ImageToVideo`.
pub const CAMERA_PATH_ENDPOINT: &str = "test/camera-path";
/// An Endpoint that takes one Camera Move in a clip, out of
/// [`CAMERA_MOVES`], for the same Capabilities.
pub const CAMERA_MOVES_ENDPOINT: &str = "test/camera-moves";
/// The Moves [`CAMERA_MOVES_ENDPOINT`] has names for.
pub const CAMERA_MOVES: [MoveDirection; 4] = [
    MoveDirection::PanLeft,
    MoveDirection::PanRight,
    MoveDirection::DollyIn,
    MoveDirection::DollyOut,
];
/// An Endpoint that takes up to two Characters, of three images each and four
/// in all, for `Capability::TextToImage`, `Capability::TextToVideo` and
/// `Capability::ImageToVideo`.
pub const CHARACTERS_ENDPOINT: &str = "test/characters";
/// An Endpoint that makes nothing without a Character and wants to see each
/// from two sides, for `Capability::TextToImage` and
/// `Capability::TextToVideo`.
pub const CHARACTER_VIEWS_ENDPOINT: &str = "test/character-views";
/// An Endpoint that takes up to two Control Maps of any kind, at a strength
/// from 0 to 2, for `Capability::TextToImage`, `Capability::TextToVideo` and
/// `Capability::ImageToVideo`.
pub const CONTROL_MAPS_ENDPOINT: &str = "test/control-maps";
/// An Endpoint that makes nothing without a Control Map, takes one of depth or
/// edges, and has no setting for its strength, for the same Capabilities. It
/// takes no first image beside it.
pub const LAYOUT_ENDPOINT: &str = "test/layout";
/// Its Endpoint for `Capability::FaceDetection`, which finds
/// [`MadeUpFace`]s.
pub const FACE_DETECTION_ENDPOINT: &str = "test/face-detection";
/// Its Endpoint for `Capability::FaceEmbedding`, which says whose a
/// [`MadeUpFace`] is.
pub const FACE_EMBEDDING_ENDPOINT: &str = "test/face-embedding";
/// Its Endpoint for `Capability::TextToSoundEffect`, which makes a [`Tone`].
pub const SOUND_EFFECT_ENDPOINT: &str = "test/text-to-sound-effect";
/// Its Endpoint for `Capability::TextToMusic`, which makes a [`SoundStamp`]
/// of [`SHORTEST_MUSIC`] to [`LONGEST_MUSIC`] seconds, for ten cents for each
/// started minute.
pub const MUSIC_ENDPOINT: &str = "test/text-to-music";
pub const SHORTEST_MUSIC: i64 = 1;
pub const LONGEST_MUSIC: i64 = 300;
/// Its Endpoint for `Capability::VideoToAudio`, which makes a [`SoundStamp`]
/// as long as the video, up to [`LONGEST_FOLEY`] seconds, for two cents a
/// second.
pub const FOLEY_ENDPOINT: &str = "test/video-to-audio";
pub const LONGEST_FOLEY: i64 = 5;
/// Its Endpoint for `Capability::LipSync`, for five cents a second. It makes as
/// many frames as the video has, at its size and rate, each with the
/// [`InputStamp::synced`] of both it was given, and puts the sound it was given
/// into the video. It takes up to [`LONGEST_LIP_SYNC`] seconds of video and from
/// [`SHORTEST_LIP_SYNC_SOUND`] to [`LONGEST_LIP_SYNC_SOUND`] of sound.
pub const LIP_SYNC_ENDPOINT: &str = "test/lip-sync";
pub const LONGEST_LIP_SYNC: i64 = 10;
pub const SHORTEST_LIP_SYNC_SOUND: i64 = 1;
pub const LONGEST_LIP_SYNC_SOUND: i64 = 8;
/// Its Endpoint for `Capability::TalkingVideo`, for ten cents a second. It makes
/// 24 frames a second at the size of the image, each with the
/// [`InputStamp::synced`] of both it was given, and puts the sound it was given
/// into the video. It takes images of [`TALKING_SHAPES`] and [`TALKING_SIDES`],
/// and from [`SHORTEST_TALKING`] to [`LONGEST_TALKING`] seconds of sound.
pub const TALKING_VIDEO_ENDPOINT: &str = "test/talking-video";
pub const SHORTEST_TALKING: i64 = 1;
pub const LONGEST_TALKING: i64 = 4;
/// As width to height: 2:5 and 5:2.
pub const TALKING_SHAPES: [(u32, u32); 2] = [(2, 5), (5, 2)];
pub const TALKING_SIDES: [u32; 2] = [MIN_SIDE, 2048];
/// An Endpoint for `Capability::ImageTo3D` that makes meshes of one image, with
/// physically based materials if they are needed, for $0.30. Each of the three
/// takes images of [`THREE_D_SIDES`].
pub const MESH_ENDPOINT: &str = "test/image-to-mesh";
/// One that makes meshes of any views, without such materials, for $0.20.
pub const MESH_OF_VIEWS_ENDPOINT: &str = "test/views-to-mesh";
/// One that makes splats of one image, for $0.10.
pub const SPLAT_ENDPOINT: &str = "test/image-to-splat";
pub const THREE_D_SIDES: [u32; 2] = [MIN_SIDE, 2048];
/// An Endpoint for `Capability::TextToVideo` and `Capability::ImageToVideo`
/// that works only from driving audio of [`SHORTEST_DRIVING`] to
/// [`LONGEST_DRIVING`] seconds, for five cents a second. It follows a Camera
/// Path and takes up to two Characters.
pub const DRIVING_AUDIO_ENDPOINT: &str = "test/driving-audio";
pub const SHORTEST_DRIVING: i64 = 2;
pub const LONGEST_DRIVING: i64 = 8;
/// An Endpoint that speaks by up to [`SPEECH_REFERENCES`] sounds of a Voice,
/// for `Capability::TextToSpeech`.
pub const SPEECH_ENDPOINT: &str = "test/text-to-speech";
/// The most sounds of a Voice that [`SPEECH_ENDPOINT`] takes.
pub const SPEECH_REFERENCES: u32 = 2;
/// An Endpoint that speaks only in voices of its own, English or Spanish, up to
/// [`LONGEST_TEXT`], for $0.10 per 1,000 characters, and tells when each word is
/// said. Whatever id a voice has, it knows it, unless it is that of a clone
/// that was removed.
pub const VOICES_ENDPOINT: &str = "test/voices";
/// The most characters that [`VOICES_ENDPOINT`] says at once.
pub const LONGEST_TEXT: u32 = 200;
/// An Endpoint of [`OTHER_MODEL`] with the same set of voices as
/// [`VOICES_ENDPOINT`].
pub const OTHER_MODEL_VOICES_ENDPOINT: &str = "test/other-model-voices";
/// Its Endpoint for `Capability::VoiceClone`, which takes up to
/// [`CLONE_REFERENCES`] sounds and adds to the voices of [`VOICES_ENDPOINT`].
/// The name of a Voice scripts it like a prompt.
pub const VOICE_CLONE_ENDPOINT: &str = "test/voice-clone";
/// The most sounds of a Voice that [`VOICE_CLONE_ENDPOINT`] takes.
pub const CLONE_REFERENCES: u32 = 3;
/// Its Endpoint for `Capability::Alignment`, which spreads the text evenly over
/// the sound, for a cent a second.
pub const ALIGNMENT_ENDPOINT: &str = "test/alignment";
/// How alike two of [`MadeUpFace`]s are if they are one person's.
pub const SAME_PERSON: SamePerson = SamePerson {
    likely: Similarity::from_millionths(400_000).expect("in range"),
    sure: Similarity::from_millionths(800_000).expect("in range"),
};
/// What [`CONTROL_MAPS_ENDPOINT`] recommends as a strength.
pub const CONTROL_STRENGTH: Millionths = Millionths::from_millionths(800_000).expect("in range");
/// The procedural Model behind the others.
pub const MODEL: &str = "test-procedural";
/// The Model's fixed hash. Bump it whenever the frames for the same request change.
pub const MODEL_HASH: &str = "test-procedural-1";
/// A nominal, non-zero cost per Job, so cost estimates are visible.
pub const EST_COST_USD: f32 = 0.01;
/// The day its prices were made up.
const PRICED_ON: Date = Date::new(2026, 12, 23).expect("a day in December");
/// A fixed quality.
pub const QUALITY: f32 = 0.5;
/// That of its metered Endpoints, which are better as well as dearer, so
/// that Routing has something to weigh.
pub const METERED_QUALITY: f32 = 0.9;
/// A prompt containing this makes the Job end `Failed`, with no kind.
pub const FAIL_MARKER: &str = "[test-provider:fail]";
/// A prompt containing this makes the submission's answer get lost.
pub const LOSE_ANSWER_MARKER: &str = "[test-provider:lose-answer]";
/// A prompt containing this makes the Job show its first frame as a Preview.
pub const PREVIEW_MARKER: &str = "[test-provider:preview]";
/// A prompt containing this makes the Job report how many frames it made,
/// as text, after its video.
pub const ANALYSE_MARKER: &str = "[test-provider:analyse]";

/// A front image with this makes the Job give a splat for a mesh, or the other
/// way round.
pub const WRONG_KIND_MARKER: &str = "[test-provider:wrong-kind]";
/// A front image with this makes the Job's file end halfway.
pub const CUT_SHORT_MARKER: &str = "[test-provider:cut-short]";

/// How a [`mistime_marker`] starts.
const MISTIME_MARKER: &str = "[test-provider:mistime:";

/// A text containing this makes the last of its Word Timings end `late`
/// hundredths of a second after the sound does.
pub fn mistime_marker(late: u32) -> String {
    format!("{MISTIME_MARKER}{late}]")
}

/// How often a waiting Job checks whether it was cancelled.
const CANCEL_CHECK: Duration = Duration::from_millis(10);

/// A prompt containing this makes the Job end `Failed` with `kind`.
pub fn fail_marker(kind: FailureKind) -> String {
    format!("[test-provider:fail:{kind:?}]")
}

/// A prompt containing this makes the submission fail with `kind`, so there
/// is no Job.
pub fn refuse_marker(kind: FailureKind) -> String {
    format!("[test-provider:refuse:{kind:?}]")
}

/// How a [`charge_marker`] starts.
const CHARGE_MARKER: &str = "[test-provider:charge:";

/// A prompt containing this makes the Job report that it cost `usd` dollars,
/// however it ends.
pub fn charge_marker(usd: f64) -> String {
    format!("{CHARGE_MARKER}{usd}]")
}

/// How [`only_on`] starts and ends.
const ONLY_ON: &str = "[test-provider:only-on:";
const ONLY_ON_END: &str = "[test-provider:only-on-end]";

/// `markers`, for a prompt, that count only for a Job on `endpoint`, so that
/// one Endpoint can fail where another doesn't.
pub fn only_on(endpoint: &str, markers: &str) -> String {
    format!("{ONLY_ON}{endpoint}]{markers}{ONLY_ON_END}")
}

/// `prompt` as a Job on `endpoint` is scripted by it: without what is for
/// another Endpoint.
fn script(prompt: &str, endpoint: &str) -> String {
    let mut parts = prompt.split(ONLY_ON);
    let mut script = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let (scoped, rest) = part.split_once(ONLY_ON_END).unwrap_or((part, ""));
        if let Some((on, markers)) = scoped.split_once(']')
            && on == endpoint
        {
            script.push_str(markers);
        }
        script.push_str(rest);
    }
    script
}

/// The `image`, a file's bytes, with `markers` behind its end, where nothing
/// that decodes it looks.
pub fn marked(image: &[u8], markers: &str) -> Vec<u8> {
    [image, MARKED.as_bytes(), markers.as_bytes()].concat()
}

/// What comes before the markers of an image.
const MARKED: &str = "[test-provider:markers]";

/// The markers behind the end of the `image` that [`marked`] put there.
fn markers(image: &[u8]) -> String {
    let marked = image
        .windows(MARKED.len())
        .rposition(|at| at == MARKED.as_bytes());
    let markers = marked.map_or(&[][..], |at| &image[at + MARKED.len()..]);
    String::from_utf8_lossy(markers).into_owned()
}

/// What the script's [`charge_marker`] says, if it has one.
fn charge(script: &str) -> Option<f64> {
    number_in(script, CHARGE_MARKER)
}

/// The number that the marker in `script` that starts as `marker` holds, if
/// there is one.
fn number_in<T: FromStr>(script: &str, marker: &str) -> Option<T> {
    let (_, marked) = script.split_once(marker)?;
    marked.split_once(']')?.0.parse().ok()
}

/// The kind whose marker, as `marker` spells it, is in the script.
fn scripted(script: &str, marker: fn(FailureKind) -> String) -> Option<JobFailure> {
    FailureKind::ALL
        .into_iter()
        .find(|&kind| script.contains(&marker(kind)))
        .map(|kind| JobFailure::new(kind, format!("the prompt holds {}", marker(kind))))
}

/// `request` as `endpoint` takes it, and the Move it is told by name, if any.
/// Only one that follows a path gets the camera itself. The prompt introduces
/// the Characters, whose images are its `Image 1` and so on.
fn as_taken(
    endpoint: &EndpointDescriptor,
    request: &JobRequest,
) -> (JobRequest, Option<MoveDirection>) {
    let mut taken = request.clone();
    if let JobRequest::TextToImage { prompt, .. }
    | JobRequest::TextToVideo { prompt, .. }
    | JobRequest::ImageToVideo { prompt, .. } = &mut taken
    {
        let token = |index| format!("Image {}", index + 1);
        *prompt = characters::introduced(prompt, request, token).into_owned();
    }
    let form = &endpoint.limits.camera;
    let (JobRequest::TextToVideo { prompt, camera, .. }
    | JobRequest::ImageToVideo { prompt, camera, .. }) = &mut taken
    else {
        return (taken, None);
    };
    let mut named = None;
    match form {
        CameraForm::Path { .. } => return (taken, None),
        CameraForm::Moves { .. } => {
            let told = camera::of(request).map(|(path, clip)| form.told(path, clip));
            named = told.and_then(|told| Some(told.first()?.direction));
        }
        CameraForm::Words => *prompt = camera::in_words(prompt, request).into_owned(),
    }
    *camera = None;
    (taken, named)
}

fn prompt(request: &JobRequest) -> &str {
    match request {
        JobRequest::TextToVideo { prompt, .. }
        | JobRequest::TextToImage { prompt, .. }
        | JobRequest::ImageToVideo { prompt, .. }
        | JobRequest::TextToSoundEffect { prompt, .. }
        | JobRequest::TextToMusic { prompt, .. }
        | JobRequest::TextToSpeech { text: prompt, .. }
        | JobRequest::VoiceClone { name: prompt, .. }
        | JobRequest::Alignment { text: prompt, .. } => prompt,
        JobRequest::VideoToAudio { prompt, .. } | JobRequest::TalkingVideo { prompt, .. } => {
            prompt.as_deref().unwrap_or_default()
        }
        // It has none.
        JobRequest::LipSync { .. }
        | JobRequest::ImageTo3D { .. }
        | JobRequest::DepthEstimation { .. }
        | JobRequest::FaceDetection { .. }
        | JobRequest::FaceEmbedding { .. }
        | JobRequest::PoseEstimation { .. } => "",
    }
}

/// The test Provider. It keeps its Jobs in memory, and unless it is
/// forgetful, picks up any other instance's from their handles.
#[derive(Debug)]
pub struct TestProvider {
    config: TestProviderConfig,
    /// In the ids of its Jobs, to tell them from other instances' Jobs.
    instance: u32,
    next_job: AtomicU64,
    jobs: Mutex<HashMap<JobId, Arc<Job>>>,
    /// `None` if it takes no key.
    clones: Option<Clones>,
}

/// What a Job does, which is also its handle's state.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Work {
    request: JobRequest,
    /// The Move it was told by name.
    named: Option<MoveDirection>,
    /// That of its inputs, if there are any.
    digest: Option<u64>,
    script: String,
    /// Whether its Endpoint tells when each word is said.
    gives_words: bool,
    /// Whose account the clone goes into, if it makes one.
    holder: Option<Holder>,
}

/// One Job this instance knows.
#[derive(Debug)]
struct Job {
    work: Work,
    /// Set by [`Provider::cancel`].
    cancelled: CancelSignal,
    progress: tokio::sync::Mutex<Progress>,
}

/// How far a Job is.
#[derive(Debug, Default)]
struct Progress {
    /// How many polls have reported progress so far.
    steps_reported: u32,
    /// Writing the output, once the last poll started it.
    writing: Option<tokio::task::JoinHandle<JobStatus>>,
    /// The terminal status, once reached.
    outcome: Option<JobStatus>,
}

impl TestProvider {
    pub fn new(config: TestProviderConfig) -> TestProvider {
        TestProvider {
            config,
            // A new `RandomState` has new random keys.
            instance: RandomState::new().hash_one(()) as u32,
            next_job: AtomicU64::new(1),
            jobs: Mutex::default(),
            clones: None,
        }
    }

    /// One that reads its key from `keys`, if its `config` has it take one.
    pub fn with_keys(config: TestProviderConfig, keys: Arc<dyn KeyReader>) -> TestProvider {
        TestProvider {
            clones: config.accounts.then(|| Clones::new(keys)),
            ..TestProvider::new(config)
        }
    }

    fn jobs(&self) -> MutexGuard<'_, HashMap<JobId, Arc<Job>>> {
        self.jobs
            .lock()
            .expect("no poisoning: nothing panics holding it")
    }

    /// The Job `handle` names. One this instance doesn't know is picked up
    /// from the handle.
    fn job(&self, handle: &JobHandle) -> Result<Arc<Job>, ProviderError> {
        let mut jobs = self.jobs();
        if let Some(job) = jobs.get(&handle.id) {
            return Ok(job.clone());
        }
        let work = handle.state().filter(|_| self.can_resume());
        let work = work.ok_or_else(|| ProviderError::UnknownJob {
            job: handle.id.clone(),
        })?;
        let job = Arc::new(Job::new(work));
        jobs.insert(handle.id.clone(), job.clone());
        Ok(job)
    }

    /// One poll's share of the latency.
    fn pause(&self) -> Duration {
        self.config.latency / (self.config.progress_steps + 1)
    }

    async fn submit_job(
        &self,
        endpoint: &EndpointDescriptor,
        request: &JobRequest,
        workspace: &JobWorkspace,
    ) -> Result<JobHandle, ProviderError> {
        let ours = self.endpoints().into_iter().find(|e| e.id == endpoint.id);
        let ours = ours.ok_or_else(|| ProviderError::UnknownEndpoint {
            endpoint: endpoint.id.clone(),
        })?;
        if !ours.offers(request.capability()) {
            return Err(ProviderError::Unsupported {
                reason: format!("{} does not offer {}", ours.id, request.capability()),
            });
        }
        ours.limits
            .take_driving_audio(request.driving_audio().is_some())
            .map_err(|unmet| ProviderError::Unsupported {
                reason: format!("{}: {unmet}", ours.id),
            })?;
        let (request, named) = &as_taken(&ours, request);
        match request.capability() {
            _ if makes_sound(request) => {
                can_say(&ours, request)?;
                self.knows_voice(request)?;
                drop(Tones::new(request, None)?);
            }
            Capability::VoiceClone => can_clone(&ours, request)?,
            _ if analyses(request) => {}
            Capability::ImageTo3D => can_make(&ours, request)?,
            _ => {
                is_as_long_as_its_video(request)?;
                drop(Frames::new(request)?);
            }
        }
        let written = match request {
            JobRequest::ImageTo3D { front, .. } => markers_of(front, workspace).await,
            _ => prompt(request).to_owned(),
        };
        let script = script(&written, &endpoint.id.0);
        if let Some(refused) = scripted(&script, refuse_marker) {
            return Err(ProviderError::Failed(refused));
        }
        let given = |media: &MediaRef| workspace.inputs.iter().any(|input| input.media == *media);
        if let Some(missing) = request.inputs().into_iter().find(|media| !given(media)) {
            return Err(ProviderError::Failed(JobFailure::new(
                FailureKind::InvalidRequest,
                format!("the workspace lacks the input {}", missing.blob),
            )));
        }
        let mut digest = None;
        if !workspace.inputs.is_empty() {
            workspace.phases.enter(JobPhase::Uploading);
            digest = Some(upload(workspace.clone()).await?);
        }
        if workspace.cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        if script.contains(LOSE_ANSWER_MARKER) {
            return Err(ProviderError::Unanswered {
                reason: format!("the prompt holds {LOSE_ANSWER_MARKER}"),
            });
        }
        let holder = match &self.clones {
            Some(clones) if request.makes_clone() => {
                let holder = clones.holder().await;
                Some(
                    holder
                        .map_err(|why| ProviderError::Failed(JobFailure::other(why.to_string())))?,
                )
            }
            _ => None,
        };
        let number = self.next_job.fetch_add(1, Ordering::Relaxed);
        let id = JobId(format!("test-{:08x}-{number}", self.instance));
        let work = Work {
            request: request.clone(),
            named: *named,
            digest,
            script,
            gives_words: ours.limits.speech.words,
            holder,
        };
        self.jobs()
            .insert(id.clone(), Arc::new(Job::new(work.clone())));
        Ok(if self.can_resume() {
            JobHandle::new(id, work)
        } else {
            JobHandle::new(id, ())
        })
    }

    /// Refuses to speak in a clone that was removed.
    fn knows_voice(&self, request: &JobRequest) -> Result<(), ProviderError> {
        let JobRequest::TextToSpeech { voice, .. } = request else {
            return Ok(());
        };
        let (VoiceSource::Id(id), Some(clones)) = (voice, &self.clones) else {
            return Ok(());
        };
        if clones.is_removed(id) {
            let reason = format!("there is no voice {id}");
            let failure = JobFailure::new(FailureKind::InvalidRequest, reason);
            return Err(ProviderError::Failed(failure));
        }
        Ok(())
    }

    async fn poll_job(
        &self,
        handle: &JobHandle,
        workspace: &JobWorkspace,
    ) -> Result<JobStatus, ProviderError> {
        let job = self.job(handle)?;
        let waits = {
            let progress = job.progress.lock().await;
            progress.outcome.is_none() && progress.writing.is_none()
        };
        if waits {
            // Unlocked, so that a cancel needn't wait for it.
            job.wait(self.pause(), workspace).await;
        }
        let mut progress = job.progress.lock().await;
        if progress.outcome.is_none() && progress.writing.is_none() {
            if job.is_cancelled(workspace) {
                progress.outcome = Some(JobStatus::Cancelled);
            } else if progress.steps_reported < self.config.progress_steps {
                let step = progress.steps_reported;
                progress.steps_reported += 1;
                workspace.phases.enter(match step {
                    0 => JobPhase::Queued,
                    _ => JobPhase::Running,
                });
                return Ok(JobStatus::Running {
                    progress: step as f32 / self.config.progress_steps as f32,
                });
            } else {
                workspace.phases.enter(JobPhase::Running);
                match (job.scripted_failure(), &job.work.holder) {
                    (Some(failure), _) => progress.outcome = Some(JobStatus::Failed(failure)),
                    (None, Some(holder)) => {
                        progress.outcome = Some(JobStatus::Succeeded {
                            outputs: vec![Clones::made_by(&handle.id, holder)],
                        });
                    }
                    (None, None) => {
                        let file = workspace.dir.join(handle.id.to_string());
                        let (job, workspace) = (job.clone(), workspace.clone());
                        progress.writing = Some(tokio::task::spawn_blocking(move || {
                            write(&job, &workspace, file)
                        }));
                    }
                }
            }
        }
        let outcome = progress.finish().await;
        if let Some(usd) = charge(&job.work.script) {
            workspace.phases.charged(usd);
        }
        Ok(outcome)
    }

    async fn cancel_job(&self, handle: &JobHandle) -> Result<CancelOutcome, ProviderError> {
        let job = self.job(handle)?;
        job.cancelled.cancel();
        let mut progress = job.progress.lock().await;
        if progress.outcome.is_none() && progress.writing.is_none() {
            progress.outcome = Some(JobStatus::Cancelled);
        }
        Ok(match progress.finish().await {
            JobStatus::Cancelled => CancelOutcome::Honoured,
            _ => CancelOutcome::NotHonoured,
        })
    }
}

impl Job {
    fn new(work: Work) -> Job {
        Job {
            work,
            cancelled: CancelSignal::default(),
            progress: tokio::sync::Mutex::default(),
        }
    }

    fn is_cancelled(&self, workspace: &JobWorkspace) -> bool {
        self.cancelled.is_cancelled() || workspace.cancel.is_cancelled()
    }

    /// Waits for `time`, or until the Job is cancelled.
    async fn wait(&self, time: Duration, workspace: &JobWorkspace) {
        let until = Instant::now() + time;
        while !self.is_cancelled(workspace) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            tokio::time::sleep(left.min(CANCEL_CHECK)).await;
        }
    }

    fn scripted_failure(&self) -> Option<JobFailure> {
        let script = &self.work.script;
        scripted(script, fail_marker).or_else(|| {
            script
                .contains(FAIL_MARKER)
                .then(|| JobFailure::other(format!("the prompt holds {FAIL_MARKER}")))
        })
    }
}

impl Progress {
    /// The terminal status, once the output being written is.
    async fn finish(&mut self) -> JobStatus {
        // Kept here while awaited, so a dropped poll leaves it for the next.
        if let Some(writing) = &mut self.writing {
            let outcome = writing.await.unwrap_or_else(|error| {
                JobStatus::Failed(JobFailure::other(format!(
                    "writing the output stopped: {error}"
                )))
            });
            self.writing = None;
            self.outcome = Some(outcome);
        }
        self.outcome
            .clone()
            .expect("either being written or finished")
    }
}

/// Reads every input as an adapter would, giving a digest of them all.
async fn upload(workspace: JobWorkspace) -> Result<u64, ProviderError> {
    let read = tokio::task::spawn_blocking(move || {
        let mut digest = frames::FOLD_START;
        for input in &workspace.inputs {
            digest = read(input, &*workspace.media_reader, digest)?;
        }
        Ok(digest)
    });
    read.await
        .unwrap_or_else(|error| Err(format!("reading the inputs stopped: {error}")))
        .map_err(|reason| {
            ProviderError::Failed(JobFailure::new(FailureKind::InvalidRequest, reason))
        })
}

/// Folds `input` into `digest`: its bytes, which must be the media it says
/// it is, and its first Frame if it has a picture.
fn read(input: &JobInput, reader: &dyn MediaReader, digest: u64) -> Result<u64, String> {
    let blob = input.media.blob;
    let bytes = std::fs::read(&input.file)
        .map_err(|error| format!("the input {blob} can't be read: {error}"))?;
    if BlobHash::of(&bytes) != blob {
        return Err(format!("the input {blob} holds other bytes"));
    }
    let digest = frames::fold(digest, &bytes);
    if input.media.kind() == MediaKind::Audio {
        let samples = &mut [0.0; 2 * 1024];
        let read = reader
            .open_sound(&input.file, SoundFormat::PROJECT)
            .and_then(|mut sound| sound.read(samples))
            .map_err(|error| format!("the input {blob} can't be decoded: {error}"))?;
        return match read {
            0 => Err(format!("the input {blob} has no sound")),
            _ => Ok(digest),
        };
    }
    let frame = reader
        .open(&input.file, FrameRequest::new(PixelFormat::Rgb8))
        .and_then(|mut frames| frames.next_frame())
        .map_err(|error| format!("the input {blob} can't be decoded: {error}"))?
        .ok_or_else(|| format!("the input {blob} has no frames"))?;
    Ok(frames::fold(digest, &frame.data))
}

/// Whether `request` asks what is in media, and not for any.
fn analyses(request: &JobRequest) -> bool {
    matches!(
        request.capability(),
        Capability::FaceDetection | Capability::FaceEmbedding | Capability::Alignment
    )
}

fn makes_sound(request: &JobRequest) -> bool {
    matches!(
        request.capability(),
        Capability::TextToSoundEffect
            | Capability::TextToMusic
            | Capability::VideoToAudio
            | Capability::TextToSpeech
    )
}

/// Whether `endpoint` takes what `request` tells it of a Voice.
fn can_say(endpoint: &EndpointDescriptor, request: &JobRequest) -> Result<(), ProviderError> {
    let JobRequest::TextToSpeech { voice, .. } = request else {
        return Ok(());
    };
    let limits = &endpoint.limits.speech;
    let takes = match voice {
        VoiceSource::Id(_) => limits.own_voices.is_some(),
        VoiceSource::References(sounds) => (1..=limits.references as usize).contains(&sounds.len()),
    };
    takes
        .then_some(())
        .ok_or_else(|| ProviderError::Unsupported {
            reason: format!("{} doesn't take a Voice that way", endpoint.id),
        })
}

/// Whether `endpoint` takes as many sounds as `request` has of a Voice.
fn can_clone(endpoint: &EndpointDescriptor, request: &JobRequest) -> Result<(), ProviderError> {
    let most = endpoint.limits.speech.references as usize;
    let takes = (1..=most).contains(&request.inputs().len());
    takes
        .then_some(())
        .ok_or_else(|| ProviderError::Unsupported {
            reason: format!("{} clones from 1 to {most} sounds", endpoint.id),
        })
}

/// Whether `endpoint` makes what `request` asks for in 3D, out of what it has.
fn can_make(endpoint: &EndpointDescriptor, request: &JobRequest) -> Result<(), ProviderError> {
    let JobRequest::ImageTo3D {
        sides,
        kind,
        pbr_materials,
        ..
    } = request
    else {
        return Ok(());
    };
    let limits = &endpoint.limits.three_d;
    let can = limits.kinds.contains(kind)
        && sides.iter().all(|side| limits.views.contains(&side.view))
        && (limits.pbr_materials || !pbr_materials);
    can.then_some(()).ok_or_else(|| ProviderError::Unsupported {
        reason: format!("{} makes no such {kind} of that", endpoint.id),
    })
}

/// The markers in the `image` that `workspace` has, if it has it.
async fn markers_of(image: &MediaRef, workspace: &JobWorkspace) -> String {
    let given = workspace.inputs.iter().find(|input| input.media == *image);
    let Some(given) = given else {
        return String::new();
    };
    let bytes = tokio::fs::read(&given.file).await;
    markers(&bytes.unwrap_or_default())
}

/// Whether the sound that lips or a video are driven by is as long as its
/// video, to a hundredth of a second.
fn is_as_long_as_its_video(request: &JobRequest) -> Result<(), ProviderError> {
    let (video_length, audio) = match request {
        JobRequest::LipSync { video, audio, .. } => (Extent::of(&video.spec).duration, audio),
        JobRequest::TextToVideo {
            duration,
            audio: Some(audio),
            ..
        }
        | JobRequest::ImageToVideo {
            duration,
            audio: Some(audio),
            ..
        } => (Some(*duration), audio),
        _ => return Ok(()),
    };
    let sound = Extent::of(&audio.spec);
    let near = |one: Rational, other: Rational| {
        let end = Rational::new(1, 100)
            .ok()
            .and_then(|hair| one.checked_add(hair));
        end.is_some_and(|end| end >= other)
    };
    let lengths = video_length.zip(sound.duration);
    if lengths.is_some_and(|(video, sound)| near(video, sound) && near(sound, video)) {
        return Ok(());
    }
    let reason = format!("the video and its sound are {lengths:?} seconds long");
    Err(ProviderError::Failed(JobFailure::new(
        FailureKind::InvalidRequest,
        reason,
    )))
}

/// The Word Timings of `text`, said over `length` seconds, as `script` has them.
fn timed(text: &str, length: Rational, script: &str) -> JobOutput {
    let mut words = tones::words(text, length);
    let late = number_in(script, MISTIME_MARKER);
    let late = late.and_then(|late| length.checked_add(Rational::new(late, 100).ok()?));
    if let (Some(late), Some(last)) = (late, words.last_mut()) {
        last.end = late;
    }
    JobOutput::Words(words)
}

/// What the Job finds in its one input.
fn analyse(request: &JobRequest, workspace: &JobWorkspace, script: &str) -> JobStatus {
    let reader = &*workspace.media_reader;
    let input = workspace.inputs.first();
    let found = match (request, input.ok_or("it has no input".to_owned())) {
        // It was read when it was submitted, and a resumed Job has it no more.
        (JobRequest::Alignment { audio, text }, _) => {
            let sound = audio.spec.sound().ok_or("it is silent".to_owned());
            sound.map(|sound| timed(text, sound.duration, script))
        }
        (_, Err(reason)) => Err(reason),
        (JobRequest::FaceEmbedding { landmarks, .. }, Ok(input)) => {
            let found = faces::embed(input, landmarks, reader);
            found.map(|found| JobOutput::Value(Value::FaceEmbedding(found)))
        }
        (_, Ok(input)) => {
            let found = faces::find(input, reader);
            found.map(|found| JobOutput::Value(Value::Faces(found)))
        }
    };
    match found {
        Ok(found) => JobStatus::Succeeded {
            outputs: vec![found],
        },
        Err(reason) => JobStatus::Failed(JobFailure::other(reason)),
    }
}

/// Renders the Job into `file`, through the workspace's writer, with the
/// extension of what it makes added.
fn write(job: &Job, workspace: &JobWorkspace, file: PathBuf) -> JobStatus {
    let Work {
        request,
        named,
        digest,
        script,
        gives_words,
        ..
    } = &job.work;
    if analyses(request) {
        return analyse(request, workspace, script);
    }
    if makes_sound(request) {
        let tones = match Tones::new(request, *digest) {
            Ok(tones) => tones,
            Err(error) => return JobStatus::Failed(JobFailure::other(error.to_string())),
        };
        workspace.phases.enter(JobPhase::Saving);
        let file = file.with_extension("wav");
        return match tones.write(&file, &*workspace.media_writer) {
            Ok(()) => {
                let text = match request {
                    JobRequest::TextToSpeech { text, .. } if *gives_words => Some(text),
                    _ => None,
                };
                let words = text.map(|text| timed(text, tones.length(), script));
                let sound = JobOutput::File(file);
                JobStatus::Succeeded {
                    outputs: [sound].into_iter().chain(words).collect(),
                }
            }
            Err(error) => unwritten(&error),
        };
    }
    if let JobRequest::ImageTo3D {
        front,
        sides,
        kind,
        pbr_materials,
        seed,
    } = request
    {
        let other = match kind {
            ThreeDKind::Mesh => ThreeDKind::Splat,
            ThreeDKind::Splat => ThreeDKind::Mesh,
        };
        let shape = Shape {
            stamp: shapes::stamp(&front.blob, sides, *pbr_materials, *seed),
            kind: match script.contains(WRONG_KIND_MARKER) {
                true => other,
                false => *kind,
            },
            cut_short: script.contains(CUT_SHORT_MARKER),
        };
        workspace.phases.enter(JobPhase::Saving);
        let file = file.with_extension(shape.extension());
        return match shape.write(&file) {
            Ok(()) => JobStatus::Succeeded {
                outputs: vec![JobOutput::File(file)],
            },
            Err(error) => JobStatus::Failed(JobFailure::other(format!(
                "cannot write the output: {error}"
            ))),
        };
    }
    let mut generated = match Frames::new(request) {
        Ok(generated) => generated,
        Err(error) => return JobStatus::Failed(JobFailure::other(error.to_string())),
    };
    if let Some(digest) = digest {
        generated = generated.made_from(*digest);
    }
    if let Some(named) = named {
        generated = generated.moving(*named);
    }
    if script.contains(PREVIEW_MARKER) {
        let stream = workspace.previews.open_stream();
        workspace.previews.push(stream, &generated.frame(0));
    }
    workspace.phases.enter(JobPhase::Saving);
    let sound = sound_within(request, workspace);
    let file = file.with_extension(match sound {
        _ if generated.is_still() => "png",
        // What FFV1 is written in takes no sound.
        Some(_) => "webm",
        None => "mkv",
    });
    let written: Result<bool, MediaError> = (|| {
        if generated.is_still() {
            if job.is_cancelled(workspace) {
                return Ok(false);
            }
            let still = generated.frame(0);
            return workspace
                .media_writer
                .write_still(&file, &still)
                .map(|()| true);
        }
        let mut sink = open_sink(workspace, &file, &generated, sound.is_some())?;
        for frame in generated.iter() {
            if job.is_cancelled(workspace) {
                // Dropped unfinished, the sink leaves no file.
                return Ok(false);
            }
            sink.write_frame(&frame)?;
        }
        if let Some(sound) = sound {
            copy_sound(workspace, sound, &mut *sink)?;
        }
        sink.finish()?;
        Ok(true)
    })();
    match written {
        Ok(true) => {
            let mut outputs = vec![JobOutput::File(file)];
            if script.contains(ANALYSE_MARKER) {
                let found = format!("{} frames", generated.len());
                outputs.push(JobOutput::Value(Value::Text(found)));
            }
            JobStatus::Succeeded { outputs }
        }
        Ok(false) => JobStatus::Cancelled,
        Err(error) => unwritten(&error),
    }
}

/// What the frames `generated` are written to in `file`, and the project's sound
/// format with them if it `has_sound`.
fn open_sink(
    workspace: &JobWorkspace,
    file: &Path,
    generated: &Frames,
    has_sound: bool,
) -> Result<Box<dyn MediaSink>, MediaError> {
    let writer = &workspace.media_writer;
    if !has_sound {
        return writer.create(file, &generated.encoding());
    }
    let encoding = VideoEncoding {
        codec: VideoCodec::Vp9,
        ..generated.encoding()
    };
    writer.create_with_sound(file, &encoding, SoundFormat::PROJECT)
}

/// Writes all of `sound` into `sink`.
fn copy_sound(
    workspace: &JobWorkspace,
    sound: &JobInput,
    sink: &mut dyn MediaSink,
) -> Result<(), MediaError> {
    let reader = &workspace.media_reader;
    let mut sound = reader.open_sound(&sound.file, SoundFormat::PROJECT)?;
    let samples = &mut [0.0; 2 * 1024];
    loop {
        match sound.read(samples)? {
            0 => return Ok(()),
            read => sink.write_sound(&samples[..2 * read])?,
        }
    }
}

/// The sound that is heard in what `request` makes, if it is sent one for that. A
/// Job that was picked up again has it no more.
fn sound_within<'a>(request: &JobRequest, workspace: &'a JobWorkspace) -> Option<&'a JobInput> {
    let audio = match request {
        JobRequest::LipSync { audio, .. } | JobRequest::TalkingVideo { audio, .. } => audio,
        _ => request.driving_audio()?,
    };
    let mut inputs = workspace.inputs.iter();
    inputs.find(|input| input.media == *audio)
}

fn unwritten(error: &MediaError) -> JobStatus {
    JobStatus::Failed(JobFailure::other(format!(
        "cannot write the output: {error}"
    )))
}

/// An Endpoint that makes whatever it is asked for, for the nominal cost.
fn endpoint(id: &str, capability: Capability) -> EndpointDescriptor {
    let cost = Usd::from_f32(EST_COST_USD);
    EndpointDescriptor {
        local: true,
        est_cost_usd: EST_COST_USD,
        quality: QUALITY,
        price: Some(Price::new(cost, PriceUnit::Job, PRICED_ON)),
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
        takes_seed: true,
        reproducible: true,
        ..EndpointDescriptor::new(id, PROVIDER, MODEL, MODEL_HASH, &[capability])
    }
}

/// The metered Endpoints. Their sizes and lengths are small, so that their
/// Jobs are quick to render.
fn metered() -> [EndpointDescriptor; 3] {
    let price = |cents, per| Price::new(Usd::from_cents(cents), per, PRICED_ON);
    let resolution = |short_side| Resolution::new(short_side).expect("not 0");
    let aspect = |(width, height)| Aspect::new(width, height).expect("neither is 0");
    let resolutions = vec![resolution(96), resolution(192)];
    [
        EndpointDescriptor {
            est_cost_usd: 0.2,
            price: Some(Price {
                by_resolution: vec![ResolutionPrice {
                    resolution: resolution(192),
                    amount: Usd::from_cents(25),
                }],
                ..price(10, PriceUnit::OutputSecond)
            }),
            limits: Limits {
                aspects: [(9, 16), (1, 1), (16, 9)].map(aspect).into(),
                resolutions: resolutions.clone(),
                durations: Durations::OneOf([1, 2, 4].map(Rational::whole).into()),
                ..Limits::default()
            },
            quality: METERED_QUALITY,
            ..endpoint(METERED_TEXT_TO_VIDEO_ENDPOINT, Capability::TextToVideo)
        },
        EndpointDescriptor {
            est_cost_usd: 0.03,
            price: Some(price(200, PriceUnit::Megapixel)),
            limits: Limits {
                resolutions,
                ..Limits::default()
            },
            quality: METERED_QUALITY,
            ..endpoint(METERED_TEXT_TO_IMAGE_ENDPOINT, Capability::TextToImage)
        },
        EndpointDescriptor {
            est_cost_usd: 0.05,
            price: Some(price(150, PriceUnit::SecondMegapixel)),
            limits: Limits {
                durations: Durations::Between {
                    min: Rational::whole(1),
                    max: Rational::whole(3),
                    step: Rational::whole(2).recip(),
                },
                inputs: vec![MediaKind::Image],
                ..Limits::default()
            },
            quality: METERED_QUALITY,
            ..endpoint(METERED_IMAGE_TO_VIDEO_ENDPOINT, Capability::ImageToVideo)
        },
    ]
}

/// The Endpoints that take more than a prompt and a first image.
fn steered() -> [EndpointDescriptor; 6] {
    let follows = |id, camera| EndpointDescriptor {
        capabilities: vec![Capability::TextToVideo, Capability::ImageToVideo],
        limits: Limits {
            camera,
            ..Limits::default()
        },
        ..endpoint(id, Capability::TextToVideo)
    };
    let pictures = vec![
        Capability::TextToImage,
        Capability::TextToVideo,
        Capability::ImageToVideo,
    ];
    let moves = CameraForm::Moves {
        named: CAMERA_MOVES.into(),
        several: false,
    };
    [
        follows(CAMERA_PATH_ENDPOINT, CameraForm::Path { lens: true }),
        follows(CAMERA_MOVES_ENDPOINT, moves),
        EndpointDescriptor {
            capabilities: pictures.clone(),
            limits: Limits {
                characters: CharacterLimits {
                    most: 2,
                    images_each: 3,
                    images: 4,
                    fewest_each: 1,
                    least_side: 0,
                    longest: None,
                    needed: false,
                },
                ..Limits::default()
            },
            ..endpoint(CHARACTERS_ENDPOINT, Capability::TextToImage)
        },
        EndpointDescriptor {
            capabilities: vec![Capability::TextToImage, Capability::TextToVideo],
            limits: Limits {
                characters: CharacterLimits {
                    most: 1,
                    images_each: 2,
                    images: 2,
                    fewest_each: 2,
                    least_side: 0,
                    longest: None,
                    needed: true,
                },
                ..Limits::default()
            },
            // Of two that take a Character, the one that takes more is chosen.
            quality: QUALITY - 0.1,
            ..endpoint(CHARACTER_VIEWS_ENDPOINT, Capability::TextToImage)
        },
        EndpointDescriptor {
            capabilities: pictures.clone(),
            limits: Limits {
                controls: ControlLimits {
                    images: ControlKind::ALL.into(),
                    videos: ControlKind::ALL.into(),
                    most: 2,
                    strength: Some(StrengthRange {
                        min: Millionths::ZERO,
                        max: Millionths::from_millionths(2_000_000).expect("in range"),
                        auto: CONTROL_STRENGTH,
                    }),
                    ..ControlLimits::default()
                },
                ..Limits::default()
            },
            ..endpoint(CONTROL_MAPS_ENDPOINT, Capability::TextToImage)
        },
        EndpointDescriptor {
            capabilities: pictures,
            limits: Limits {
                refuses: vec![[RequestPart::FirstImage, RequestPart::ControlMaps]],
                controls: ControlLimits {
                    images: vec![ControlKind::Depth, ControlKind::Edges],
                    videos: vec![ControlKind::Depth, ControlKind::Edges],
                    most: 1,
                    needed: true,
                    ..ControlLimits::default()
                },
                ..Limits::default()
            },
            // Second to the one above for a map that both take.
            quality: QUALITY - 0.1,
            ..endpoint(LAYOUT_ENDPOINT, Capability::TextToImage)
        },
    ]
}

/// The Endpoints that make music and foley.
fn music_and_foley() -> [EndpointDescriptor; 2] {
    let limited = |id, capability, [min, max]: [i64; 2], (cents, per)| EndpointDescriptor {
        limits: Limits {
            durations: Durations::Between {
                min: Rational::whole(min),
                max: Rational::whole(max),
                step: None,
            },
            instrumental: capability == Capability::TextToMusic,
            ..Limits::default()
        },
        price: Some(Price::new(Usd::from_cents(cents), per, PRICED_ON)),
        ..endpoint(id, capability)
    };
    [
        limited(
            MUSIC_ENDPOINT,
            Capability::TextToMusic,
            [SHORTEST_MUSIC, LONGEST_MUSIC],
            (10, PriceUnit::StartedMinute),
        ),
        limited(
            FOLEY_ENDPOINT,
            Capability::VideoToAudio,
            [0, LONGEST_FOLEY],
            (2, PriceUnit::OutputSecond),
        ),
    ]
}

/// The Endpoints that make 3D media.
fn making_three_d() -> [EndpointDescriptor; 3] {
    use ThreeDKind::{Mesh, Splat};
    let [fewest, most] = THREE_D_SIDES;
    let making = |id, kind, views: &[SideView], pbr_materials, cents| EndpointDescriptor {
        limits: Limits {
            three_d: ThreeDLimits {
                kinds: vec![kind],
                views: views.to_vec(),
                pbr_materials,
            },
            picture: PictureLimits {
                sides: Some(SideRange { fewest, most }),
                ..PictureLimits::default()
            },
            ..Limits::default()
        },
        price: Some(Price::new(
            Usd::from_cents(cents),
            PriceUnit::Job,
            PRICED_ON,
        )),
        ..endpoint(id, Capability::ImageTo3D)
    };
    [
        making(MESH_ENDPOINT, Mesh, &[], true, 30),
        making(MESH_OF_VIEWS_ENDPOINT, Mesh, &SideView::ALL, false, 20),
        making(SPLAT_ENDPOINT, Splat, &[], false, 10),
    ]
}

/// The Endpoints that sync lips, have a still talk, or generate video driven
/// by sound.
fn moving_lips() -> [EndpointDescriptor; 3] {
    let between = |min, max| Durations::Between {
        min: Rational::whole(min),
        max: Rational::whole(max),
        step: None,
    };
    let limited = |id, capability, cents, limits| EndpointDescriptor {
        limits,
        price: Some(Price::new(
            Usd::from_cents(cents),
            PriceUnit::OutputSecond,
            PRICED_ON,
        )),
        ..endpoint(id, capability)
    };
    let shape = |(width, height)| Aspect::new(width, height).expect("no side is 0");
    [
        limited(
            LIP_SYNC_ENDPOINT,
            Capability::LipSync,
            5,
            Limits {
                durations: between(0, LONGEST_LIP_SYNC),
                sound: between(SHORTEST_LIP_SYNC_SOUND, LONGEST_LIP_SYNC_SOUND),
                ..Limits::default()
            },
        ),
        limited(
            TALKING_VIDEO_ENDPOINT,
            Capability::TalkingVideo,
            10,
            Limits {
                sound: between(SHORTEST_TALKING, LONGEST_TALKING),
                picture: PictureLimits {
                    shapes: Some(ShapeRange {
                        narrowest: shape(TALKING_SHAPES[0]),
                        widest: shape(TALKING_SHAPES[1]),
                    }),
                    sides: Some(SideRange {
                        fewest: TALKING_SIDES[0],
                        most: TALKING_SIDES[1],
                    }),
                    shorter_side: None,
                },
                ..Limits::default()
            },
        ),
        EndpointDescriptor {
            capabilities: vec![Capability::TextToVideo, Capability::ImageToVideo],
            ..limited(
                DRIVING_AUDIO_ENDPOINT,
                Capability::TextToVideo,
                5,
                Limits {
                    driving_audio: DrivingAudio::Needed,
                    sound: between(SHORTEST_DRIVING, LONGEST_DRIVING),
                    camera: CameraForm::Path { lens: true },
                    characters: CharacterLimits {
                        most: 2,
                        images_each: 3,
                        images: 4,
                        fewest_each: 1,
                        least_side: 0,
                        longest: None,
                        needed: false,
                    },
                    ..Limits::default()
                },
            )
        },
    ]
}

/// The Endpoints that speak, without the one of another Model.
fn speaking() -> [EndpointDescriptor; 2] {
    let limited = |id, speech| EndpointDescriptor {
        limits: Limits {
            speech,
            ..Limits::default()
        },
        ..endpoint(id, Capability::TextToSpeech)
    };
    let by_reference = SpeechLimits {
        references: SPEECH_REFERENCES,
        ..SpeechLimits::default()
    };
    let in_own_voices = SpeechLimits {
        languages: ["en", "es"].map(str::to_owned).into(),
        longest_text: Some(LONGEST_TEXT),
        words: true,
        ..own_voices()
    };
    let price = Price::new(
        Usd::from_cents(10),
        PriceUnit::ThousandCharacters,
        PRICED_ON,
    );
    [
        limited(SPEECH_ENDPOINT, by_reference),
        EndpointDescriptor {
            price: Some(price),
            ..limited(VOICES_ENDPOINT, in_own_voices)
        },
    ]
}

/// What an Endpoint takes that speaks in the test Provider's own voices.
fn own_voices() -> SpeechLimits {
    SpeechLimits {
        own_voices: Some(VoiceSet::default()),
        ..SpeechLimits::default()
    }
}

/// `endpoint` with [`OTHER_MODEL`], for two cents a Job.
fn of_other_model(endpoint: EndpointDescriptor) -> EndpointDescriptor {
    EndpointDescriptor {
        model: ModelId(OTHER_MODEL.to_owned()),
        price: Some(Price::new(Usd::from_cents(2), PriceUnit::Job, PRICED_ON)),
        ..endpoint
    }
}

impl Provider for TestProvider {
    fn id(&self) -> ProviderId {
        ProviderId(PROVIDER.to_owned())
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        let mut endpoints = vec![
            endpoint(ENDPOINT, Capability::TextToVideo),
            endpoint(TEXT_TO_IMAGE_ENDPOINT, Capability::TextToImage),
            endpoint(IMAGE_TO_VIDEO_ENDPOINT, Capability::ImageToVideo),
        ];
        if self.config.metered {
            endpoints.extend(metered());
        }
        if self.config.other_model {
            let video = endpoint(OTHER_MODEL_ENDPOINT, Capability::TextToVideo);
            endpoints.push(of_other_model(video));
        }
        if self.config.steered {
            endpoints.extend(steered());
        }
        if self.config.faces {
            let free = |id, capability| EndpointDescriptor {
                est_cost_usd: 0.0,
                price: None,
                // Whoever asks for made-up faces wants no real Model's say.
                quality: 1.0,
                ..endpoint(id, capability)
            };
            endpoints.push(free(FACE_DETECTION_ENDPOINT, Capability::FaceDetection));
            endpoints.push(EndpointDescriptor {
                same_person: Some(SAME_PERSON),
                ..free(FACE_EMBEDDING_ENDPOINT, Capability::FaceEmbedding)
            });
        }
        if self.config.sounds {
            endpoints.push(endpoint(
                SOUND_EFFECT_ENDPOINT,
                Capability::TextToSoundEffect,
            ));
            endpoints.extend(music_and_foley());
            endpoints.extend(moving_lips());
            endpoints.extend(speaking());
            endpoints.push(EndpointDescriptor {
                price: Some(Price::new(
                    Usd::from_cents(1),
                    PriceUnit::OutputSecond,
                    PRICED_ON,
                )),
                ..endpoint(ALIGNMENT_ENDPOINT, Capability::Alignment)
            });
        }
        if self.config.three_d {
            endpoints.extend(making_three_d());
        }
        if self.config.sounds && self.clones.is_some() {
            let mut clone = endpoint(VOICE_CLONE_ENDPOINT, Capability::VoiceClone);
            clone.limits.speech = SpeechLimits {
                references: CLONE_REFERENCES,
                ..own_voices()
            };
            clone.price = Some(Price::new(Usd::from_cents(5), PriceUnit::Job, PRICED_ON));
            endpoints.push(clone);
        }
        if self.config.sounds && self.config.other_model {
            let mut speech = endpoint(OTHER_MODEL_VOICES_ENDPOINT, Capability::TextToSpeech);
            speech.limits.speech = own_voices();
            endpoints.push(of_other_model(speech));
        }
        for endpoint in &mut endpoints {
            endpoint.local = !self.config.cloud;
        }
        endpoints
    }

    fn can_resume(&self) -> bool {
        !self.config.forgetful
    }

    fn cloner(&self) -> Option<&dyn VoiceCloner> {
        self.clones.as_ref().map(|clones| clones as _)
    }

    fn voice_directory(&self) -> Option<&dyn VoiceDirectory> {
        self.config.sounds.then_some(self as _)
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
        Box::pin(self.cancel_job(job))
    }
}

impl VoiceDirectory for TestProvider {
    fn list_voices(&self) -> ProviderFuture<'_, Result<Vec<ReadyMadeVoice>, JobFailure>> {
        Box::pin(async move {
            let voice = |id: &str, name: &str, description: &str| ReadyMadeVoice {
                voice: ProviderVoice {
                    provider: ProviderId(PROVIDER.to_owned()),
                    set: None,
                    voice_id: id.to_owned(),
                },
                name: name.to_owned(),
                description: Some(description.to_owned()),
                has_sample: true,
            };
            Ok(vec![
                voice("test-voice", "Ada", "Warm studio voice"),
                voice("test-voice-two", "Bram", "Dry narrator voice"),
            ])
        })
    }

    fn fetch_sample<'a>(
        &'a self,
        voice: &'a ProviderVoice,
        dir: &'a Path,
    ) -> ProviderFuture<'a, Result<PathBuf, JobFailure>> {
        Box::pin(async move {
            if voice.provider.0 != PROVIDER || voice.set.is_some() {
                return Err(JobFailure::new(
                    FailureKind::InvalidRequest,
                    "that voice doesn't belong to the test Provider",
                ));
            }
            let freq = match voice.voice_id.as_str() {
                "test-voice" => 440.0_f32,
                "test-voice-two" => 523.25_f32,
                other => {
                    return Err(JobFailure::new(
                        FailureKind::InvalidRequest,
                        format!("there is no test voice {other:?}"),
                    ));
                }
            };
            tokio::fs::create_dir_all(dir)
                .await
                .map_err(|error| JobFailure::other(format!("cannot create sample dir: {error}")))?;
            let path = dir.join(format!("test-{}.wav", voice.voice_id));
            let wav = sine_wav(freq, 44_100, 22_050);
            tokio::fs::write(&path, wav).await.map_err(|error| {
                JobFailure::other(format!("cannot write test voice sample: {error}"))
            })?;
            Ok(path)
        })
    }
}

/// Builds a tiny valid 16-bit mono PCM WAV file containing a sine tone.
fn sine_wav(freq_hz: f32, sample_rate: u32, samples: u32) -> Vec<u8> {
    let data_bytes = samples * 2;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..samples {
        let t = i as f32 / sample_rate as f32;
        let sample = (t * freq_hz * std::f32::consts::TAU).sin() * 0.25;
        out.extend_from_slice(&((sample * i16::MAX as f32) as i16).to_le_bytes());
    }
    out
}
