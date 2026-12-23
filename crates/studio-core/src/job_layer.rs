//! The Job layer (ADR-0004, ADR-0019): it drives Provider Jobs async on the
//! one tokio runtime it owns, while the worker that asked for a Job blocks
//! until the Job is terminal. A Job's outputs are ingested byte-exact into
//! the project's bundle before the Job counts as succeeded. Jobs live only
//! in memory in M1; durable Jobs come with M3.

use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use tempfile::TempDir;

use crate::asset;
use crate::blobs::BlobStore;
use crate::exec::{ExecError, MediaRef, Supervisor, Value};
use crate::jobs::{
    CancelSignal, JobId, JobInput, JobOutput, JobPhase, JobRequest, JobStatus, JobWorkspace,
    PhaseSink,
};
use crate::media::{Frame, MediaReader, MediaWriter};
use crate::preview::{FrameStreamId, PreviewSink};
use crate::providers::{EndpointDescriptor, Provider, ProviderError, ProviderRegistry};
use crate::services::Services;
use crate::time::Rational;

/// How long the Job layer first waits between polls of a running Job. The
/// wait doubles while the Job reports no new progress, up to the longest.
const FIRST_POLL_WAIT: Duration = Duration::from_millis(10);
const LONGEST_POLL_WAIT: Duration = Duration::from_millis(500);
/// How often a worker waiting on a Job checks whether its Run was cancelled.
const CANCEL_CHECK: Duration = Duration::from_millis(20);

pub(crate) struct JobLayer {
    /// Taken only on drop.
    runtime: Option<tokio::runtime::Runtime>,
    providers: Arc<ProviderRegistry>,
    media_reader: Arc<dyn MediaReader>,
    media_writer: Arc<dyn MediaWriter>,
    previews: Arc<dyn PreviewSink>,
}

/// What the Job's task tells the worker waiting on it.
enum Update {
    Submitted(JobId),
    Progress(f32, Option<JobPhase>),
    Previewed(FrameStreamId, Rational),
    /// The Job is terminal, or could not be submitted or polled. The
    /// workspace comes back with it, to ingest from.
    Finished(Result<JobStatus, ProviderError>, TempDir),
}

/// What a Job says of itself while it runs, on its way to the worker waiting
/// on it. It lives as long as the Job's task.
struct News {
    updates: mpsc::Sender<Update>,
    last: Mutex<Standing>,
}

/// How far a Job is, as last told.
#[derive(Clone, Copy, Default, PartialEq)]
struct Standing {
    /// `None` until a poll gave it.
    progress: Option<f32>,
    phase: Option<JobPhase>,
}

impl News {
    /// Sends `update`. The worker may have stopped waiting, and then nobody
    /// is told.
    fn send(&self, update: Update) {
        let _ = self.updates.send(update);
    }

    /// The Job is `progress` of the way through. Says whether that is news.
    fn progress(&self, progress: f32) -> bool {
        self.tell(|standing| standing.progress = Some(progress))
    }

    /// Tells the worker where the Job stands after `change`, if that is
    /// anywhere new, and says whether it is.
    fn tell(&self, change: impl FnOnce(&mut Standing)) -> bool {
        // Held while sending, so updates arrive in order. No panic leaves
        // the standing half-changed.
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let before = *last;
        change(&mut last);
        let moved = *last != before;
        if moved {
            self.send(Update::Progress(last.progress.unwrap_or(0.0), last.phase));
        }
        moved
    }
}

/// The sinks of a Job's workspace. A Provider may keep the workspace for as
/// long as it likes, so they don't keep the [`News`]: once the Job is over,
/// or its task is gone, what they hear goes nowhere.
struct Reports {
    news: Weak<News>,
    previews: Arc<dyn PreviewSink>,
}

impl PhaseSink for Reports {
    fn enter(&self, phase: JobPhase) {
        if let Some(news) = self.news.upgrade() {
            news.tell(|standing| standing.phase = Some(phase));
        }
    }
}

impl PreviewSink for Reports {
    fn open_stream(&self) -> FrameStreamId {
        self.previews.open_stream()
    }

    fn push(&self, stream: FrameStreamId, frame: &Frame) {
        self.previews.push(stream, frame);
        if let Some(news) = self.news.upgrade() {
            news.send(Update::Previewed(stream, frame.pts));
        }
    }
}

impl JobLayer {
    /// A Job layer over the Providers, media and previews of `services`.
    pub(crate) fn new(services: &Services) -> std::io::Result<JobLayer> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("studio-jobs")
            .enable_io()
            .enable_time()
            .build()?;
        Ok(JobLayer {
            runtime: Some(runtime),
            providers: services.providers.clone(),
            media_reader: services.media_reader.clone(),
            media_writer: services.media_writer.clone(),
            previews: services.previews.clone(),
        })
    }

    /// Submits `request` to `endpoint` and blocks until the Job is terminal,
    /// telling `supervisor` as it goes. A succeeded Job's outputs are
    /// ingested into `blobs` before this returns them. Once `supervisor` is
    /// cancelled this submits nothing, or stops waiting, and returns
    /// [`ExecError::Cancelled`]; a submitted Job runs on to its end.
    pub(crate) fn run(
        &self,
        endpoint: &EndpointDescriptor,
        request: JobRequest,
        blobs: &BlobStore,
        supervisor: &dyn Supervisor,
    ) -> Result<Vec<Value>, ExecError> {
        let provider = self.provider(endpoint)?;
        let inputs = inputs(blobs, request.inputs())?;
        let dir = blobs.workspace().map_err(|error| {
            ExecError::failed(format!("cannot make the Job a workspace: {error}"))
        })?;
        let (updates, waiting) = mpsc::channel();
        let news = Arc::new(News {
            updates,
            last: Mutex::default(),
        });
        let reports = Arc::new(Reports {
            news: Arc::downgrade(&news),
            previews: self.previews.clone(),
        });
        let workspace = JobWorkspace {
            dir: dir.path().to_owned(),
            inputs,
            media_reader: self.media_reader.clone(),
            media_writer: self.media_writer.clone(),
            previews: reports.clone(),
            phases: reports,
            // Never set: a submitted Job runs on to its end.
            cancel: CancelSignal::default(),
        };
        let endpoint = endpoint.clone();
        if !supervisor.commit_to_job() {
            return Err(ExecError::Cancelled);
        }
        self.runtime().spawn(async move {
            let status = drive(&*provider, &endpoint, &request, &workspace, &news).await;
            news.send(Update::Finished(status, dir));
        });
        loop {
            if supervisor.is_cancelled() {
                return Err(ExecError::Cancelled);
            }
            match waiting.recv_timeout(CANCEL_CHECK) {
                Ok(Update::Submitted(job)) => supervisor.submitted(&job),
                Ok(Update::Progress(progress, phase)) => supervisor.progress(progress, phase),
                Ok(Update::Previewed(stream, pts)) => supervisor.previewed(stream, pts),
                Ok(Update::Finished(status, dir)) => {
                    return finish(status, dir.path(), blobs, &*self.media_reader);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(ExecError::failed("the Job stopped without a result"));
                }
            }
        }
    }

    /// Runs `call`, a call to a Provider outside any Job, on the runtime and
    /// blocks until it is done. `None` if the call panicked.
    pub(crate) fn call<T: Send + 'static>(
        &self,
        call: impl Future<Output = T> + Send + 'static,
    ) -> Option<T> {
        let (done, waiting) = mpsc::channel();
        self.runtime().spawn(async move {
            // Whoever asked is still waiting below.
            let _ = done.send(call.await);
        });
        waiting.recv().ok()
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

/// Each of `media` as a file, which is its blob in `blobs`.
fn inputs(blobs: &BlobStore, media: Vec<&MediaRef>) -> Result<Vec<JobInput>, ExecError> {
    media
        .into_iter()
        .map(|media| {
            let file = blobs.path(&media.blob);
            if !file.is_file() {
                return Err(ExecError::failed(format!(
                    "the project no longer has the Job's input {}",
                    media.blob
                )));
            }
            Ok(JobInput {
                media: media.clone(),
                file,
            })
        })
        .collect()
}

/// Submits the Job and polls it until it is terminal, reporting each step.
async fn drive(
    provider: &dyn Provider,
    endpoint: &EndpointDescriptor,
    request: &JobRequest,
    workspace: &JobWorkspace,
    news: &News,
) -> Result<JobStatus, ProviderError> {
    let job = provider.submit(endpoint, request, workspace).await?;
    news.send(Update::Submitted(job.id.clone()));
    let mut wait = FIRST_POLL_WAIT;
    loop {
        match provider.poll(&job, workspace).await? {
            JobStatus::Running { progress } => {
                wait = if news.progress(progress.clamp(0.0, 1.0)) {
                    FIRST_POLL_WAIT
                } else {
                    (wait * 2).min(LONGEST_POLL_WAIT)
                };
                tokio::time::sleep(wait).await;
            }
            terminal => return Ok(terminal),
        }
    }
}

/// A terminal Job's result: a succeeded Job's outputs, its files ingested.
fn finish(
    status: Result<JobStatus, ProviderError>,
    workspace: &Path,
    blobs: &BlobStore,
    reader: &dyn MediaReader,
) -> Result<Vec<Value>, ExecError> {
    let outputs = match status {
        Ok(JobStatus::Succeeded { outputs }) => outputs,
        Ok(JobStatus::Failed(failure)) => {
            return Err(ExecError::Failed {
                reason: format!("the Job failed: {failure}"),
                failure: failure.kind,
            });
        }
        // The engine asked for no cancel, so the Node did not get its result.
        Ok(JobStatus::Cancelled) => {
            return Err(ExecError::failed("the Job was cancelled at the Provider"));
        }
        Ok(JobStatus::Running { .. }) => unreachable!("drive returns only terminal statuses"),
        Err(error) => {
            return Err(ExecError::Failed {
                reason: format!("the Provider did not finish the Job: {error}"),
                failure: error.kind(),
            });
        }
    };
    outputs
        .into_iter()
        .map(|output| match output {
            JobOutput::File(file) => ingest(&file, workspace, blobs, reader).map(Value::Media),
            JobOutput::Value(Value::Media(_)) => Err(ExecError::failed(
                "the Job reported media by reference instead of as a file",
            )),
            JobOutput::Value(value) => Ok(value),
        })
        .collect()
}

/// Ingests the output `file`, which must be in `workspace`.
fn ingest(
    file: &Path,
    workspace: &Path,
    blobs: &BlobStore,
    reader: &dyn MediaReader,
) -> Result<MediaRef, ExecError> {
    if !file.starts_with(workspace) {
        return Err(ExecError::failed(format!(
            "the Job reported an output outside its workspace: {}",
            file.display()
        )));
    }
    let ingested = asset::ingest(blobs, reader, file)
        .map_err(|error| ExecError::failed(format!("cannot ingest the Job's output: {error}")))?;
    Ok(MediaRef {
        blob: ingested.blob,
        spec: ingested.spec,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blobs::BlobHash;
    use crate::media::{ImageSpec, MediaSpec};

    fn image(blob: BlobHash) -> MediaRef {
        MediaRef {
            blob,
            spec: MediaSpec::Image(ImageSpec {
                width: 2,
                height: 2,
                codec: "png".to_owned(),
            }),
        }
    }

    #[test]
    fn a_jobs_inputs_are_files_holding_the_media_its_request_names() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let source = dir.path().join("still.png");
        std::fs::write(&source, b"a still").unwrap();
        let still = image(BlobHash::of(b"a still"));
        assert!(blobs.copy_in(&source, &still.blob).unwrap());

        let found = inputs(&blobs, vec![&still]).unwrap();

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].media, still);
        assert_eq!(std::fs::read(&found[0].file).unwrap(), b"a still");
        let gone = image(BlobHash::of(b"gone"));
        assert!(matches!(
            inputs(&blobs, vec![&still, &gone]),
            Err(ExecError::Failed { .. })
        ));
    }
}
