//! Analyses: Jobs that belong to no Run, by which the engine looks at media
//! and says what it found (ADR-0006). A client starts one, hears of it by
//! event and can cancel it. It changes no project data, so it bumps no
//! revision and can't be undone.
//!
//! It asks only Endpoints on this machine, whatever the project's Routing
//! Policy says: it looks at people's faces.

use std::collections::BTreeMap;
use std::fmt;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::acceptance::{Clearance, UnknownJobs};
use crate::api::Event;
use crate::blobs::BlobHash;
use crate::character::{CharacterId, CharacterReference, Crop};
use crate::compile::{CacheKey, DagNode};
use crate::crop;
use crate::drift::{CharacterDrift, DriftSource};
use crate::error::Error;
use crate::events::EventBus;
use crate::exec::{ExecError, GivesUp, MediaRef, Supervisor, Value, Values};
use crate::faces::{FaceEmbedding, FaceLandmarks, Faces};
use crate::fallback::{Fallbacks, JobError, NodeOutputs};
use crate::graph::NodeId;
use crate::in_flight::{StopFlag, Stopped};
use crate::job_layer::{JobLayer, JobOrder};
use crate::job_watch::{JobHome, JobProject};
use crate::jobs::{FailureKind, JobPhase, JobRequest};
use crate::ledger::JobRecordId;
use crate::map_frames::failed;
use crate::media::{Frame, FrameRequest, FrameStream, MediaReader, MediaWriter, PixelFormat};
use crate::model::ProjectId;
use crate::node_types::{CostClass, NodeTypeId, NodeVersion, PortDecl, PortType};
use crate::pricing::Estimate;
use crate::providers::{Capability, EndpointDescriptor};
use crate::references::ReferenceNote;
use crate::routing::{Reach, RoutingPolicy};
use crate::samples::{self, Samples};

/// How long a project that closes waits for its analyses to end. They stop
/// between two steps.
const CLOSING_PATIENCE: Duration = Duration::from_secs(10);

/// An analysis's id, unique in its project.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct AnalysisId(pub u64);

impl fmt::Display for AnalysisId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// What an analysis looks at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "of", rename_all = "snake_case")]
pub enum AnalysisSubject {
    /// The references of a Character.
    References { character: CharacterId },
    /// How well some media kept these Characters.
    Drift {
        source: DriftSource,
        characters: Vec<CharacterId>,
    },
}

/// The analysis that a Job is part of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobAnalysis {
    pub id: AnalysisId,
    #[serde(flatten)]
    pub subject: AnalysisSubject,
}

/// How an analysis ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum AnalysisOutcome {
    /// It found something out, if only that there is nothing to find.
    Succeeded { findings: Findings },
    /// It could not be finished, for `reason`. `failure` is what went wrong
    /// with its Job, if that is why and a kind fits.
    Failed {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failure: Option<FailureKind>,
    },
    /// It was cancelled, or its project was closed.
    Cancelled,
}

/// What an analysis found. It identifies nobody.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "of", rename_all = "snake_case")]
pub enum Findings {
    /// Of each of the references that `character` had when the analysis
    /// started, in their order.
    References {
        character: CharacterId,
        references: Vec<ReferenceFindings>,
        /// The same references in the order to send them in, each cut to the
        /// Character's face with some room around it. Those without a face
        /// come last, as they were. It is a suggestion: nothing has it until a
        /// client sets the Character's references to it.
        suggested: Vec<CharacterReference>,
    },
    /// Of each of the Characters that `source` was scored against, as they
    /// were when the analysis started, in the order asked for.
    Drift {
        source: DriftSource,
        characters: Vec<CharacterDrift>,
    },
}

/// What an analysis found of one reference of a Character.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReferenceFindings {
    /// The reference as it was.
    pub reference: CharacterReference,
    /// What its user should know of it. `None` if there is nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<ReferenceNote>,
}

/// One question an analysis answers, as it stood when it was asked.
pub(crate) trait Inquiry: Send + Sync {
    /// What it looks at.
    fn subject(&self) -> AnalysisSubject;

    /// What it asks Endpoints for.
    fn capabilities(&self) -> &'static [Capability];

    /// All that its answer depends on besides the Models, by what is in it and
    /// not by ids, which mean something else in another project.
    fn about(&self) -> String;

    /// Finds the answer with what `lab` offers. Blocks until done. The answer
    /// is written to disk, so it may hold nothing that identifies a person,
    /// and it names no ids either.
    fn answer(&self, lab: &Lab<'_>) -> Result<String, ExecError>;

    /// What an answer of `experts` means in this project, or `None` if it
    /// can't be read.
    fn findings(&self, answer: &str, experts: &Experts) -> Option<Findings>;
}

/// The Endpoints that an analysis asks, by Capability.
pub(crate) type Experts = BTreeMap<Capability, EndpointDescriptor>;

/// The Routing Policy that analyses go by in a project that has `policy`: no
/// Endpoint but those on this machine, and nothing else that it asks for. It
/// is offline if the project is.
pub(crate) fn policy(policy: &RoutingPolicy) -> RoutingPolicy {
    RoutingPolicy {
        reach: match policy.reach {
            Reach::Offline => Reach::Offline,
            Reach::Any | Reach::LocalOnly => Reach::LocalOnly,
        },
        ..RoutingPolicy::default()
    }
}

/// What the cache knows the answer to `inquiry` by, as `experts` give it.
pub(crate) fn key(inquiry: &dyn Inquiry, experts: &Experts) -> CacheKey {
    let models: Vec<_> = experts
        .values()
        .map(|expert| (&expert.id, &expert.model_hash))
        .collect();
    hashed(&("analysis", 1, inquiry.about(), models))
}

fn hashed(keyed: &impl Serialize) -> CacheKey {
    let bytes = serde_json::to_vec(keyed).expect("the keyed fields always serialise");
    CacheKey(BlobHash::of(&bytes))
}

/// The Job of an analysis that asks `expert` for what `asked` says, as the Job
/// layer and Run acceptance know Jobs: by a Node, which no Node Graph has.
fn node(expert: &EndpointDescriptor, asked: &impl Serialize) -> DagNode {
    DagNode {
        voice: None,
        id: NodeId::NONE,
        node_type: NodeTypeId::new("analysis"),
        version: NodeVersion::Native(1),
        params: BTreeMap::new(),
        assets: BTreeMap::new(),
        set: None,
        seed: 0,
        endpoint: Some(expert.clone()),
        cost: Some(Estimate::default()),
        camera: None,
        characters: Vec::new(),
        takes_user_media: true,
        makes_user_media: true,
        warnings: Vec::new(),
        rejected: Vec::new(),
        sound_length: None,
        inputs: Vec::new(),
        output: false,
        key: hashed(&("analysis job", 1, &expert.id, &expert.model_hash, asked)),
    }
}

/// A Node for each of `experts`, for Run acceptance to say what their Jobs
/// need. What they will be asked isn't known yet.
pub(crate) fn nodes(experts: &Experts) -> Vec<DagNode> {
    let nodes = experts.iter();
    nodes.map(|(asked, expert)| node(expert, asked)).collect()
}

/// A Job on this machine costs nothing, so none is worth asking about before
/// it is done again.
pub(crate) struct NothingRepeated;

impl UnknownJobs for NothingRepeated {
    fn of(&self, _: &DagNode) -> Result<Vec<JobRecordId>, Error> {
        Ok(Vec::new())
    }
}

/// The analyses in progress.
#[derive(Default)]
pub(crate) struct Analyses {
    live: Mutex<BTreeMap<(ProjectId, AnalysisId), Live>>,
    ended: Condvar,
}

struct Live {
    stopped: StopFlag,
    /// Whether its outcome is decided, so that it can't be cancelled any more.
    over: bool,
}

/// All that an analysis works with.
pub(crate) struct Analysis {
    pub(crate) id: AnalysisId,
    pub(crate) inquiry: Box<dyn Inquiry>,
    pub(crate) experts: Experts,
    pub(crate) clearance: Clearance,
    /// Its project, whose cache and ledger it uses.
    pub(crate) project: JobProject,
    pub(crate) jobs: Arc<JobLayer>,
    pub(crate) reader: Arc<dyn MediaReader>,
    pub(crate) writer: Arc<dyn MediaWriter>,
    pub(crate) events: EventBus,
}

impl Analyses {
    fn live(&self) -> MutexGuard<'_, BTreeMap<(ProjectId, AnalysisId), Live>> {
        // Every update is a single insert, remove or flag.
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts `analysis` on a thread of its own, from `analysis_started` on.
    /// It can be cancelled as soon as this returns.
    pub(crate) fn start(self: &Arc<Self>, analysis: Analysis) -> std::io::Result<()> {
        let key = (analysis.project.id, analysis.id);
        let stopped = StopFlag::default();
        let live = Live {
            stopped: stopped.clone(),
            over: false,
        };
        self.live().insert(key, live);
        let all = self.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("studio-analysis-{}", analysis.id))
            .spawn(move || {
                analysis.run(&all, &stopped);
                all.forget(key);
            });
        if let Err(error) = spawned {
            self.forget(key);
            return Err(error);
        }
        Ok(())
    }

    /// Cancels `analysis`, of `project`: it finishes as cancelled.
    pub(crate) fn cancel(&self, project: ProjectId, analysis: AnalysisId) -> Result<(), Error> {
        let live = self.live();
        let live = live.get(&(project, analysis)).filter(|live| !live.over);
        let live = live.ok_or(Error::AnalysisNotRunning { analysis })?;
        // The first reason stands.
        let _ = live.stopped.set(Stopped::Cancelled);
        Ok(())
    }

    /// Ends the analyses of `project`, which is closing, and waits until they
    /// have. Their Jobs are of no use to anybody else, so they end too.
    pub(crate) fn close_project(&self, project: ProjectId) {
        let live = self.live();
        for ((of, _), analysis) in live.iter() {
            if *of == project {
                let _ = analysis.stopped.set(Stopped::ProjectClosed);
            }
        }
        let is_going = |live: &mut BTreeMap<(ProjectId, AnalysisId), Live>| {
            live.keys().any(|(of, _)| *of == project)
        };
        let waited = self
            .ended
            .wait_timeout_while(live, CLOSING_PATIENCE, is_going);
        if waited.is_ok_and(|(_, waited)| waited.timed_out()) {
            tracing::warn!(%project, "an analysis goes on after its project was closed");
        }
    }

    /// The outcome of `key` is decided. Says whether it was stopped before.
    fn decide(&self, key: (ProjectId, AnalysisId)) -> bool {
        self.live().get_mut(&key).is_some_and(|live| {
            live.over = true;
            live.stopped.get().is_some()
        })
    }

    fn forget(&self, key: (ProjectId, AnalysisId)) {
        self.live().remove(&key);
        self.ended.notify_all();
    }
}

impl Analysis {
    /// Runs to the end, publishing its events.
    fn run(self, all: &Analyses, stopped: &StopFlag) {
        let (project, analysis) = (self.project.id, self.id);
        self.events.publish(&Event::AnalysisStarted {
            project,
            analysis,
            subject: self.inquiry.subject(),
        });
        let found = std::panic::catch_unwind(AssertUnwindSafe(|| self.found(stopped)));
        let found = found.unwrap_or_else(|_| {
            let reason = "the analysis stopped without a result";
            Err(ExecError::failed(reason))
        });
        let was_stopped = all.decide((project, analysis));
        let outcome = match found {
            _ if was_stopped => AnalysisOutcome::Cancelled,
            Ok(findings) => AnalysisOutcome::Succeeded { findings },
            Err(ExecError::Cancelled) => AnalysisOutcome::Cancelled,
            Err(ExecError::Failed { reason, failure }) => {
                AnalysisOutcome::Failed { reason, failure }
            }
        };
        self.events.publish(&Event::AnalysisFinished {
            project,
            analysis,
            outcome,
        });
    }

    /// The findings, from the cache if they are there.
    fn found(&self, stopped: &StopFlag) -> Result<Findings, ExecError> {
        let key = key(&*self.inquiry, &self.experts);
        let cache = &self.project.cache;
        let known = cached(cache, &key)?;
        let known = known.as_ref().and_then(Value::as_text);
        if let Some(findings) =
            known.and_then(|answer| self.inquiry.findings(answer, &self.experts))
        {
            return Ok(findings);
        }
        let home = JobHome {
            blobs: self.project.writer.blobs().clone(),
            project: Some(self.project.clone()),
        };
        let lab = Lab {
            analysis: self,
            home,
            stopped,
            steps: AtomicU32::new(1),
            done: AtomicU32::new(0),
            said: AtomicU32::new(0),
        };
        let answer = self.inquiry.answer(&lab)?;
        let findings = self.inquiry.findings(&answer, &self.experts);
        let findings = findings.ok_or_else(|| ExecError::failed("the findings make no sense"))?;
        let outputs = NodeOutputs {
            values: Values::from([(FOUND.to_owned(), Value::Text(answer))]),
            fallbacks: Fallbacks::new(),
        };
        cache.put(key, CostClass::Expensive, &outputs);
        Ok(findings)
    }
}

/// The name of the one output of everything an analysis does.
const FOUND: &str = "found";

/// Whether the answer to `inquiry` is known already, so that it needs no Job.
pub(crate) fn is_known(
    inquiry: &dyn Inquiry,
    experts: &Experts,
    cache: &crate::cache::NodeCache,
) -> bool {
    let outputs = cache.peek(&key(inquiry, experts), CostClass::Expensive);
    let answer = outputs
        .as_ref()
        .and_then(|outputs| outputs.values.get(FOUND));
    let answer = answer.and_then(Value::as_text);
    answer.is_some_and(|answer| inquiry.findings(answer, experts).is_some())
}

/// What an analysis or one of its Jobs found before under `key`.
fn cached(cache: &crate::cache::NodeCache, key: &CacheKey) -> Result<Option<Value>, ExecError> {
    let found = cache.get(key, CostClass::Expensive);
    let found = found.map_err(|error| ExecError::failed(format!("cannot read the cache: {error}")));
    Ok(found?.and_then(|(_, mut outputs)| outputs.values.remove(FOUND)))
}

/// What an [`Inquiry`] finds its answer with.
pub(crate) struct Lab<'a> {
    analysis: &'a Analysis,
    home: JobHome,
    stopped: &'a StopFlag,
    /// How many steps the answer takes, and how many of them are done.
    steps: AtomicU32,
    done: AtomicU32,
    /// How far it last said that it was, in millionths.
    said: AtomicU32,
}

impl Lab<'_> {
    /// From here on the answer takes `more` steps, of about the same length.
    /// Each Job is one.
    pub(crate) fn expect_steps(&self, more: usize) {
        let more = u32::try_from(more).unwrap_or(u32::MAX);
        let done = self.done.load(Ordering::Relaxed);
        self.steps
            .store(done.saturating_add(more), Ordering::Relaxed);
    }

    /// Where the faces in `media` are, Frame by Frame.
    pub(crate) fn faces(&self, media: &MediaRef) -> Result<Faces, ExecError> {
        let request = JobRequest::FaceDetection {
            media: media.clone(),
        };
        match self.ask(request, PortType::Faces)? {
            Value::Faces(faces) => Ok(faces),
            _ => Err(ExecError::failed(
                "the Model found no faces but something else",
            )),
        }
    }

    /// Whose the face in `still` with these `landmarks` is.
    pub(crate) fn embedding(
        &self,
        still: &MediaRef,
        landmarks: &FaceLandmarks,
    ) -> Result<FaceEmbedding, ExecError> {
        let request = JobRequest::FaceEmbedding {
            crop: still.clone(),
            landmarks: *landmarks,
        };
        match self.ask(request, PortType::FaceEmbedding)? {
            Value::FaceEmbedding(embedding) => Ok(embedding),
            _ => Err(ExecError::failed("the Model gave no embedding")),
        }
    }

    /// The picture that the still `media` is, in RGB.
    pub(crate) fn still(&self, media: &MediaRef) -> Result<Frame, ExecError> {
        let mut frames = self.open(media, FrameRequest::new(PixelFormat::Rgb8))?;
        self.next_frame(&mut *frames)
    }

    /// Frames of `media`, evenly spread over it.
    pub(crate) fn samples(&self, media: &MediaRef) -> Result<Samples, ExecError> {
        let (reader, writer) = (&*self.analysis.reader, &*self.analysis.writer);
        samples::of(media, &self.home.blobs, reader, writer, self)
    }

    /// The Frames of `media`, as `request` asks for them.
    pub(crate) fn open(
        &self,
        media: &MediaRef,
        request: FrameRequest,
    ) -> Result<Box<dyn FrameStream>, ExecError> {
        let file = self.home.blobs.path(&media.blob);
        let opened = self.analysis.reader.open(&file, request);
        opened.map_err(failed("open the media"))
    }

    /// The next of `frames`, which must have one.
    pub(crate) fn next_frame(&self, frames: &mut dyn FrameStream) -> Result<Frame, ExecError> {
        if self.is_cancelled() {
            return Err(ExecError::Cancelled);
        }
        let frame = frames.next_frame().map_err(failed("decode the media"))?;
        frame.ok_or_else(|| ExecError::failed("the media has no more Frames"))
    }

    /// The `crop` of `frame` as a still.
    pub(crate) fn cut_out(&self, frame: &Frame, crop: Crop) -> Result<MediaRef, ExecError> {
        let (reader, writer) = (&*self.analysis.reader, &*self.analysis.writer);
        crop::cut_from(&self.home.blobs, reader, writer, frame, crop)
    }

    /// What the expert for `request` answers, which is a value of type `ty`:
    /// from the cache, or else by a Job.
    fn ask(&self, request: JobRequest, ty: PortType) -> Result<Value, ExecError> {
        if self.is_cancelled() {
            return Err(ExecError::Cancelled);
        }
        let analysis = self.analysis;
        let capability = request.capability();
        let expert = analysis.experts.get(&capability).ok_or_else(|| {
            ExecError::failed(format!("the analysis has no Endpoint for {capability}"))
        })?;
        let node = node(expert, &request);
        let known = cached(&analysis.project.cache, &node.key)?;
        let answer = match known.filter(|known| known.fits(ty)) {
            Some(known) => known,
            None => self.run(&node, expert, request, ty)?,
        };
        self.done.fetch_add(1, Ordering::Relaxed);
        self.publish(0.0, None);
        Ok(answer)
    }

    fn run(
        &self,
        node: &DagNode,
        expert: &EndpointDescriptor,
        request: JobRequest,
        ty: PortType,
    ) -> Result<Value, ExecError> {
        let order = JobOrder {
            node,
            endpoint: expert,
            fallbacks: &Fallbacks::new(),
            asks: None,
            request,
            ports: vec![PortDecl::new(FOUND, ty)],
            live: None,
        };
        let may_submit = |node: &DagNode| {
            let clearance = &self.analysis.clearance;
            let allowed = clearance.check(node, Estimate::default(), &NothingRepeated);
            allowed.map_err(|refusal| {
                JobError::from(ExecError::failed(format!(
                    "its Job was not submitted, because this has changed since it started: \
                     {refusal}"
                )))
            })
        };
        let jobs = &self.analysis.jobs;
        let outputs = jobs.run(order, &self.home, may_submit, self);
        let mut outputs = outputs.map_err(|error| error.error)?;
        let found = outputs.values.remove(FOUND);
        found.ok_or_else(|| ExecError::failed("the Job gave no result"))
    }

    /// Says how far the analysis is, `part` of the way through its next step.
    fn publish(&self, part: f32, phase: Option<JobPhase>) {
        let steps = self.steps.load(Ordering::Relaxed).max(1);
        let done = self.done.load(Ordering::Relaxed);
        let progress = (done as f32 + part.clamp(0.0, 1.0)) / steps as f32;
        // It may turn out to take more steps than it thought.
        let now = (progress.min(1.0) * 1e6) as u32;
        let progress = self.said.fetch_max(now, Ordering::Relaxed).max(now) as f32 / 1e6;
        self.analysis.events.publish(&Event::AnalysisProgress {
            project: self.analysis.project.id,
            analysis: self.analysis.id,
            progress,
            phase,
        });
    }
}

impl Supervisor for Lab<'_> {
    fn is_cancelled(&self) -> bool {
        self.stopped.get().is_some()
    }

    fn gives_up(&self) -> GivesUp {
        let stopped = self.stopped.clone();
        Box::new(move || stopped.get().is_some())
    }

    fn progress(&self, progress: f32, phase: Option<JobPhase>) {
        self.publish(progress, phase);
    }
}
