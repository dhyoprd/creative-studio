//! The deterministic test Provider: a real local Provider whose one
//! Endpoint renders procedural frames, so the whole path runs with no keys,
//! network or GPU. Compiled only with the `test-provider` feature.
//!
//! A Job writes the [`Frames`] of its request as FFV1 in Matroska through the workspace's `MediaWriter`, so decoded frames match
//! [`Frames::frame`] bit for bit. Its first [`TestProviderConfig::progress_steps`]
//! polls report progress; the next one finishes it. The polls share the
//! configured latency between them. A prompt containing [`FAIL_MARKER`] makes
//! the Job end `Failed`.

mod frames;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use studio_core::{
    Capability, EndpointDescriptor, EndpointId, JobId, JobRequest, JobStatus, JobWorkspace,
    ModelId, Provider, ProviderError, ProviderFuture, ProviderId,
};

pub use frames::{Frames, MIN_SIDE, Stamp, read_stamp};

use crate::TestProviderConfig;

/// The test Provider's id.
pub const PROVIDER: &str = "test";
/// Its one Endpoint, for `Capability::TextToVideo`.
pub const ENDPOINT: &str = "test/text-to-video";
/// The procedural Model behind it.
pub const MODEL: &str = "test-procedural";
/// The Model's fixed hash. Bump it whenever the frames for the same request change.
pub const MODEL_HASH: &str = "test-procedural-1";
/// A nominal, non-zero cost per Job, so cost estimates are visible.
pub const EST_COST_USD: f32 = 0.01;
/// A fixed quality.
pub const QUALITY: f32 = 0.5;
/// A prompt containing this makes the Job end `Failed`.
pub const FAIL_MARKER: &str = "[test-provider:fail]";

/// The test Provider. Its Jobs live in memory for as long as it does.
#[derive(Debug, Default)]
pub struct TestProvider {
    config: TestProviderConfig,
    next_job: AtomicU64,
    jobs: Mutex<HashMap<JobId, Arc<tokio::sync::Mutex<Job>>>>,
}

/// One submitted Job.
#[derive(Debug)]
struct Job {
    request: JobRequest,
    workspace: JobWorkspace,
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
            ..TestProvider::default()
        }
    }

    fn job(&self, job: &JobId) -> Result<Arc<tokio::sync::Mutex<Job>>, ProviderError> {
        let jobs = self
            .jobs
            .lock()
            .expect("no poisoning: nothing panics holding it");
        jobs.get(job)
            .cloned()
            .ok_or_else(|| ProviderError::UnknownJob { job: job.clone() })
    }

    /// One poll's share of the latency.
    fn pause(&self) -> std::time::Duration {
        self.config.latency / (self.config.progress_steps + 1)
    }

    async fn submit_job(
        &self,
        endpoint: &EndpointDescriptor,
        request: &JobRequest,
        workspace: &JobWorkspace,
    ) -> Result<JobId, ProviderError> {
        if endpoint.id.0 != ENDPOINT {
            return Err(ProviderError::UnknownEndpoint {
                endpoint: endpoint.id.clone(),
            });
        }
        Frames::new(request)?;
        let id = JobId(format!(
            "test-{}",
            self.next_job.fetch_add(1, Ordering::Relaxed) + 1
        ));
        let job = Job {
            request: request.clone(),
            workspace: workspace.clone(),
            steps_reported: 0,
            writing: None,
            outcome: None,
        };
        self.jobs
            .lock()
            .expect("no poisoning: nothing panics holding it")
            .insert(id.clone(), Arc::new(tokio::sync::Mutex::new(job)));
        Ok(id)
    }

    async fn poll_job(&self, id: &JobId) -> Result<JobStatus, ProviderError> {
        let job = self.job(id)?;
        let mut job = job.lock().await;
        if let Some(outcome) = &job.outcome {
            return Ok(outcome.clone());
        }
        if job.writing.is_none() {
            tokio::time::sleep(self.pause()).await;
        }
        if job.steps_reported < self.config.progress_steps {
            let progress = job.steps_reported as f32 / self.config.progress_steps as f32;
            job.steps_reported += 1;
            return Ok(JobStatus::Running { progress });
        }
        let JobRequest::TextToVideo { prompt, .. } = &job.request;
        if prompt.contains(FAIL_MARKER) {
            let failed = JobStatus::Failed {
                reason: format!("the prompt holds {FAIL_MARKER}"),
            };
            job.outcome = Some(failed.clone());
            return Ok(failed);
        }
        if job.writing.is_none() {
            let (request, workspace) = (job.request.clone(), job.workspace.clone());
            let file = workspace.dir.join(format!("{id}.mkv"));
            job.writing = Some(tokio::task::spawn_blocking(move || {
                write(&request, &workspace, file)
            }));
        }
        // Kept in the Job while awaited, so a dropped poll leaves it for the next.
        let writing = job
            .writing
            .as_mut()
            .expect("started above or by an earlier poll");
        let outcome = writing.await.unwrap_or_else(|error| JobStatus::Failed {
            reason: format!("writing the output stopped: {error}"),
        });
        job.writing = None;
        job.outcome = Some(outcome.clone());
        Ok(outcome)
    }
}

/// Renders `request` into `file`, through the workspace's writer.
fn write(request: &JobRequest, workspace: &JobWorkspace, file: PathBuf) -> JobStatus {
    let failed = |reason: String| JobStatus::Failed { reason };
    let generated = match Frames::new(request) {
        Ok(generated) => generated,
        Err(error) => return failed(error.to_string()),
    };
    let written = (|| {
        let mut sink = workspace
            .media_writer
            .create(&file, &generated.encoding())?;
        for frame in generated.iter() {
            sink.write_frame(&frame)?;
        }
        sink.finish()
    })();
    match written {
        Ok(()) => JobStatus::Succeeded {
            outputs: vec![file],
        },
        Err(error) => failed(format!("cannot write the output: {error}")),
    }
}

impl Provider for TestProvider {
    fn id(&self) -> ProviderId {
        ProviderId(PROVIDER.to_owned())
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        vec![EndpointDescriptor {
            id: EndpointId(ENDPOINT.to_owned()),
            provider: self.id(),
            model: ModelId(MODEL.to_owned()),
            model_hash: MODEL_HASH.to_owned(),
            capabilities: vec![Capability::TextToVideo],
            local: true,
            est_cost_usd: EST_COST_USD,
            quality: QUALITY,
        }]
    }

    fn submit<'a>(
        &'a self,
        endpoint: &'a EndpointDescriptor,
        request: &'a JobRequest,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobId, ProviderError>> {
        Box::pin(self.submit_job(endpoint, request, workspace))
    }

    fn poll<'a>(&'a self, job: &'a JobId) -> ProviderFuture<'a, Result<JobStatus, ProviderError>> {
        Box::pin(self.poll_job(job))
    }
}
