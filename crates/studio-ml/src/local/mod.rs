//! The local Provider: Models that run on this machine, in this process
//! (ADR-0004, ADR-0022). Each build of a Model's weights is an Endpoint of
//! its own (ADR-0023).
//!
//! A Job runs on one blocking thread. Each device computes for one Job at a
//! time, as a Model takes all of it, and the others wait their turn. On a GPU
//! a Model stays loaded for the next Job until something else needs the
//! memory. On a CPU a Job lets go of it at the end: loading takes a fraction
//! of the time a Model then works there, and its memory is everybody's.

mod boxes;
mod catalog;
mod chatterbox;
mod decoder;
mod depth;
mod depth_anything;
mod devices;
mod dwpose;
mod gguf;
mod graph;
mod kept_depths;
mod onnx;
mod picture;
mod pictures;
mod quantized;
mod queue;
mod residents;
mod sface;
mod speech;
mod tensors;
mod yunet;
mod z_image;

use std::cell::Cell;
use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use studio_core::{
    CancelOutcome, CancelSignal, EndpointDescriptor, FailureKind, JobFailure, JobHandle, JobId,
    JobInput, JobOutput, JobPhase, JobRequest, JobStatus, JobWorkspace, MediaError, MediaRef,
    Provider, ProviderError, ProviderFuture, ProviderId, WeightError, WeightProgress, WeightStore,
};
use tokio::sync::watch;

use crate::weights::{Lease, Store};
pub(crate) use catalog::manifests;
use catalog::{Build, Network};
#[cfg(feature = "test-provider")]
pub(crate) use chatterbox::format_of as speech_format;
#[cfg(feature = "test-provider")]
pub(crate) use depth_anything::Shape as DepthShape;
use devices::Compute;
pub use devices::Devices;
use queue::Turn;
use residents::TooLarge;
#[cfg(feature = "test-provider")]
pub(crate) use z_image::Shape as ZImageShape;
#[cfg(feature = "test-provider")]
pub(crate) use z_image::noise;

/// The local Provider's id.
pub const PROVIDER: &str = "local";
/// Depth Anything V2-Small as its publisher released it, in 32-bit floats:
/// `Capability::DepthEstimation` of an image or a video.
pub const DEPTH_ANYTHING_V2_SMALL: &str = "local/depth-anything-v2-small";
/// YuNet as OpenCV publishes it, with a free input size:
/// `Capability::FaceDetection` of an image or a video.
pub const YUNET: &str = "local/yunet";
/// SFace as OpenCV publishes it: `Capability::FaceEmbedding`.
pub const SFACE: &str = "local/sface";
/// DWPose-l as its publisher released it for ONNX, with its person detector:
/// `Capability::PoseEstimation` of an image or a video.
pub const DWPOSE: &str = "local/dwpose-l";
/// Z-Image-Turbo in the 16-bit floats it was trained in:
/// `Capability::TextToImage` on a GPU.
pub const Z_IMAGE_TURBO_BF16: &str = "local/z-image-turbo-bf16";
/// The same Model with its numbers quantized to about 8 bits.
pub const Z_IMAGE_TURBO_Q8_0: &str = "local/z-image-turbo-q8_0";
/// The same with about 4 bits for most.
pub const Z_IMAGE_TURBO_Q4_K: &str = "local/z-image-turbo-q4_k";
/// The builds of that Model, the largest first.
pub const Z_IMAGE_TURBO: [&str; 3] = [Z_IMAGE_TURBO_BF16, Z_IMAGE_TURBO_Q8_0, Z_IMAGE_TURBO_Q4_K];

/// Chatterbox Turbo with its numbers quantized to about 4 bits:
/// `Capability::TextToSpeech` on a CPU.
pub const CHATTERBOX_TURBO_Q4: &str = "local/chatterbox-turbo-q4";
/// The same Model in 16-bit floats, on an NVIDIA GPU.
pub const CHATTERBOX_TURBO_FP16: &str = "local/chatterbox-turbo-fp16";
/// Chatterbox Multilingual, whose language network has its numbers quantized to
/// about 4 bits: `Capability::TextToSpeech` on a CPU.
pub const CHATTERBOX_MULTILINGUAL_Q4: &str = "local/chatterbox-multilingual-q4";
/// The same Model with that network in 16-bit floats, on an NVIDIA GPU.
pub const CHATTERBOX_MULTILINGUAL_FP16: &str = "local/chatterbox-multilingual-fp16";

/// How long a poll waits for a Job to finish before it says how far it is.
const POLL: Duration = Duration::from_millis(50);
/// How much of a Job's progress its download counts for, if it has one. It
/// takes far longer than the Model then does.
const DOWNLOAD_SHARE: f32 = 0.9;

/// Runs Jobs on this machine, with the weights in a [`Store`].
pub struct LocalProvider {
    weights: Arc<Store>,
    devices: Devices,
    builds: Vec<Arc<Build>>,
    /// In the ids of its Jobs, to tell them from other instances' Jobs.
    instance: u32,
    next_job: AtomicU64,
    jobs: Mutex<HashMap<JobId, Job>>,
}

/// A Job this instance runs, or ran and wasn't told to forget.
#[derive(Clone)]
struct Job {
    cancel: CancelSignal,
    status: watch::Receiver<JobStatus>,
}

impl Job {
    /// How it ended, once it has.
    async fn end(mut self) -> JobStatus {
        let ended = self.status.wait_for(JobStatus::is_terminal).await;
        // Its thread says how it ended before it goes, even if it panicked.
        ended.map_or_else(|_| lost("its thread is gone"), |status| status.clone())
    }
}

fn lost(why: &str) -> JobStatus {
    JobStatus::Failed(JobFailure::other(format!("the Model stopped: {why}")))
}

impl LocalProvider {
    /// Serves the builds whose manifests `weights` has, on `devices`.
    pub fn new(weights: Arc<Store>, devices: Devices) -> LocalProvider {
        let mut builds = catalog::builds();
        let known = |build: &Build| weights.manifests().contains(&build.manifest);
        builds.retain(known);
        LocalProvider {
            weights,
            devices,
            builds: builds.into_iter().map(Arc::new).collect(),
            // A new `RandomState` has new random keys.
            instance: RandomState::new().hash_one(()) as u32,
            next_job: AtomicU64::new(1),
            jobs: Mutex::default(),
        }
    }

    fn jobs(&self) -> MutexGuard<'_, HashMap<JobId, Job>> {
        self.jobs
            .lock()
            .expect("no poisoning: nothing panics holding it")
    }

    fn job(&self, handle: &JobHandle) -> Result<Job, ProviderError> {
        let job = self.jobs().get(&handle.id).cloned();
        job.ok_or_else(|| ProviderError::UnknownJob {
            job: handle.id.clone(),
        })
    }

    async fn submit_job(
        &self,
        endpoint: &EndpointDescriptor,
        request: &JobRequest,
        workspace: &JobWorkspace,
    ) -> Result<JobHandle, ProviderError> {
        let mut builds = self.builds.iter();
        let build = builds.find(|build| build.endpoint.id == endpoint.id);
        let build = build.ok_or_else(|| ProviderError::UnknownEndpoint {
            endpoint: endpoint.id.clone(),
        })?;
        if !build.endpoint.offers(request.capability()) {
            return Err(ProviderError::Unsupported {
                reason: format!("{} does not offer {}", endpoint.id, request.capability()),
            });
        }
        if let (Network::ZImage(model), JobRequest::TextToImage { frame_size, .. }) =
            (&build.network, request)
        {
            picture::takes(model, *frame_size)?;
        }
        // Routing asks for this too, but not on behalf of every caller.
        let compute = self.devices.for_needs(&build.endpoint.devices);
        let compute = compute.ok_or_else(|| ProviderError::Unsupported {
            reason: format!("this machine has no device that {} can run on", endpoint.id),
        })?;
        if workspace.cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let number = self.next_job.fetch_add(1, Ordering::Relaxed);
        let id = JobId(format!("local-{:08x}-{number}", self.instance));
        let (tell, status) = watch::channel(JobStatus::Running { progress: 0.0 });
        let task = Task {
            build: build.clone(),
            weights: self.weights.clone(),
            compute: compute.clone(),
            request: request.clone(),
            workspace: workspace.clone(),
            output: workspace.dir.join(&id.0),
            tell: tell.clone(),
            before_model: Cell::new(0.0),
        };
        let working = tokio::task::spawn_blocking(move || task.run());
        tokio::spawn(async move {
            let status = working.await.unwrap_or_else(|error| {
                // Such as a bug in the Model's code.
                lost(&error.to_string())
            });
            tell.send_replace(status);
        });
        let cancel = workspace.cancel.clone();
        self.jobs().insert(id.clone(), Job { cancel, status });
        // Nothing outside this process could find the Job again.
        Ok(JobHandle::new(id, ()))
    }

    async fn poll_job(&self, handle: &JobHandle) -> Result<JobStatus, ProviderError> {
        let job = self.job(handle)?;
        let status = job.status.clone();
        let ended = tokio::time::timeout(POLL, job.end()).await;
        Ok(ended.unwrap_or_else(|_| status.borrow().clone()))
    }

    async fn cancel_job(&self, handle: &JobHandle) -> Result<CancelOutcome, ProviderError> {
        let job = self.job(handle)?;
        job.cancel.cancel();
        Ok(match job.end().await {
            JobStatus::Cancelled => CancelOutcome::Honoured,
            _ => CancelOutcome::NotHonoured,
        })
    }
}

impl Provider for LocalProvider {
    fn id(&self) -> ProviderId {
        ProviderId(PROVIDER.to_owned())
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        let builds = self.builds.iter();
        builds.map(|build| build.endpoint.clone()).collect()
    }

    /// Its Jobs run in this process and go with it.
    fn can_resume(&self) -> bool {
        false
    }

    /// The engine is to hold none back: a Job that downloads its weights
    /// would keep one waiting whose weights are here. They take turns once
    /// they have them.
    fn jobs_at_once(&self) -> Option<u32> {
        None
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
        _: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobStatus, ProviderError>> {
        Box::pin(self.poll_job(job))
    }

    fn cancel<'a>(
        &'a self,
        job: &'a JobHandle,
    ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>> {
        Box::pin(self.cancel_job(job))
    }

    /// A Job that still runs goes with its thread.
    fn forget(&self, job: &JobHandle) {
        self.jobs().remove(&job.id);
    }
}

/// Why a Job made nothing.
#[derive(Debug)]
enum NoResult {
    Cancelled,
    Failed(JobFailure),
}

impl From<JobFailure> for NoResult {
    fn from(failure: JobFailure) -> NoResult {
        NoResult::Failed(failure)
    }
}

impl From<candle_core::Error> for NoResult {
    fn from(error: candle_core::Error) -> NoResult {
        let said = error.to_string();
        if is_out_of_memory(&said) {
            let reason = format!("the device ran out of memory: {said}");
            return JobFailure::new(FailureKind::OutOfMemory, reason).into();
        }
        JobFailure::other(format!("the Model could not run: {said}")).into()
    }
}

/// Whether what candle `said` is that a device has no memory left. It has no
/// error of its own for that, and hands on the words of the device.
fn is_out_of_memory(said: &str) -> bool {
    [
        // CUDA, by its error code and by its description of it.
        "OUT_OF_MEMORY",
        "out of memory",
        // Metal, for a buffer it can't make and for work that needed too much.
        "Failed to create metal resource: Buffer",
        "Insufficient Memory",
    ]
    .iter()
    .any(|sign| said.contains(sign))
}

impl From<TooLarge> for NoResult {
    fn from(error: TooLarge) -> NoResult {
        JobFailure::new(FailureKind::OutOfMemory, error.to_string()).into()
    }
}

/// Why a network that is told of its steps gave nothing.
#[derive(Debug)]
pub(crate) enum Stopped {
    /// Whoever hears of the steps wanted no more of them.
    Cancelled,
    Failed(candle_core::Error),
}

impl From<candle_core::Error> for Stopped {
    fn from(error: candle_core::Error) -> Stopped {
        Stopped::Failed(error)
    }
}

impl From<Stopped> for NoResult {
    fn from(stopped: Stopped) -> NoResult {
        match stopped {
            Stopped::Cancelled => NoResult::Cancelled,
            Stopped::Failed(error) => error.into(),
        }
    }
}

/// A failure of the request itself.
fn invalid(reason: impl Into<String>) -> JobFailure {
    JobFailure::new(FailureKind::InvalidRequest, reason)
}

fn unreadable(media: &MediaRef, error: &MediaError) -> JobFailure {
    invalid(format!("the input {}: {error}", media.blob))
}

/// One Job, as its thread runs it.
struct Task {
    build: Arc<Build>,
    weights: Arc<Store>,
    /// The device it computes on.
    compute: Arc<Compute>,
    request: JobRequest,
    workspace: JobWorkspace,
    /// Where its output goes, but for the extension.
    output: PathBuf,
    tell: watch::Sender<JobStatus>,
    /// The progress it had made when its Model could start.
    before_model: Cell<f32>,
}

impl Task {
    fn run(&self) -> JobStatus {
        match self.make() {
            Ok(outputs) => JobStatus::Succeeded { outputs },
            Err(NoResult::Cancelled) => JobStatus::Cancelled,
            Err(NoResult::Failed(failure)) => JobStatus::Failed(failure),
        }
    }

    fn make(&self) -> Result<Vec<JobOutput>, NoResult> {
        let weights = self.weights()?;
        // Not before its weights are there: a download holds up nobody.
        let _turn = self.wait_for_turn()?;
        self.workspace.phases.enter(JobPhase::Running);
        let made = match (&self.build.network, &self.request) {
            (Network::Depth(shape), JobRequest::DepthEstimation { media }) => {
                depth::estimate(self, *shape, &weights, media)
            }
            (
                Network::ZImage(model),
                JobRequest::TextToImage {
                    prompt,
                    frame_size,
                    seed,
                    ..
                },
            ) => picture::make(self, model, &weights, (prompt, *frame_size, *seed)),
            (Network::YuNet, JobRequest::FaceDetection { media }) => {
                yunet::detect(self, &weights, media)
            }
            (Network::SFace, JobRequest::FaceEmbedding { crop, landmarks }) => {
                sface::embed(self, &weights, crop, landmarks)
            }
            (Network::DwPose, JobRequest::PoseEstimation { media }) => {
                dwpose::estimate(self, &weights, media)
            }
            (
                Network::Chatterbox { kind, working },
                JobRequest::TextToSpeech {
                    text,
                    voice,
                    language,
                    seed,
                },
            ) => {
                let line = speech::Line {
                    text,
                    language: language.as_deref(),
                    voice,
                    seed: *seed,
                };
                speech::speak(self, (*kind, *working), &weights, &line)
            }
            (_, other) => {
                Err(JobFailure::other(format!("nothing here runs {}", other.capability())).into())
            }
        };
        if let Err(NoResult::Failed(JobFailure {
            kind: Some(FailureKind::OutOfMemory),
            ..
        })) = &made
        {
            // Others may use the device as well, so the next Job starts from
            // nothing. That this can fail too is for the next Job to find.
            self.compute.residents.clear();
            let _ = self.compute.device.synchronize();
        }
        made
    }

    /// The Model's weights, held for as long as the Job runs. Every Job on
    /// this machine gets them here. If they are missing it downloads them, or
    /// fails if that isn't allowed or agreed to.
    fn weights(&self) -> Result<Lease, NoResult> {
        let (store, manifest) = (&self.weights, &self.build.manifest);
        let open = || store.open(manifest, &self.workspace.cancel);
        let opened = match open() {
            Err(WeightError::NotDownloaded { .. })
                if store.lets_jobs_download() && store.consent_gap(manifest).is_closed() =>
            {
                self.download()?;
                open()
            }
            opened => opened,
        };
        opened.map_err(|error| match error {
            WeightError::Cancelled => NoResult::Cancelled,
            // It names the Endpoint, and says how to get them.
            WeightError::NotDownloaded { .. } => {
                JobFailure::new(FailureKind::NotDownloaded, error.to_string()).into()
            }
            _ => JobFailure::other(error.to_string()).into(),
        })
    }

    /// Downloads the Model's weights, or waits for whoever is doing that and
    /// carries on if they stop. What it has when the Job is cancelled is kept
    /// for the next one.
    fn download(&self) -> Result<(), NoResult> {
        let mut highest = None;
        let mut watch = |WeightProgress { done, total }: WeightProgress| {
            if highest.is_none() {
                self.workspace.phases.enter(JobPhase::DownloadingWeights);
            }
            // A file that has to start afresh takes nothing back.
            let share = DOWNLOAD_SHARE * done as f32 / total.max(1) as f32;
            let progress = highest.map_or(share, |highest: f32| highest.max(share));
            if highest != Some(progress) {
                highest = Some(progress);
                self.progress(progress);
            }
            match self.workspace.cancel.is_cancelled() {
                true => ControlFlow::Break(()),
                false => ControlFlow::Continue(()),
            }
        };
        let downloaded = self.weights.download(&self.build.manifest, &mut watch);
        downloaded.map_err(|error| match error {
            WeightError::Cancelled => NoResult::Cancelled,
            error => JobFailure::new(
                FailureKind::NotDownloaded,
                format!("the Model's weights could not be downloaded: {error}"),
            )
            .into(),
        })?;
        self.before_model.set(highest.unwrap_or(0.0));
        Ok(())
    }

    /// Waits until the device has done all Jobs that came before. A busy
    /// device never fails a Job.
    fn wait_for_turn(&self) -> Result<Turn<'_>, NoResult> {
        let phases = &self.workspace.phases;
        let wait = || phases.enter(JobPhase::WaitingForDevice);
        self.compute.queue.enter(|| self.go_on(), wait)
    }

    /// Fails once nobody wants the Job any more. Every step asks.
    fn go_on(&self) -> Result<(), NoResult> {
        match self.workspace.cancel.is_cancelled() {
            true => Err(NoResult::Cancelled),
            false => Ok(()),
        }
    }

    /// The file of `media`, one of its inputs.
    fn input(&self, media: &MediaRef) -> Result<&JobInput, JobFailure> {
        let mut inputs = self.workspace.inputs.iter();
        inputs
            .find(|input| input.media == *media)
            .ok_or_else(|| invalid(format!("the workspace lacks the input {}", media.blob)))
    }

    /// Says that the Model is `progress` of the way through its work.
    fn model_progress(&self, progress: f32) {
        let before = self.before_model.get();
        self.progress(before + (1.0 - before) * progress);
    }

    /// Says that the Job is `progress` of the way through.
    fn progress(&self, progress: f32) {
        self.tell.send_replace(JobStatus::Running { progress });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words are those of candle-metal-kernels 0.11.1 and of the driver.
    #[test]
    fn a_full_device_is_told_from_any_other_error() {
        let kind = |said: &str| {
            let error = candle_core::Error::Msg(said.to_owned()).bt();
            match NoResult::from(error) {
                NoResult::Failed(failure) => failure.kind,
                NoResult::Cancelled => panic!("nobody cancelled it"),
            }
        };
        for said in [
            "Failed to create metal resource: Buffer",
            "Command buffer had following error: Insufficient Memory \
             (00000008:kIOGPUCommandBufferCallbackErrorOutOfMemory)",
            "DriverError(CUDA_ERROR_OUT_OF_MEMORY, \"out of memory\")",
        ] {
            assert_eq!(kind(said), Some(FailureKind::OutOfMemory), "{said}");
        }
        assert_eq!(kind("shape mismatch in matmul"), None);
    }
}
