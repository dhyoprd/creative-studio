//! Seeing a submitted Job through (ADR-0004): polling its Provider until the
//! Job is over, keeping what it made, and writing what became of it into the
//! ledger. It is the same whether the Job was submitted just now or by an
//! engine that has since stopped, and whether or not anybody listens.

use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Duration;

use tempfile::TempDir;

use crate::analysis::JobAnalysis;
use crate::asset::{self, Readers};
use crate::blobs::BlobStore;
use crate::cache::{NodeCache, identify_a_person};
use crate::cloning::JobCloning;
use crate::error::Error;
use crate::exec::{ExecError, MediaRef, Value, Values};
use crate::fallback::JobError;
use crate::fitting::kind_name;
use crate::image_to_3d::ThreeDKind;
use crate::job_cancel::{CLOSING_PATIENCE, Cancelling};
use crate::job_slots::{LONGEST_PAUSE, Slot};
use crate::jobs::{
    FailureKind, JobFailure, JobHandle, JobInput, JobOutput, JobPhase, JobRequest, JobStatus,
    JobWorkspace, PhaseSink,
};
use crate::ledger::{JobChange, JobEnd, JobRecordId};
use crate::live_jobs::{LiveJob, LiveJobs};
use crate::media::{Frame, MediaWriter};
use crate::model::ProjectId;
use crate::models::WeightNews;
use crate::money::Usd;
use crate::node_types::{CostClass, PortDecl};
use crate::owner::Owner;
use crate::preview::{FrameStreamId, PreviewSink};
use crate::providers::EndpointId;
use crate::providers::{Provider, ProviderError};
use crate::words::WordTimings;
use crate::writer::WriterClient;
use std::sync::atomic::{AtomicBool, Ordering};

/// How long to wait between polls of a running Job at first. The wait doubles
/// while the Job reports no new progress, up to the longest.
const FIRST_POLL_WAIT: Duration = Duration::from_millis(10);
const LONGEST_POLL_WAIT: Duration = Duration::from_millis(500);
/// The same between polls that fail, and between cancels that do.
pub(crate) const FIRST_TROUBLE_WAIT: Duration = Duration::from_millis(250);
pub(crate) const LONGEST_TROUBLE_WAIT: Duration = Duration::from_secs(60);

/// Where a Job's result goes, and where the Job is recorded.
#[derive(Clone)]
pub(crate) struct JobHome {
    pub(crate) blobs: BlobStore,
    /// None for a Node executed outside any project, whose Jobs are neither
    /// recorded nor cached.
    pub(crate) project: Option<JobProject>,
}

#[derive(Clone)]
pub(crate) struct JobProject {
    pub(crate) id: ProjectId,
    /// The Shot or Cue being Run. None for a Job no Run submits.
    pub(crate) owner: Option<Owner>,
    /// The analysis that submits it, if one does.
    pub(crate) analysis: Option<JobAnalysis>,
    /// What it clones, if it clones a Voice.
    pub(crate) cloning: Option<JobCloning>,
    pub(crate) writer: WriterClient,
    pub(crate) cache: Arc<NodeCache>,
}

/// A Job's place in its project's ledger.
#[derive(Clone)]
pub(crate) struct LedgerEntry {
    pub(crate) writer: WriterClient,
    pub(crate) id: JobRecordId,
}

impl LedgerEntry {
    /// Writes `change`, waiting until it is durable. Says whether it is: a
    /// ledger that can't be written, such as that of a closed project, still
    /// has the Job as it stood, which the next engine to open it acts on.
    pub(crate) fn write(&self, change: JobChange) -> bool {
        match self.writer.change_job(self.id, change) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(job = %self.id, %error, "cannot write to the Job ledger");
                false
            }
        }
    }

    /// Writes `change` as [`LedgerEntry::write`] does, for the Job `live`. Its
    /// end is preceded by what its Provider charged for it and, if it was
    /// given up, by the request to cancel it: a Job can stop before whoever
    /// asks its Provider has written that.
    pub(crate) fn write_for(&self, live: &LiveJob, change: JobChange) -> bool {
        if matches!(change, JobChange::Ended(_)) {
            if live.is_cancelled() {
                self.write(JobChange::CancelRequested);
            }
            if let Some(usd) = live.charged() {
                self.write(JobChange::Charged(usd));
            }
        }
        self.write(change)
    }
}

/// What every Job's workspace offers its Provider.
#[derive(Clone)]
pub(crate) struct Desk {
    pub(crate) readers: Readers,
    pub(crate) media_writer: Arc<dyn MediaWriter>,
    pub(crate) previews: Arc<dyn PreviewSink>,
    pub(crate) weights: WeightNews,
}

/// A Job's own folder, deleted with this, and what its Provider gets.
pub(crate) struct Workspace {
    _dir: TempDir,
    pub(crate) given: JobWorkspace,
}

impl Workspace {
    /// A new folder in `blobs` for `live`, which works from `inputs`. Its
    /// `endpoint` is given when it is submitted: a Job picked up again runs
    /// elsewhere, and downloads no weights.
    pub(crate) fn new(
        desk: &Desk,
        blobs: &BlobStore,
        live: &Arc<LiveJob>,
        endpoint: Option<EndpointId>,
        inputs: Vec<JobInput>,
    ) -> std::io::Result<Workspace> {
        let dir = blobs.workspace()?;
        let reports = Arc::new(Reports {
            job: Arc::downgrade(live),
            previews: desk.previews.clone(),
            endpoint,
            weights: desk.weights.clone(),
            downloading: AtomicBool::new(false),
        });
        let given = JobWorkspace {
            dir: dir.path().to_owned(),
            inputs,
            media_reader: desk.readers.media.clone(),
            media_writer: desk.media_writer.clone(),
            previews: reports.clone(),
            phases: reports,
            cancel: live.signal.clone(),
        };
        Ok(Workspace { _dir: dir, given })
    }
}

/// The sinks of a Job's workspace. A Provider may keep the workspace for as
/// long as it likes, so they don't keep the Job: once it is over, what they
/// hear goes nowhere.
struct Reports {
    job: Weak<LiveJob>,
    previews: Arc<dyn PreviewSink>,
    endpoint: Option<EndpointId>,
    weights: WeightNews,
    /// Whether the Job is downloading weights.
    downloading: AtomicBool,
}

impl Reports {
    fn downloads(&self, now: bool) {
        let before = self.downloading.swap(now, Ordering::SeqCst);
        if let Some(endpoint) = &self.endpoint
            && before
            && !now
        {
            self.weights.download_over(endpoint);
        }
    }
}

impl Drop for Reports {
    /// The Job may have stopped in the middle of a download.
    fn drop(&mut self) {
        self.downloads(false);
    }
}

impl PhaseSink for Reports {
    fn enter(&self, phase: JobPhase) {
        self.downloads(phase == JobPhase::DownloadingWeights);
        if let Some(job) = self.job.upgrade() {
            job.phase(phase);
        }
    }

    fn charged(&self, usd: f64) {
        let Some(job) = self.job.upgrade() else {
            return;
        };
        match Usd::charged(usd) {
            Some(usd) => job.charge(usd),
            None => tracing::warn!(usd, "a Provider reported an unusable cost for a Job"),
        }
    }

    fn asked_to_wait(&self, wait: Duration) {
        if let Some(job) = self.job.upgrade() {
            job.ask_to_wait(wait);
        }
    }
}

impl PreviewSink for Reports {
    fn open_stream(&self) -> FrameStreamId {
        self.previews.open_stream()
    }

    fn push(&self, stream: FrameStreamId, frame: &Frame) {
        self.previews.push(stream, frame);
        if let Some(job) = self.job.upgrade() {
            job.previewed(stream, frame.pts);
        }
    }
}

/// A submitted Job and all it takes to see it through.
pub(crate) struct Watch {
    pub(crate) provider: Arc<dyn Provider>,
    /// Whether its Endpoint runs on this machine.
    pub(crate) local: bool,
    pub(crate) handle: JobHandle,
    /// Where its Node puts its outputs, in order.
    pub(crate) ports: Vec<PortDecl>,
    pub(crate) asked: Asked,
    /// Whether it makes a clone ([`JobRequest::makes_clone`]).
    pub(crate) makes_clone: bool,
    pub(crate) live: Arc<LiveJob>,
    pub(crate) home: JobHome,
    pub(crate) entry: Option<LedgerEntry>,
    /// Whether the ledger has the handle.
    pub(crate) stored: bool,
    pub(crate) desk: Desk,
    /// The one it was submitted with. A resumed Job gets a new one.
    pub(crate) workspace: Option<Workspace>,
    /// Why the Provider can't be asked for now, as the ledger has it.
    pub(crate) trouble: Option<JobFailure>,
    /// Its place among the Jobs its Provider runs at once.
    pub(crate) slot: Slot,
}

/// What a poll comes to.
enum Polled {
    Running(f32),
    Made(Vec<JobOutput>),
    /// The Job is over without a result.
    Ended(JobEnd, ExecError),
    /// The poll says nothing about the Job, which may still be running and
    /// billed. It is polled again.
    Trouble(JobFailure),
}

/// What became of a finished Job's outputs.
enum Kept {
    /// Ingested, and in the cache every project shares, unless it identifies
    /// a person: then only this open project has it, as it should be.
    ForGood(Values),
    /// Ingested, but only this open project can find them.
    InMemory(Values),
    /// They aren't what the Node makes.
    Refused(String),
    /// They can't be stored for now.
    NotYet(String),
}

impl Watch {
    /// Sees the Job through on the current runtime, and ends it in `jobs`.
    /// The ledger has its last state before any listener is told.
    pub(crate) async fn see_through(self, jobs: Arc<LiveJobs>) {
        let (live, entry) = (self.live.clone(), self.entry.clone());
        let (provider, handle) = (self.provider.clone(), self.handle.clone());
        let cancelling = Cancelling {
            provider: provider.clone(),
            handle: handle.clone(),
            live: live.clone(),
            entry: entry.clone(),
        };
        let mut cancelling = tokio::spawn(cancelling.run(jobs.clone()));
        let result = match tokio::spawn(self.run()).await {
            Ok(result) => result,
            Err(_) => {
                // The adapter panicked, which says nothing about the Job.
                let reason = "the Job stopped without a result";
                let end = JobEnd::Unknown(JobFailure::other(reason));
                if let Some(entry) = entry.clone() {
                    let live = live.clone();
                    blocking(move || entry.write_for(&live, JobChange::Ended(end))).await;
                }
                Err(ExecError::failed(reason).into())
            }
        };
        if live.is_left() {
            // There are no more polls to say how a cancelled Job ended.
            let confirmed = tokio::time::timeout(CLOSING_PATIENCE, &mut cancelling).await;
            if let (Ok(Ok(true)), Some(entry)) = (confirmed, entry) {
                let (live, end) = (live.clone(), JobChange::Ended(JobEnd::Cancelled));
                blocking(move || entry.write_for(&live, end)).await;
            }
        }
        cancelling.abort();
        provider.forget(&handle);
        jobs.end(&live, result);
    }

    async fn run(mut self) -> Result<Values, JobError> {
        let live = self.live.clone();
        let mut wait = FIRST_POLL_WAIT;
        let mut trouble_wait = FIRST_TROUBLE_WAIT;
        loop {
            let polled = tokio::select! {
                biased;
                () = live.left() => return Err(self.leave().await.into()),
                polled = self.poll() => polled,
            };
            let (trouble, hopeless) = match polled {
                Polled::Running(progress) => {
                    self.wait_for(live.cancel_trouble()).await;
                    trouble_wait = FIRST_TROUBLE_WAIT;
                    wait = if live.progress(progress.clamp(0.0, 1.0)) {
                        FIRST_POLL_WAIT
                    } else {
                        (wait * 2).min(LONGEST_POLL_WAIT)
                    };
                    tokio::select! {
                        () = live.left() => {}
                        () = live.nudged() => {}
                        () = tokio::time::sleep(wait) => {}
                    }
                    continue;
                }
                Polled::Made(outputs) => match self.keep(outputs).await {
                    Kept::ForGood(outputs) => {
                        self.write(JobChange::Ended(JobEnd::Succeeded)).await;
                        return Ok(outputs);
                    }
                    Kept::InMemory(outputs) => {
                        self.keep_for_next_time().await;
                        return Ok(outputs);
                    }
                    Kept::Refused(reason) => {
                        let end = JobEnd::Failed(JobFailure::other(reason.clone()));
                        self.write(JobChange::Ended(end)).await;
                        return Err(ExecError::failed(reason).into());
                    }
                    Kept::NotYet(reason) => (JobFailure::other(reason), true),
                },
                Polled::Ended(end, error) => {
                    let (on, billed) = (&live.order.endpoint, live.billed());
                    let error = match &end {
                        // It certainly is over: its Provider says so.
                        JobEnd::Failed(why) => JobError::ended(error, why, on, self.local, billed),
                        _ => error.into(),
                    };
                    self.write(JobChange::Ended(end)).await;
                    return Err(error);
                }
                Polled::Trouble(trouble) => {
                    let hopeless = !passes(trouble.kind);
                    (trouble, hopeless)
                }
            };
            self.wait_for(Some(trouble.clone())).await;
            if hopeless {
                live.let_down(&ExecError::Failed {
                    reason: format!("the Job is waiting: {trouble}"),
                    failure: trouble.kind,
                });
            }
            let asked = live.take_asked_to_wait();
            if trouble.kind == Some(FailureKind::Overloaded) {
                self.slot.turned_away(asked);
            }
            let wait = trouble_wait.max(asked.unwrap_or_default().min(LONGEST_PAUSE));
            tokio::select! {
                () = live.left() => {}
                // Whoever needs it now shouldn't wait out the last failure.
                () = live.nudged() => {}
                () = tokio::time::sleep(wait) => {}
            }
            trouble_wait = (trouble_wait * 2).min(LONGEST_TROUBLE_WAIT);
        }
    }

    async fn poll(&mut self) -> Polled {
        if self.workspace.is_none() {
            match Workspace::new(&self.desk, &self.home.blobs, &self.live, None, Vec::new()) {
                Ok(workspace) => self.workspace = Some(workspace),
                Err(error) => {
                    let reason = format!("cannot make the Job a workspace: {error}");
                    return Polled::Trouble(JobFailure::other(reason));
                }
            }
        }
        let workspace = self.workspace.as_ref().expect("made above");
        read(self.provider.poll(&self.handle, &workspace.given).await)
    }

    /// Records that the Provider can't be asked about the Job, or to cancel
    /// it, because of `trouble` or, without any, that it can be. The same news
    /// twice is written once.
    async fn wait_for(&mut self, trouble: Option<JobFailure>) {
        if self.trouble != trouble {
            self.trouble = trouble.clone();
            self.write(JobChange::Waiting(trouble)).await;
        }
    }

    /// The disk cache can't take the result, which will be gone with the open
    /// project. A Provider that still has it can be asked for it again, so
    /// the Job stays `submitted` for the next engine to pick up.
    async fn keep_for_next_time(&mut self) {
        if self.provider.can_resume() {
            let why = JobFailure::other("its result cannot be written to the cache");
            self.wait_for(Some(why)).await;
        } else {
            self.write(JobChange::Ended(JobEnd::Succeeded)).await;
        }
    }

    /// Writes `change` into the ledger, and the handle first if the ledger
    /// lacks it.
    async fn write(&mut self, change: JobChange) {
        let Some(entry) = self.entry.clone() else {
            return;
        };
        let handle = (!self.stored).then(|| self.handle.clone());
        let live = self.live.clone();
        self.stored |= blocking(move || {
            handle.is_none_or(|handle| entry.write_for(&live, JobChange::Submitted(handle)))
                && entry.write_for(&live, change)
        })
        .await
        .unwrap_or(false);
    }

    /// Ingests and caches what the Job made, or has the project keep the clone.
    async fn keep(&self, outputs: Vec<JobOutput>) -> Kept {
        if self.makes_clone {
            return self.keep_clone(outputs).await;
        }
        let (home, ports, key) = (self.home.clone(), self.ports.clone(), self.live.key);
        let order = self.live.order.clone();
        let readers = self.desk.readers.clone();
        let asked = self.asked.clone();
        let workspace = self.workspace.as_ref().expect("it was polled with one");
        let dir = workspace.given.dir.clone();
        let kept = blocking(move || {
            let values = match collect(outputs, asked, &ports, &dir, &home.blobs, &readers) {
                Ok(values) => values,
                Err(kept) => return kept,
            };
            // It never is on disk, and nobody may ask for it again.
            let is_private = identify_a_person(&values);
            let outputs = order.made(values);
            let cached = home.project.is_none_or(|project| {
                // What a Job makes is expensive, whatever its Node's type.
                project.cache.put(key, CostClass::Expensive, &outputs)
            });
            if cached || is_private {
                Kept::ForGood(outputs.values)
            } else {
                Kept::InMemory(outputs.values)
            }
        });
        let stopped = || Kept::Refused("ingesting the Job's output stopped".to_owned());
        kept.await.unwrap_or_else(stopped)
    }

    async fn keep_clone(&self, outputs: Vec<JobOutput>) -> Kept {
        let made = match <[JobOutput; 1]>::try_from(outputs) {
            Ok([JobOutput::Clone(made)]) if !made.voice_id.trim().is_empty() => made,
            _ => return Kept::Refused("the Job didn't say which voice it made".to_owned()),
        };
        let Some(entry) = self.entry.clone() else {
            return Kept::Refused("there is no project to keep the clone".to_owned());
        };
        let kept = blocking(move || entry.writer.keep_clone(entry.id, made)).await;
        match kept {
            Some(Ok(())) => Kept::ForGood(Values::new()),
            // Its Provider has it, so it is asked for again.
            Some(Err(error)) => Kept::NotYet(format!("cannot keep the clone: {error}")),
            None => Kept::Refused("keeping the clone stopped".to_owned()),
        }
    }

    /// Stops waiting because the project closed. A Job this process runs and
    /// nobody can pick up again stops too.
    async fn leave(&mut self) -> ExecError {
        if !self.stored {
            // The last chance to store the handle. Without it the next engine
            // can't tell what became of the Job.
            self.write(JobChange::Waiting(self.trouble.clone())).await;
        }
        if let Some(workspace) = &self.workspace
            && self.local
            && !self.provider.can_resume()
        {
            workspace.given.cancel.cancel();
        }
        ExecError::failed("the project was closed")
    }
}

/// Runs `work`, which blocks, off the runtime's own threads. `None` if it
/// panicked.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok()
}

/// Whether a poll that failed with `kind` may well work later with nobody
/// doing anything about it. Any other failure is told to the Run, which has
/// nothing to wait for.
fn passes(kind: Option<FailureKind>) -> bool {
    matches!(
        kind,
        None | Some(FailureKind::Unavailable | FailureKind::Overloaded)
    )
}

/// What the answer to a poll says of the Job.
fn read(answer: Result<JobStatus, ProviderError>) -> Polled {
    match answer {
        Ok(JobStatus::Running { progress }) => Polled::Running(progress),
        Ok(JobStatus::Succeeded { outputs }) => Polled::Made(outputs),
        Ok(JobStatus::Failed(failure)) => {
            let error = ExecError::Failed {
                reason: format!("the Job failed: {failure}"),
                failure: failure.kind,
            };
            let end = match failure.kind {
                Some(FailureKind::Expired) => JobEnd::Expired(failure),
                _ => JobEnd::Failed(failure),
            };
            Polled::Ended(end, error)
        }
        Ok(JobStatus::Cancelled) => Polled::Ended(
            JobEnd::Cancelled,
            // Nobody is listening if the engine asked for it, so this is for
            // a Run whose Job was cancelled from elsewhere.
            ExecError::failed("the Job was cancelled at the Provider"),
        ),
        // It says itself that the Job finished.
        Err(ProviderError::Failed(failure)) if failure.kind == Some(FailureKind::Expired) => {
            read(Ok(JobStatus::Failed(failure)))
        }
        Err(ProviderError::Failed(failure)) => Polled::Trouble(failure),
        Err(error @ ProviderError::UnknownJob { .. }) => {
            let reason = error.to_string();
            Polled::Ended(
                JobEnd::Unknown(JobFailure::other(reason.clone())),
                ExecError::failed(reason),
            )
        }
        Err(error) => Polled::Trouble(JobFailure {
            kind: error.kind(),
            reason: error.to_string(),
        }),
    }
}

/// What a Job's request says of its Node's outputs.
#[derive(Debug, Clone, Default)]
pub(crate) struct Asked {
    /// What is put out before the Job's ([`JobRequest::passed_on`]), if anything.
    pub(crate) passed_on: Option<MediaRef>,
    /// Which 3D media any of it has to be ([`JobRequest::three_d`]).
    three_d_kind: Option<ThreeDKind>,
}

impl Asked {
    pub(crate) fn of(request: &JobRequest) -> Asked {
        Asked {
            passed_on: request.passed_on().cloned(),
            three_d_kind: request.three_d().map(|wish| wish.kind),
        }
    }
}

/// The Node's outputs: what is passed on to it, if anything, and then each of
/// the Job's `outputs`, on its port, with files, which must be in `dir`,
/// ingested into `blobs`. Only an optional port may be left empty.
fn collect(
    outputs: Vec<JobOutput>,
    asked: Asked,
    ports: &[PortDecl],
    dir: &Path,
    blobs: &BlobStore,
    readers: &Readers,
) -> Result<Values, Kept> {
    let mut values = Values::new();
    // How long the last sound is.
    let mut heard = None;
    let length = |media: &MediaRef| media.spec.sound().map(|sound| sound.duration);
    let ports = match (asked.passed_on, ports.split_first()) {
        (Some(media), Some((port, rest))) => {
            heard = length(&media);
            values.insert(port.name.clone(), Value::Media(media));
            rest
        }
        _ => ports,
    };
    let needed = ports.iter().rposition(|port| !port.optional);
    let needed = needed.map_or(0, |last| last + 1);
    if outputs.len() < needed {
        return Err(Kept::Refused(format!(
            "the Job made {} outputs, but the Node has {needed} output ports to fill",
            outputs.len(),
        )));
    }
    for (port, output) in ports.iter().zip(outputs) {
        let value = match output {
            JobOutput::File(file) => {
                let media = ingest(&file, dir, blobs, readers)?;
                if let Some(kind) = asked.three_d_kind
                    && media.kind().is_three_d()
                    && media.kind() != kind.media()
                {
                    return Err(Kept::Refused(format!(
                        "the Job made a {}, and the Node asked for a {kind}",
                        kind_name(media.kind())
                    )));
                }
                heard = length(&media).or(heard);
                Value::Media(media)
            }
            JobOutput::Words(words) => {
                let refused = |why: String| {
                    Kept::Refused(format!("the word timings of the Job can't be right: {why}"))
                };
                let length = heard.ok_or_else(|| refused("they are of no sound".to_owned()))?;
                let words = WordTimings::within(words, length);
                Value::Words(words.map_err(|why| refused(why.to_string()))?)
            }
            JobOutput::Clone(_) => {
                return Err(Kept::Refused(
                    "the Job made a clone, and the Node asked for none".to_owned(),
                ));
            }
            JobOutput::Value(Value::Words(_)) => {
                return Err(Kept::Refused(
                    "the Job reported word timings as if they had been checked".to_owned(),
                ));
            }
            JobOutput::Value(Value::Media(_)) => {
                return Err(Kept::Refused(
                    "the Job reported media by reference instead of as a file".to_owned(),
                ));
            }
            JobOutput::Value(value) => value,
        };
        if !value.fits(port.ty) {
            return Err(Kept::Refused(format!(
                "the Job made something else than {} for the output {:?}",
                port.ty, port.name
            )));
        }
        values.insert(port.name.clone(), value);
    }
    Ok(values)
}

/// Ingests the output `file`, which must be in `dir`.
fn ingest(file: &Path, dir: &Path, blobs: &BlobStore, readers: &Readers) -> Result<MediaRef, Kept> {
    if !file.starts_with(dir) {
        return Err(Kept::Refused(format!(
            "the Job reported an output outside its workspace: {}",
            file.display()
        )));
    }
    let ingested = asset::ingest_any(blobs, readers, file).map_err(|error| {
        let reason = format!("cannot ingest the Job's output: {error}");
        match error {
            // Such as a full disk, which says nothing about the output.
            Error::Storage { .. } => Kept::NotYet(reason),
            _ => Kept::Refused(reason),
        }
    })?;
    Ok(MediaRef {
        blob: ingested.blob,
        spec: ingested.spec,
    })
}
