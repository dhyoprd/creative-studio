//! The Job layer (ADR-0004, ADR-0019): it drives Provider Jobs async on the
//! one tokio runtime it owns, while the worker that asked for a Job blocks
//! until there is a result. Every Job of a project is in its ledger before
//! its request is sent, and its Provider's handle before its Run hears of it,
//! so an engine that opens the project later can pick the Job up again.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use crate::blobs::BlobStore;
use crate::cache::copy_media;
use crate::compile::{CacheKey, DagNode};
use crate::exec::{ExecError, MediaRef, Supervisor, Values};
use crate::job_watch::{Desk, JobHome, JobProject, LedgerEntry, Watch, Workspace};
use crate::jobs::{FailureKind, JobFailure, JobHandle, JobInput, JobRequest, JobWorkspace};
use crate::ledger::{AfterRestart, JobChange, JobEnd, NewJob, Unfinished};
use crate::live_jobs::{LiveJob, LiveJobs, Update};
use crate::model::ProjectId;
use crate::node_types::PortDecl;
use crate::providers::{EndpointDescriptor, Provider, ProviderError, ProviderId, ProviderRegistry};
use crate::services::Services;

/// How often a worker waiting on a Job checks whether its Run was cancelled.
const CANCEL_CHECK: Duration = Duration::from_millis(20);
/// How long to wait before each new attempt at a submission the Provider
/// certainly didn't take.
const RETRY_WAITS: [Duration; 3] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
];
/// How long a closing project waits for a submission under way: until its
/// answer is in the ledger, nobody can tell whether there is a Job.
const CLOSING_PATIENCE: Duration = Duration::from_secs(3);

pub(crate) struct JobLayer {
    /// Taken only on drop.
    runtime: Option<tokio::runtime::Runtime>,
    providers: Arc<ProviderRegistry>,
    desk: Desk,
    live: Arc<LiveJobs>,
}

/// What a Node asks of the Job layer.
pub(crate) struct JobOrder<'a> {
    pub(crate) node: &'a DagNode,
    /// The Endpoint Routing chose for the Node.
    pub(crate) endpoint: &'a EndpointDescriptor,
    pub(crate) request: JobRequest,
    /// Where the Node puts the Job's outputs, in order.
    pub(crate) ports: Vec<PortDecl>,
    /// The Job that was already making this Node's outputs, if any, when the
    /// cache was found to lack them.
    pub(crate) live: Option<Arc<LiveJob>>,
}

/// One submission, as often as it is attempted.
struct Submission<'a> {
    provider: &'a Arc<dyn Provider>,
    endpoint: &'a EndpointDescriptor,
    request: &'a JobRequest,
    workspace: &'a JobWorkspace,
    live: &'a LiveJob,
    updates: &'a Sender<Update>,
    news: &'a Receiver<Update>,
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
            desk: Desk {
                media_reader: services.media_reader.clone(),
                media_writer: services.media_writer.clone(),
                previews: services.previews.clone(),
            },
            live: Arc::default(),
        })
    }

    /// The Job in flight that makes what `key` names. Look here before the
    /// cache: a Job leaves only once its result is there.
    pub(crate) fn making(&self, key: &CacheKey) -> Option<Arc<LiveJob>> {
        self.live.making(key)
    }

    /// The Node's outputs from a Job: the one already making them, or else
    /// one submitted now. Blocks until they are ingested into the blobs of
    /// `home` and cached, telling `supervisor` as it goes. Once `supervisor`
    /// is cancelled this submits nothing, or stops waiting, and returns
    /// [`ExecError::Cancelled`]; a project's submitted Job runs on to its
    /// end.
    pub(crate) fn run(
        &self,
        order: JobOrder<'_>,
        home: &JobHome,
        supervisor: &dyn Supervisor,
    ) -> Result<Values, ExecError> {
        let (updates, news) = mpsc::channel();
        let making = || self.making(&order.node.key);
        if let Some(live) = order.live.clone().or_else(making) {
            live.listen(updates);
            let outputs = wait_until_over(&news, supervisor)?;
            // The Job may be another project's.
            copy_media(&outputs, &live.blobs, &home.blobs).map_err(|error| {
                ExecError::failed(format!("cannot take the Job's result: {error}"))
            })?;
            return Ok(outputs);
        }

        let provider = self.provider(&order.endpoint.provider).ok_or_else(|| {
            ExecError::failed(format!(
                "no Provider {} serves the Endpoint {}",
                order.endpoint.provider.0, order.endpoint.id
            ))
        })?;
        let inputs = inputs(&home.blobs, order.request.inputs())?;
        let live = Arc::new(LiveJob::new(
            home.project.as_ref().map(|project| project.id),
            order.node.key,
            home.blobs.clone(),
            provider.can_resume() || order.endpoint.local,
        ));
        let workspace =
            Workspace::new(&self.desk, &home.blobs, &live, inputs).map_err(|error| {
                ExecError::failed(format!("cannot make the Job a workspace: {error}"))
            })?;
        live.listen(updates.clone());
        if !supervisor.commit_to_job() {
            return Err(ExecError::Cancelled);
        }
        if !self.live.admit(&live) {
            return Err(ExecError::failed("the project was closed"));
        }
        let submission = Submission {
            provider: &provider,
            endpoint: order.endpoint,
            request: &order.request,
            workspace: &workspace.given,
            live: &live,
            updates: &updates,
            news: &news,
        };
        let taken = self.submit_recorded(&submission, &order, home, supervisor);
        let (handle, entry, stored) = match taken {
            Ok(taken) => taken,
            Err(error) => {
                self.live.end(&live, Err(error.clone()));
                return Err(error);
            }
        };
        self.live.submitted(&live);
        let cancel = workspace.given.cancel.clone();
        self.see_through(Watch {
            provider,
            local: order.endpoint.local,
            handle,
            ports: order.ports,
            live,
            home: home.clone(),
            entry,
            stored,
            desk: self.desk.clone(),
            workspace: Some(workspace),
            trouble: None,
        });
        let result = wait_until_over(&news, supervisor);
        if result == Err(ExecError::Cancelled) {
            // Only outside a project: a Run's committed Job is seen through.
            cancel.cancel();
        }
        result
    }

    /// Submits the Job with its ledger entry written first, and with the
    /// handle stored before `supervisor` hears of the Job. Returns also the
    /// entry, and whether it has the handle.
    fn submit_recorded(
        &self,
        submission: &Submission<'_>,
        order: &JobOrder<'_>,
        home: &JobHome,
        supervisor: &dyn Supervisor,
    ) -> Result<(JobHandle, Option<LedgerEntry>, bool), ExecError> {
        let record = |project: &JobProject| {
            let job = NewJob {
                shot: project.shot,
                node: Some(order.node.id),
                key: order.node.key,
                endpoint: order.endpoint.clone(),
                request: order.request.clone(),
                ports: order.ports.clone(),
            };
            let id = project.writer.record_job(job).map_err(|error| {
                ExecError::failed(format!(
                    "cannot record the Job, so it was not sent: {error}"
                ))
            })?;
            let writer = project.writer.clone();
            Ok::<_, ExecError>(LedgerEntry { writer, id })
        };
        let entry = home.project.as_ref().map(record).transpose()?;
        let write = |change| entry.as_ref().is_none_or(|entry| entry.write(change));
        match self.submit(submission, supervisor) {
            Ok(handle) => {
                let stored = write(JobChange::Submitted(handle.clone()));
                if stored {
                    supervisor.submitted(&handle.id);
                }
                Ok((handle, entry, stored))
            }
            Err(ProviderError::Cancelled) => {
                write(JobChange::Ended(JobEnd::Cancelled));
                Err(ExecError::Cancelled)
            }
            Err(error) => {
                write(JobChange::Ended(refused(&error)));
                Err(ExecError::Failed {
                    reason: format!("the Provider did not take the Job: {error}"),
                    failure: error.kind(),
                })
            }
        }
    }

    /// Submits the Job, and again for as long as the Provider certainly has
    /// no Job and may take it the next time.
    fn submit(
        &self,
        submission: &Submission<'_>,
        supervisor: &dyn Supervisor,
    ) -> Result<JobHandle, ProviderError> {
        let mut waits = RETRY_WAITS.into_iter();
        loop {
            if submission.live.is_left() {
                return Err(ProviderError::Failed(JobFailure::other(
                    "the project was closed before the Job was sent",
                )));
            }
            let error = match self.attempt(submission, supervisor) {
                Ok(handle) => return Ok(handle),
                Err(error) => error,
            };
            let Some(wait) = waits.next().filter(|_| is_safe_to_retry(&error)) else {
                return Err(error);
            };
            let until = Instant::now() + wait;
            while Instant::now() < until && !submission.live.is_left() {
                if !supervisor.commit_to_job() {
                    // There is no Job, and now nobody wants one.
                    return Err(ProviderError::Cancelled);
                }
                std::thread::sleep(CANCEL_CHECK);
            }
        }
    }

    /// Submits the Job once.
    fn attempt(
        &self,
        submission: &Submission<'_>,
        supervisor: &dyn Supervisor,
    ) -> Result<JobHandle, ProviderError> {
        let provider = submission.provider.clone();
        let endpoint = submission.endpoint.clone();
        let request = submission.request.clone();
        let workspace = submission.workspace.clone();
        let updates = submission.updates.clone();
        self.runtime().spawn(async move {
            let submitted =
                tokio::spawn(async move { provider.submit(&endpoint, &request, &workspace).await });
            // An adapter that panicked may have sent the request.
            let answer = submitted.await.unwrap_or_else(|_| {
                Err(ProviderError::Unanswered {
                    reason: "the submission stopped without an answer".to_owned(),
                })
            });
            let _ = updates.send(Update::Answered(answer));
        });
        match wait_for_news(submission.news, supervisor) {
            Some(Update::Answered(answer)) => answer,
            Some(_) => unreachable!("only the answer ends the wait before there is a Job"),
            None => {
                submission.workspace.cancel.cancel();
                Err(ProviderError::Cancelled)
            }
        }
    }

    /// Picks up the Jobs an earlier engine left in the ledger of `project`,
    /// polling again those their Providers still have. Call it before any Run
    /// of the project can start.
    pub(crate) fn resume(
        &self,
        project: &JobProject,
        blobs: &BlobStore,
        unfinished: Vec<Unfinished>,
    ) {
        for job in unfinished {
            let entry = LedgerEntry {
                writer: project.writer.clone(),
                id: job.record.id,
            };
            let provider = self.provider(&job.provider);
            let can_resume = provider.as_ref().map(|provider| provider.can_resume());
            let cached = project.cache.is_on_disk(&job.record.key);
            let handle = match job.after_restart(can_resume, cached) {
                AfterRestart::Resume(handle) => handle,
                AfterRestart::Wait(reason) => {
                    entry.write(JobChange::Waiting(Some(reason)));
                    continue;
                }
                AfterRestart::End(end) => {
                    entry.write(JobChange::Ended(end));
                    continue;
                }
            };
            let Some(provider) = provider else {
                unreachable!("only a Provider that is here resumes a Job");
            };
            let (id, key) = (Some(project.id), job.record.key);
            let live = Arc::new(LiveJob::new(id, key, blobs.clone(), true));
            self.live.admit(&live);
            self.live.submitted(&live);
            self.see_through(Watch {
                provider,
                local: job.local,
                handle,
                ports: job.ports,
                live,
                home: JobHome {
                    blobs: blobs.clone(),
                    project: Some(project.clone()),
                },
                entry: Some(entry),
                stored: true,
                desk: self.desk.clone(),
                workspace: None,
                trouble: job.record.error,
            });
        }
    }

    /// Stops waiting on the Jobs of `project`, which is closing, without
    /// cancelling any at its Provider. Those `wanted` by another project's
    /// Run go on.
    pub(crate) fn leave(&self, project: ProjectId, wanted: impl Fn(&CacheKey) -> bool) {
        self.live.leave(project, CLOSING_PATIENCE, wanted);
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

    fn see_through(&self, watch: Watch) {
        self.runtime().spawn(watch.see_through(self.live.clone()));
    }

    fn provider(&self, id: &ProviderId) -> Option<Arc<dyn Provider>> {
        let mut providers = self.providers.providers().iter();
        providers.find(|provider| provider.id() == *id).cloned()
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

/// Whether a submission that failed with `error` made no Job for certain, and
/// may work a moment later: the Provider was out of reach or said "not now".
fn is_safe_to_retry(error: &ProviderError) -> bool {
    matches!(
        error,
        ProviderError::Failed(JobFailure {
            kind: Some(FailureKind::Unavailable | FailureKind::Overloaded),
            ..
        })
    )
}

/// How a Job that could not be submitted ended.
fn refused(error: &ProviderError) -> JobEnd {
    match error {
        ProviderError::Unanswered { .. } => JobEnd::Unknown(JobFailure::other(error.to_string())),
        ProviderError::Failed(failure) => JobEnd::Failed(failure.clone()),
        _ => JobEnd::Failed(JobFailure {
            kind: error.kind(),
            reason: error.to_string(),
        }),
    }
}

/// Waits for the end of a Job, or `None` once `supervisor` is cancelled,
/// passing on the rest of the `news`.
fn wait_for_news(news: &Receiver<Update>, supervisor: &dyn Supervisor) -> Option<Update> {
    loop {
        if supervisor.is_cancelled() {
            return None;
        }
        match news.recv_timeout(CANCEL_CHECK) {
            Ok(Update::Progress(progress, phase)) => supervisor.progress(progress, phase),
            Ok(Update::Previewed(stream, pts)) => supervisor.previewed(stream, pts),
            Ok(last @ (Update::Answered(_) | Update::Over(_))) => return Some(last),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                let stopped = ExecError::failed("the Job stopped without a result");
                return Some(Update::Over(Err(stopped)));
            }
        }
    }
}

/// Waits for the outputs of a submitted Job.
fn wait_until_over(
    news: &Receiver<Update>,
    supervisor: &dyn Supervisor,
) -> Result<Values, ExecError> {
    match wait_for_news(news, supervisor) {
        Some(Update::Over(result)) => result,
        Some(_) => unreachable!("a submitted Job was answered already"),
        None => Err(ExecError::Cancelled),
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
