//! Driving a Provider's Jobs directly, as core's Job layer will: a
//! workspace per Job with the real `studio-media` writer, polled until the
//! Job is terminal.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use studio_core::{
    EndpointDescriptor, Frame, FrameRequest, JobId, JobRequest, JobStatus, JobWorkspace,
    MediaError, MediaReader, MediaSink, MediaSpec, MediaWriter, PixelFormat, Provider,
    VideoEncoding,
};
use studio_media::{Decoding, Reader, Writer};
use tempfile::TempDir;

/// The real writer, noting every file it was asked to create.
#[derive(Default)]
pub struct RecordingWriter {
    created: Mutex<Vec<PathBuf>>,
}

impl RecordingWriter {
    pub fn created(&self) -> Vec<PathBuf> {
        self.created.lock().unwrap().clone()
    }
}

impl MediaWriter for RecordingWriter {
    fn create(
        &self,
        file: &Path,
        encoding: &VideoEncoding,
    ) -> Result<Box<dyn MediaSink>, MediaError> {
        self.created.lock().unwrap().push(file.to_owned());
        Writer::new().create(file, encoding)
    }
}

/// A Job's own folder and writer, kept for as long as the test needs them.
pub struct Workspace {
    _dir: TempDir,
    pub writer: Arc<RecordingWriter>,
    pub workspace: JobWorkspace,
}

impl Workspace {
    pub fn new() -> Workspace {
        let dir = tempfile::tempdir().expect("temporary Job folder");
        let writer = Arc::new(RecordingWriter::default());
        let workspace = JobWorkspace {
            dir: dir.path().to_owned(),
            media_writer: writer.clone(),
        };
        Workspace {
            _dir: dir,
            writer,
            workspace,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.workspace.dir
    }
}

/// Submits `request` and polls until the Job is terminal. Returns every
/// status in order, the terminal one last.
pub async fn run(
    provider: &dyn Provider,
    endpoint: &EndpointDescriptor,
    request: &JobRequest,
    workspace: &Workspace,
) -> Vec<JobStatus> {
    submit_and_finish(provider, endpoint, request, workspace)
        .await
        .1
}

/// [`run`], also returning the Job's id.
pub async fn submit_and_finish(
    provider: &dyn Provider,
    endpoint: &EndpointDescriptor,
    request: &JobRequest,
    workspace: &Workspace,
) -> (JobId, Vec<JobStatus>) {
    let job = provider
        .submit(endpoint, request, &workspace.workspace)
        .await
        .expect("submit");
    let mut statuses = Vec::new();
    for _ in 0..10_000 {
        let status = provider.poll(&job).await.expect("poll");
        let terminal = status.is_terminal();
        statuses.push(status);
        if terminal {
            return (job, statuses);
        }
    }
    panic!("the Job never finished: {statuses:?}");
}

/// The outputs of a Job that must have succeeded.
pub fn outputs(statuses: &[JobStatus]) -> Vec<PathBuf> {
    match statuses.last() {
        Some(JobStatus::Succeeded { outputs }) => outputs.clone(),
        other => panic!("expected success, got {other:?}"),
    }
}

/// Every frame of `file`, decoded in `format`, and what the reader probed.
pub fn decode(file: &Path, format: PixelFormat) -> (MediaSpec, Vec<Frame>) {
    let mut stream = Reader::new(Decoding::Software)
        .open(file, FrameRequest::new(format))
        .expect("open the output");
    let mut frames = Vec::new();
    while let Some(frame) = stream.next_frame().expect("decode") {
        frames.push(frame);
    }
    (stream.spec().clone(), frames)
}
