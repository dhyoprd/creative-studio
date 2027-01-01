//! Driving a Provider's Jobs directly, as core's Job layer does: a
//! workspace per Job with the real `studio-media` reader and writer, polled
//! until the Job is terminal.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use studio_core::{
    BlobHash, CancelSignal, Crop, EndpointDescriptor, Frame, FrameRequest, FrameStreamId,
    JobFailure, JobHandle, JobInput, JobOutput, JobPhase, JobRequest, JobStatus, JobWorkspace,
    MediaError, MediaReader, MediaRef, MediaSink, MediaSpec, MediaWriter, PhaseSink, PixelFormat,
    PreviewSink, Provider, ProviderError, Rational, SampleDepth, SampleSink, SoundFormat,
    VideoEncoding,
};
use studio_media::{Decoding, Reader, Writer};
use studio_ml::ProvidersConfig;
use studio_ml::weights::{Store, StoreConfig};
use tempfile::TempDir;

/// The store for a cloud adapter, whose Models need no weights here: nothing
/// makes its folder.
pub fn no_weights(config: &ProvidersConfig) -> Arc<Store> {
    let nowhere = StoreConfig {
        dir: "no-models".into(),
        licences_file: "no-licences.json".into(),
        jobs_download: false,
    };
    Arc::new(Store::new(nowhere, Vec::new(), config))
}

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

    fn create_with_sound(
        &self,
        file: &Path,
        encoding: &VideoEncoding,
        sound: SoundFormat,
    ) -> Result<Box<dyn MediaSink>, MediaError> {
        self.created.lock().unwrap().push(file.to_owned());
        Writer::new().create_with_sound(file, encoding, sound)
    }

    fn create_timed(
        &self,
        file: &Path,
        encoding: &VideoEncoding,
        end: Rational,
    ) -> Result<Box<dyn MediaSink>, MediaError> {
        self.created.lock().unwrap().push(file.to_owned());
        Writer::new().create_timed(file, encoding, end)
    }

    fn create_sound(
        &self,
        file: &Path,
        format: SoundFormat,
        depth: SampleDepth,
    ) -> Result<Box<dyn SampleSink>, MediaError> {
        self.created.lock().unwrap().push(file.to_owned());
        Writer::new().create_sound(file, format, depth)
    }

    fn write_still(&self, file: &Path, frame: &Frame) -> Result<(), MediaError> {
        self.created.lock().unwrap().push(file.to_owned());
        Writer::new().write_still(file, frame)
    }
}

/// What a Job said of itself: the phases it entered, the Frames it showed and
/// what it cost.
#[derive(Default)]
pub struct Reported {
    phases: Mutex<Vec<JobPhase>>,
    previews: Mutex<Vec<Frame>>,
    charges: Mutex<Vec<f64>>,
    waits: Mutex<Vec<Duration>>,
}

impl Reported {
    pub fn phases(&self) -> Vec<JobPhase> {
        self.phases.lock().unwrap().clone()
    }

    pub fn previews(&self) -> Vec<Frame> {
        self.previews.lock().unwrap().clone()
    }

    pub fn charges(&self) -> Vec<f64> {
        self.charges.lock().unwrap().clone()
    }

    /// How long the Provider asked to be left alone, each time it did.
    pub fn waits(&self) -> Vec<Duration> {
        self.waits.lock().unwrap().clone()
    }
}

impl PhaseSink for Reported {
    fn enter(&self, phase: JobPhase) {
        self.phases.lock().unwrap().push(phase);
    }

    fn charged(&self, usd: f64) {
        self.charges.lock().unwrap().push(usd);
    }

    fn asked_to_wait(&self, wait: Duration) {
        self.waits.lock().unwrap().push(wait);
    }
}

impl PreviewSink for Reported {
    fn open_stream(&self) -> FrameStreamId {
        FrameStreamId(1)
    }

    fn push(&self, _: FrameStreamId, frame: &Frame) {
        self.previews.lock().unwrap().push(frame.clone());
    }
}

/// A Job's own folder, its writer and what it reports, kept for as long as
/// the test needs them.
pub struct Workspace {
    _dir: TempDir,
    pub writer: Arc<RecordingWriter>,
    pub reported: Arc<Reported>,
    pub workspace: JobWorkspace,
}

impl Workspace {
    pub fn new() -> Workspace {
        Workspace::with_inputs(&[])
    }

    /// A workspace for a Job that works from the media `files`.
    pub fn with_inputs(files: &[&Path]) -> Workspace {
        let dir = tempfile::tempdir().expect("temporary Job folder");
        let writer = Arc::new(RecordingWriter::default());
        let reported = Arc::new(Reported::default());
        let workspace = JobWorkspace {
            dir: dir.path().to_owned(),
            inputs: files.iter().map(|file| input(file)).collect(),
            media_reader: Arc::new(Reader::new(Decoding::Software)),
            media_writer: writer.clone(),
            previews: reported.clone(),
            phases: reported.clone(),
            cancel: CancelSignal::default(),
        };
        Workspace {
            _dir: dir,
            writer,
            reported,
            workspace,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.workspace.dir
    }

    /// Whether the Job left nothing in its folder.
    pub fn is_empty(&self) -> bool {
        std::fs::read_dir(self.dir()).unwrap().next().is_none()
    }
}

/// `file` as a Job's input.
fn input(file: &Path) -> JobInput {
    JobInput {
        media: media(file),
        file: file.to_owned(),
    }
}

/// The media `file` holds, as a request names it.
pub fn media(file: &Path) -> MediaRef {
    MediaRef {
        blob: BlobHash::of(&std::fs::read(file).expect("read the input")),
        spec: Reader::new(Decoding::Software)
            .probe(file)
            .expect("probe the input"),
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

/// [`run`], also returning the Job's handle.
pub async fn submit_and_finish(
    provider: &dyn Provider,
    endpoint: &EndpointDescriptor,
    request: &JobRequest,
    workspace: &Workspace,
) -> (JobHandle, Vec<JobStatus>) {
    let job = provider
        .submit(endpoint, request, &workspace.workspace)
        .await
        .expect("submit");
    let statuses = finish(provider, &job, workspace).await;
    (job, statuses)
}

/// Polls `job` until it is terminal. Returns every status in order.
pub async fn finish(
    provider: &dyn Provider,
    job: &JobHandle,
    workspace: &Workspace,
) -> Vec<JobStatus> {
    let mut statuses = Vec::new();
    for _ in 0..10_000 {
        let status = provider.poll(job, &workspace.workspace).await;
        let status = status.expect("poll");
        let terminal = status.is_terminal();
        statuses.push(status);
        if terminal {
            return statuses;
        }
    }
    panic!("the Job never finished: {statuses:?}");
}

/// Why `request` fails, whether at its submission or as a Job.
pub async fn failure(
    provider: &dyn Provider,
    endpoint: &EndpointDescriptor,
    request: &JobRequest,
    workspace: &Workspace,
) -> JobFailure {
    let submitted = provider
        .submit(endpoint, request, &workspace.workspace)
        .await;
    match submitted {
        Err(ProviderError::Failed(failure)) => failure,
        Err(other) => panic!("expected a failure, got {other:?}"),
        Ok(job) => match finish(provider, &job, workspace).await.pop() {
            Some(JobStatus::Failed(failure)) => failure,
            other => panic!("expected a failure, got {other:?}"),
        },
    }
}

/// What a Job that must have succeeded made.
pub fn made(statuses: &[JobStatus]) -> &[JobOutput] {
    match statuses.last() {
        Some(JobStatus::Succeeded { outputs }) => outputs,
        other => panic!("expected success, got {other:?}"),
    }
}

/// The output files of a Job that must have succeeded.
pub fn outputs(statuses: &[JobStatus]) -> Vec<PathBuf> {
    let files = made(statuses).iter().filter_map(|output| match output {
        JobOutput::File(file) => Some(file.clone()),
        JobOutput::Value(_) | JobOutput::Words(_) | JobOutput::Clone(_) => None,
    });
    files.collect()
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

/// The file of `crop` of the still `file`, as the engine should cut it.
pub fn cut(file: &Path, crop: Crop) -> Vec<u8> {
    let (_, frames) = decode(file, PixelFormat::Rgb8);
    let whole = &frames[0];
    let lines = whole.data.chunks_exact(whole.width as usize * 3);
    let lines = lines.skip(crop.y as usize).take(crop.height as usize);
    let (from, to) = (crop.x as usize * 3, (crop.x + crop.width) as usize * 3);
    let part = Frame {
        width: crop.width,
        height: crop.height,
        data: lines.flat_map(|line| &line[from..to]).copied().collect(),
        ..whole.clone()
    };
    let dir = tempfile::tempdir().unwrap();
    let cut = dir.path().join("cut.png");
    Writer::new().write_still(&cut, &part).unwrap();
    std::fs::read(cut).unwrap()
}
