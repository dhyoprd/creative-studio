//! The Job layer (ADR-0004, ADR-0019): it drives Provider Jobs async on the
//! one tokio runtime it owns, while the worker that asked for a Job blocks
//! until the Job is terminal. A Job's outputs are ingested byte-exact into
//! the project's bundle before the Job counts as succeeded. Jobs live only
//! in memory in M1; durable Jobs come with M3.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use tempfile::TempDir;

use crate::asset;
use crate::blobs::BlobStore;
use crate::exec::{ExecError, MediaRef};
use crate::jobs::{JobId, JobRequest, JobStatus, JobWorkspace};
use crate::media::{MediaReader, MediaWriter};
use crate::providers::{EndpointDescriptor, Provider, ProviderError, ProviderRegistry};
use crate::services::Services;

/// How long the Job layer first waits between polls of a running Job. The
/// wait doubles while the Job reports no new progress, up to the longest.
const FIRST_POLL_WAIT: Duration = Duration::from_millis(10);
const LONGEST_POLL_WAIT: Duration = Duration::from_millis(500);
/// How often a worker waiting on a Job checks whether its Run was cancelled.
const CANCEL_CHECK: Duration = Duration::from_millis(20);

/// What a waiting worker hears about its Job.
pub(crate) trait JobObserver {
    /// The Provider accepted the Job as `job`.
    fn submitted(&self, job: &JobId);
    /// The Job is `progress` of the way through, from 0 to 1.
    fn progress(&self, progress: f32);
}

pub(crate) struct JobLayer {
    /// Taken only on drop.
    runtime: Option<tokio::runtime::Runtime>,
    providers: Arc<ProviderRegistry>,
    media_writer: Arc<dyn MediaWriter>,
}

/// What the Job's task tells the worker waiting on it.
enum Update {
    Submitted(JobId),
    Progress(f32),
    /// The Job is terminal, or could not be submitted or polled. The
    /// workspace comes back with it, to ingest from.
    Finished(Result<JobStatus, ProviderError>, TempDir),
}

impl JobLayer {
    /// A Job layer over the Providers and media writer of `services`.
    pub(crate) fn new(services: &Services) -> std::io::Result<JobLayer> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("studio-jobs")
            .enable_time()
            .build()?;
        Ok(JobLayer {
            runtime: Some(runtime),
            providers: services.providers.clone(),
            media_writer: services.media_writer.clone(),
        })
    }

    /// Submits `request` to `endpoint` and blocks until the Job is terminal,
    /// telling `observer` as it goes. A succeeded Job's outputs are ingested
    /// into `blobs` before this returns them. Once `cancel` is set this
    /// stops waiting and returns [`ExecError::Cancelled`]; the Job itself
    /// runs on to its end.
    pub(crate) fn run(
        &self,
        endpoint: &EndpointDescriptor,
        request: JobRequest,
        blobs: &BlobStore,
        reader: &dyn MediaReader,
        observer: &dyn JobObserver,
        cancel: &AtomicBool,
    ) -> Result<Vec<MediaRef>, ExecError> {
        let provider = self.provider(endpoint)?;
        let dir = blobs.workspace().map_err(|error| {
            ExecError::failed(format!("cannot make the Job a workspace: {error}"))
        })?;
        let workspace = JobWorkspace {
            dir: dir.path().to_owned(),
            media_writer: self.media_writer.clone(),
        };
        let (updates, waiting) = mpsc::channel();
        let endpoint = endpoint.clone();
        self.runtime().spawn(async move {
            let status = drive(&*provider, &endpoint, &request, &workspace, &updates).await;
            // The worker may have stopped waiting; the Job is over either way.
            let _ = updates.send(Update::Finished(status, dir));
        });
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(ExecError::Cancelled);
            }
            match waiting.recv_timeout(CANCEL_CHECK) {
                Ok(Update::Submitted(job)) => observer.submitted(&job),
                Ok(Update::Progress(progress)) => observer.progress(progress),
                Ok(Update::Finished(status, dir)) => {
                    return finish(status, dir.path(), blobs, reader);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(ExecError::failed("the Job stopped without a result"));
                }
            }
        }
    }

    fn provider(&self, endpoint: &EndpointDescriptor) -> Result<Arc<dyn Provider>, ExecError> {
        self.providers
            .providers()
            .iter()
            .find(|p| p.id() == endpoint.provider)
            .cloned()
            .ok_or_else(|| {
                ExecError::failed(format!(
                    "no Provider {} serves the Endpoint {}",
                    endpoint.provider.0, endpoint.id
                ))
            })
    }

    fn runtime(&self) -> &tokio::runtime::Runtime {
        self.runtime.as_ref().expect("taken only on drop")
    }
}

impl Drop for JobLayer {
    fn drop(&mut self) {
        // The last owner may be on an async thread, where a blocking
        // shutdown would panic. Jobs still running are abandoned.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// Submits the Job and polls it until it is terminal, reporting each step.
async fn drive(
    provider: &dyn Provider,
    endpoint: &EndpointDescriptor,
    request: &JobRequest,
    workspace: &JobWorkspace,
    updates: &mpsc::Sender<Update>,
) -> Result<JobStatus, ProviderError> {
    let job = provider.submit(endpoint, request, workspace).await?;
    let _ = updates.send(Update::Submitted(job.clone()));
    let mut reported = None;
    let mut wait = FIRST_POLL_WAIT;
    loop {
        match provider.poll(&job).await? {
            JobStatus::Running { progress } => {
                // Only progress that moved is news.
                let progress = progress.clamp(0.0, 1.0);
                if reported == Some(progress) {
                    wait = (wait * 2).min(LONGEST_POLL_WAIT);
                } else {
                    reported = Some(progress);
                    wait = FIRST_POLL_WAIT;
                    let _ = updates.send(Update::Progress(progress));
                }
                tokio::time::sleep(wait).await;
            }
            terminal => return Ok(terminal),
        }
    }
}

/// A terminal Job's result: a succeeded Job's outputs, each ingested.
fn finish(
    status: Result<JobStatus, ProviderError>,
    workspace: &Path,
    blobs: &BlobStore,
    reader: &dyn MediaReader,
) -> Result<Vec<MediaRef>, ExecError> {
    let outputs = match status {
        Ok(JobStatus::Succeeded { outputs }) => outputs,
        Ok(JobStatus::Failed { reason }) => {
            return Err(ExecError::failed(format!("the Job failed: {reason}")));
        }
        Ok(JobStatus::Running { .. }) => unreachable!("drive returns only terminal statuses"),
        Err(error) => return Err(ExecError::failed(format!("the Provider refused: {error}"))),
    };
    outputs
        .iter()
        .map(|output| {
            if !output.starts_with(workspace) {
                return Err(ExecError::failed(format!(
                    "the Job reported an output outside its workspace: {}",
                    output.display()
                )));
            }
            let ingested = asset::ingest(blobs, reader, output).map_err(|error| {
                ExecError::failed(format!("cannot ingest the Job's output: {error}"))
            })?;
            Ok(MediaRef {
                blob: ingested.blob,
                spec: ingested.spec,
            })
        })
        .collect()
}
