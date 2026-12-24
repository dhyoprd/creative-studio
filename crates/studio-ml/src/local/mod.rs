//! The local Provider: Models that run on this machine, in this process
//! (ADR-0004, ADR-0022). Each build of a Model's weights is an Endpoint of
//! its own (ADR-0023).
//!
//! A Job runs on one blocking thread, one Job at a time, as a Model takes
//! every core it can get. It loads its Model and lets go of it at the end:
//! that takes a fraction of the time the Model then works, and leaves its
//! memory free and its weights deletable while nobody needs them.

mod catalog;
mod depth;
mod depth_anything;
mod onnx;
mod pictures;
mod sface;
mod yunet;

use std::cell::Cell;
use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::Duration;

use studio_core::{
    CancelOutcome, CancelSignal, EndpointDescriptor, FailureKind, JobFailure, JobHandle, JobId,
    JobOutput, JobPhase, JobRequest, JobStatus, JobWorkspace, Provider, ProviderError,
    ProviderFuture, ProviderId, WeightError, WeightProgress, WeightStore,
};
use tokio::sync::watch;

use crate::weights::{Lease, Store};
pub(crate) use catalog::manifests;
use catalog::{Build, Network};
#[cfg(feature = "test-provider")]
pub(crate) use depth_anything::Shape;
use depth_anything::Stopped;

/// The local Provider's id.
pub const PROVIDER: &str = "local";
/// Depth Anything V2-Small as its publisher released it, in 32-bit floats:
/// `Capability::DepthEstimation` of an image.
pub const DEPTH_ANYTHING_V2_SMALL: &str = "local/depth-anything-v2-small";
/// YuNet as OpenCV publishes it, with a free input size:
/// `Capability::FaceDetection` of an image or a video.
pub const YUNET: &str = "local/yunet";
/// SFace as OpenCV publishes it: `Capability::FaceEmbedding`.
pub const SFACE: &str = "local/sface";

/// How long a poll waits for a Job to finish before it says how far it is.
const POLL: Duration = Duration::from_millis(50);
/// How much of a Job's progress its download counts for, if it has one. It
/// takes far longer than the Model then does.
const DOWNLOAD_SHARE: f32 = 0.9;
/// How often a Job that waits for another looks up.
const TICK: Duration = Duration::from_millis(10);

/// Runs Jobs on this machine, with the weights in a [`Store`].
pub struct LocalProvider {
    weights: Arc<Store>,
    builds: Vec<Arc<Build>>,
    /// Held by the one Job whose Model is at work.
    slot: Arc<Mutex<()>>,
    /// In the ids of its Jobs, to tell them from other instances' Jobs.
    instance: u32,
    next_job: AtomicU64,
    jobs: Mutex<HashMap<JobId, Job>>,
}

/// A Job this instance runs, or ran.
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
    pub fn new(weights: Arc<Store>) -> LocalProvider {
        LocalProvider {
            weights,
            builds: catalog::builds().into_iter().map(Arc::new).collect(),
            slot: Arc::default(),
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
        if workspace.cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let number = self.next_job.fetch_add(1, Ordering::Relaxed);
        let id = JobId(format!("local-{:08x}-{number}", self.instance));
        let (tell, status) = watch::channel(JobStatus::Running { progress: 0.0 });
        let task = Task {
            build: build.clone(),
            weights: self.weights.clone(),
            slot: self.slot.clone(),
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
        JobFailure::other(format!("the Model could not run: {error}")).into()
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

/// One Job, as its thread runs it.
struct Task {
    build: Arc<Build>,
    weights: Arc<Store>,
    slot: Arc<Mutex<()>>,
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
        let _slot = self.wait_for_slot()?;
        self.workspace.phases.enter(JobPhase::Running);
        match (self.build.network, &self.request) {
            (Network::DepthAnything(shape), JobRequest::DepthEstimation { media }) => {
                depth::estimate(self, &weights, shape, media)
            }
            (Network::YuNet, JobRequest::FaceDetection { media }) => {
                yunet::detect(self, &weights, media)
            }
            (Network::SFace, JobRequest::FaceEmbedding { crop, landmarks }) => {
                sface::embed(self, &weights, crop, landmarks)
            }
            (_, other) => {
                let reason = format!("this Model does no {}", other.capability());
                Err(JobFailure::other(reason).into())
            }
        }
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

    /// Waits until no other Job's Model is at work.
    fn wait_for_slot(&self) -> Result<MutexGuard<'_, ()>, NoResult> {
        let mut waiting = false;
        loop {
            self.go_on()?;
            match self.slot.try_lock() {
                Ok(slot) => return Ok(slot),
                // The Job that panicked is over too.
                Err(TryLockError::Poisoned(slot)) => return Ok(slot.into_inner()),
                Err(TryLockError::WouldBlock) => {
                    if !waiting {
                        self.workspace.phases.enter(JobPhase::WaitingForSlot);
                    }
                    waiting = true;
                    std::thread::sleep(TICK);
                }
            }
        }
    }

    /// Fails once nobody wants the Job any more. Every step asks.
    fn go_on(&self) -> Result<(), NoResult> {
        match self.workspace.cancel.is_cancelled() {
            true => Err(NoResult::Cancelled),
            false => Ok(()),
        }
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
