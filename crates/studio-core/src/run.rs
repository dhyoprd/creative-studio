//! Runs (ADR-0006, ADR-0019): executing a Shot's or a Cue's Execution DAG off the
//! project's writer. Executors run synchronously on a CPU worker pool, and
//! Nodes that wait on Provider Jobs run on a separate, bounded pool for each
//! Provider, so a slow Job starves neither CPU work nor another Provider's. A
//! Node whose key is cached is not run again (ADR-0006). A Run that completes
//! its owner's Output Nodes yields a Take, which goes back through the writer
//! as its own change.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::acceptance::{Clearance, Refusal};
use crate::analysis::{Analyses, Analysis, AnalysisId, Experts, Inquiry, JobAnalysis};
use crate::api::{Event, NodeOutcome, RunOutcome};
use crate::asset;
use crate::blobs::{BlobHash, BlobStore};
use crate::cache::{NodeCache, Tier};
use crate::character::Crop;
use crate::character_lock::{self, TakeCharacter};
use crate::cloning::{Clonings, Plan};
use crate::compile::{CacheKey, DagNode, Earlier, ExecutionDag, RunPlan};
use crate::consents::Consent;
use crate::control_map;
use crate::crop;
use crate::error::Error;
use crate::events::EventBus;
use crate::excerpt;
use crate::exec::{ExecCtx, ExecError, MediaRef, Supervisor, Value, Values};
use crate::fallback::{
    Asks, Attempt, Cause, Fallback, Fallbacks, JobError, NodeFailure, NodeOutputs, StandIn,
    Standby, TakeFallback, Tries, WhyMissed,
};
use crate::graph::NodeId;
use crate::in_flight::{InFlight, NodeResult, StopFlag, Stopped, Ticket, Update};
use crate::job_layer::{JobLayer, JobOrder};
use crate::job_slots::{JobSlots, MOST_JOBS};
use crate::job_watch::{JobHome, JobProject};
use crate::jobs::{JobId, VoiceSource};
use crate::keep::Made;
use crate::ledger::{JobRecord, Unfinished};
use crate::live_jobs::LiveJob;
use crate::made_with::{Behind, MadeWith};
use crate::map_frames::{
    FrameIo, Together, Unkept, failed, keep_outputs, make_still, make_video, map_frames,
    map_together,
};
use crate::media::{Frame, FrameRequest, MediaReader, MediaWriter, ThreeDReader};
use crate::model::{Format, ProjectId, Revision};
use crate::models::WeightNews;
use crate::node_types::{CostClass, NodeRegistry, NodeTypeDescriptor, PortDecl, PortType};
use crate::owner::Owner;
use crate::pool::WorkerPool;
use crate::preview::PreviewSink;
use crate::pricing::Estimate;
use crate::providers::{EndpointId, ProviderId, ProviderRegistry};
use crate::reuse::{CachedOutputs, Reuse, Standing};
use crate::routing::{Circumstances, RejectionReason};
use crate::services::Services;
use crate::sound_fill;
use crate::sound_io::SoundIo;
use crate::sounds::measure_values;
use crate::speech::{DagVoice, DagVoiceReference, ToldVoice, insists_on_words};
use crate::time::{Rational, TimeRange};
use crate::voice::VoiceId;
use crate::words::WordTimings;
use crate::writer::{OwnerLedger, WriterClient};

/// A Run's id, unique within the engine session.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct RunId(pub u64);

impl fmt::Display for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// How many threads execute Nodes. The composition root sizes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Workers {
    /// Threads for executors that compute: everything but Job waits.
    pub cpu: usize,
    /// The most threads, for each Provider, for Nodes waiting on its Jobs
    /// (ADR-0019), started as they are needed. It bounds how many Jobs of one
    /// Provider an engine waits on at once, those that wait for a slot
    /// included.
    pub job_waits: usize,
}

impl Default for Workers {
    fn default() -> Workers {
        Workers {
            cpu: std::thread::available_parallelism().map_or(4, |n| n.get()),
            job_waits: MOST_JOBS as usize,
        }
    }
}

/// An Output Node's media, for the Take a Run yields.
#[derive(Debug, Clone)]
pub(crate) struct TakeMedia {
    pub(crate) node: NodeId,
    pub(crate) key: CacheKey,
    pub(crate) made: Made,
    /// When each word is said in it, if the Node put that out beside it.
    pub(crate) words: Option<WordTimings>,
}

/// What a Run of a Shot or a Cue made, for the Take that keeps it.
#[derive(Debug, Clone)]
pub(crate) struct NewTake {
    /// The project revision the Run compiled.
    pub(crate) compiled_at: Revision,
    pub(crate) media: Vec<TakeMedia>,
    /// The fallbacks behind the media.
    pub(crate) fallbacks: Vec<TakeFallback>,
    /// The Characters behind the media.
    pub(crate) characters: Vec<TakeCharacter>,
}

/// The engine's Run machinery: its worker pools and Job layer.
pub(crate) struct Runner {
    cpu: WorkerPool,
    /// One for each Provider.
    job_waits: BTreeMap<ProviderId, WorkerPool>,
    jobs: Arc<JobLayer>,
    in_flight: InFlight,
    live: LiveRuns,
    analyses: Arc<Analyses>,
    clonings: Arc<Clonings>,
    services: Services,
    next_run: AtomicU64,
}

impl Runner {
    /// The machinery over `services`, which gives each Provider as many Jobs
    /// at once as `slots` lets it, and tells `weights` when a Job has
    /// downloaded some.
    pub(crate) fn new(
        services: &Services,
        slots: Arc<JobSlots>,
        weights: WeightNews,
    ) -> std::io::Result<Runner> {
        let providers = services.providers.providers().iter();
        let job_waits = providers.map(|provider| {
            let id = provider.id();
            let pool =
                WorkerPool::new(&format!("studio-job-{}", id.0), services.workers.job_waits)?;
            Ok((id, pool))
        });
        Ok(Runner {
            cpu: WorkerPool::new("studio-exec", services.workers.cpu)?,
            job_waits: job_waits.collect::<std::io::Result<_>>()?,
            jobs: Arc::new(JobLayer::new(services, slots, weights)?),
            in_flight: InFlight::default(),
            live: LiveRuns::default(),
            analyses: Arc::default(),
            clonings: Arc::default(),
            services: services.clone(),
            next_run: AtomicU64::new(1),
        })
    }

    /// The Job layer, whose runtime every call to a Provider runs on.
    pub(crate) fn jobs(&self) -> &JobLayer {
        &self.jobs
    }

    /// Starts a Run of `plan`, of a Shot or a Cue of `project`, whose writer is `writer`.
    /// The Run happens on other threads, from `run_started` on, and submits
    /// only what its `clearance` covers. A Node whose Endpoint fails goes to
    /// another that `standby` finds.
    pub(crate) fn start(
        self: &Arc<Self>,
        project: ProjectId,
        plan: RunPlan,
        clearance: Clearance,
        standby: Standby,
        writer: WriterClient,
        events: EventBus,
    ) -> std::io::Result<RunId> {
        let run = RunId(self.next_run.fetch_add(1, Ordering::Relaxed));
        let RunPlan { dag, yields_take } = plan;
        let home = self.job_project(project, Some(dag.owner), &writer);
        let cache = home.cache.clone();
        let ledger = OwnerLedger {
            writer: writer.clone(),
            owner: Some(dag.owner),
        };
        let env = Arc::new(NodeEnv {
            clearance: Some((clearance, ledger)),
            standby: Some(standby),
            ..self.env(home)
        });
        let index = dag
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id, i))
            .collect();
        let (outbox, inbox) = mpsc::channel();
        // Known before the client is, so it can cancel at once.
        let stopped = self.live.add(run, project, outbox.clone());
        let coordinator = Coordinator {
            runner: self.clone(),
            project,
            run,
            index,
            dag,
            yields_take,
            env,
            events,
            cache,
            writer,
            inbox,
            outbox,
            stopped,
        };
        let spawned = std::thread::Builder::new()
            .name(format!("studio-run-{run}"))
            .spawn(move || coordinator.coordinate());
        if let Err(error) = spawned {
            self.live.end(run);
            return Err(error);
        }
        Ok(run)
    }

    /// Whether the Job that clones `voice` of `project` is yet to be in the
    /// ledger.
    pub(crate) fn is_submitting_clone(&self, project: ProjectId, voice: VoiceId) -> bool {
        self.clonings.is_submitting(project, voice)
    }

    /// Stops submitting that Job, if there is none in the ledger yet. Returns
    /// whether it was being submitted.
    pub(crate) fn stop_submitting_clone(&self, project: ProjectId, voice: VoiceId) -> bool {
        self.clonings.cancel(project, voice)
    }

    /// Submits the Job of `plan`, which clones a Voice of `project`, if its
    /// `clearance` covers that by then. The project keeps the clone, and
    /// `voice_cloning_finished` says how it ended.
    pub(crate) fn clone_voice(
        &self,
        project: ProjectId,
        plan: Plan,
        clearance: Clearance,
        writer: &WriterClient,
        events: EventBus,
    ) -> Result<(), Error> {
        let home = JobProject {
            cloning: Some(plan.of.clone()),
            ..self.job_project(project, None, writer)
        };
        let ledger = OwnerLedger {
            writer: writer.clone(),
            owner: None,
        };
        let env = NodeEnv {
            clearance: Some((clearance, ledger)),
            ..self.env(home)
        };
        self.clonings.start(project, plan, env, events)
    }

    /// What Nodes work with for `home`, with nothing to hold them to.
    fn env(&self, home: JobProject) -> NodeEnv {
        NodeEnv {
            jobs: self.jobs.clone(),
            home: JobHome {
                blobs: home.writer.blobs().clone(),
                project: Some(home),
            },
            reader: self.services.media_reader.clone(),
            three_d_reader: self.services.three_d_reader.clone(),
            writer: self.services.media_writer.clone(),
            previews: self.services.previews.clone(),
            clearance: None,
            standby: None,
        }
    }

    /// Starts an analysis of the project of `writer` that answers `inquiry`,
    /// asking `experts`, and submits only what its `clearance` covers.
    pub(crate) fn analyze(
        &self,
        project: ProjectId,
        (inquiry, experts): (Box<dyn Inquiry>, Experts),
        clearance: Clearance,
        writer: &WriterClient,
        events: EventBus,
    ) -> Result<AnalysisId, Error> {
        let id = writer.begin_analysis()?;
        let of = JobAnalysis {
            id,
            subject: inquiry.subject(),
        };
        let analysis = Analysis {
            id,
            inquiry,
            experts,
            clearance,
            project: JobProject {
                analysis: Some(of),
                ..self.job_project(project, None, writer)
            },
            jobs: self.jobs.clone(),
            reader: self.services.media_reader.clone(),
            writer: self.services.media_writer.clone(),
            events,
        };
        let started = self.analyses.start(analysis);
        started.map_err(|error| Error::Internal {
            message: format!("cannot start the analysis: {error}"),
        })?;
        Ok(id)
    }

    /// Cancels `analysis`, one of `project`.
    pub(crate) fn cancel_analysis(
        &self,
        project: ProjectId,
        analysis: AnalysisId,
    ) -> Result<(), Error> {
        self.analyses.cancel(project, analysis)
    }

    /// Cancels `run`, a Run of `project`: it finishes as cancelled, and its
    /// Jobs are cancelled at their Providers unless another Run needs them.
    pub(crate) fn cancel(&self, project: ProjectId, run: RunId) -> Result<(), Error> {
        self.live.cancel(project, run)
    }

    /// Asks for `job`, a Job of `project`, to be cancelled at its Provider,
    /// if this engine is waiting on it: says whether it is. Refused with
    /// [`Error::JobInUse`] while a Run, of whatever project, needs the Job.
    pub(crate) fn cancel_job(&self, project: ProjectId, job: &JobRecord) -> Result<bool, Error> {
        self.jobs
            .cancel(project, job, |key| self.in_flight.is_wanted(key))
    }

    /// Picks up the Jobs `unfinished` in the ledger of `project`, which is
    /// being opened. Call it before any client can Run the project.
    pub(crate) fn resume(
        &self,
        project: ProjectId,
        writer: &WriterClient,
        unfinished: Vec<Unfinished>,
    ) {
        let home = self.job_project(project, None, writer);
        self.jobs.resume(&home, writer.blobs(), unfinished);
    }

    /// Ends the Runs of `project`, which is closing, and stops waiting on its
    /// Jobs, cancelling only those of Runs cancelled before. Its `writer` must
    /// still be running, to record what the Jobs come to meanwhile.
    pub(crate) fn close_project(&self, project: ProjectId, writer: &WriterClient) {
        self.live.close_project(project);
        self.analyses.close_project(project);
        self.clonings.close_project(project);
        self.jobs
            .leave(project, writer, |key| self.in_flight.is_wanted(key));
    }

    /// Whether a new Run would join what already makes what `key` names: an
    /// execution of another Run, or a Job that no Run listens to, such as one
    /// picked up again after a restart. A Job that was given up is not joined.
    fn is_making(&self, key: &CacheKey) -> bool {
        let making = self.jobs.making(key);
        self.in_flight.is_wanted(key) || making.is_some_and(|job| !job.is_cancelled())
    }

    /// Where the Jobs for `shot` of `project` belong.
    fn job_project(
        &self,
        project: ProjectId,
        owner: Option<Owner>,
        writer: &WriterClient,
    ) -> JobProject {
        JobProject {
            id: project,
            owner,
            analysis: None,
            cloning: None,
            writer: writer.clone(),
            cache: Arc::new(node_cache(&self.services, writer)),
        }
    }
}

/// The cache as the Runs and analyses of `writer`'s project see it.
pub(crate) fn node_cache(services: &Services, writer: &WriterClient) -> NodeCache {
    NodeCache::new(
        writer.memory().clone(),
        services.cache_dir.clone(),
        writer.blobs().clone(),
    )
}

/// The output ports a multi-pass Set render Node needs for `dag`: whichever
/// downstream Nodes wire from it, or all of its outputs if it is an Output Node
/// or nothing downstream reads it. `None` for every other Node type.
fn needed_outputs(
    dag: &ExecutionDag,
    descriptor: &NodeTypeDescriptor,
    node: &DagNode,
) -> Option<BTreeSet<String>> {
    if !descriptor.renders_set() {
        return None;
    }
    let wired: BTreeSet<String> = dag
        .nodes
        .iter()
        .flat_map(|n| &n.inputs)
        .filter(|input| input.from.node == node.id)
        .map(|input| input.from.port.clone())
        .collect();
    if node.output || wired.is_empty() {
        Some(
            descriptor
                .outputs
                .iter()
                .map(|port| port.name.clone())
                .collect(),
        )
    } else {
        Some(wired)
    }
}

/// What `cache` has for `node`, if a Run whose Nodes ask Routing for `asks`
/// would take it for `needed` ports.
fn cached_for(
    node_types: &NodeRegistry,
    cache: &NodeCache,
    node: &DagNode,
    asks: &Asks,
    needed: Option<&BTreeSet<String>>,
) -> Option<NodeOutputs> {
    let descriptor = node_types.get(&node.node_type)?;
    let outputs = cache.peek(&node.key, descriptor.cost)?;
    serve(descriptor, node, asks, &outputs, needed).then_some(outputs)
}

/// Whether a Run whose Nodes ask Routing for `asks` takes `outputs` out of the
/// cache for `node`, satisfying `needed` ports.
fn serve(
    descriptor: &NodeTypeDescriptor,
    node: &DagNode,
    asks: &Asks,
    outputs: &NodeOutputs,
    needed: Option<&BTreeSet<String>>,
) -> bool {
    unfilled_port(descriptor, node, &outputs.values, needed).is_none()
        && asks.take(&outputs.fallbacks)
}

/// What a graph is compiled in: the registries, what Routing goes by, and what
/// was made before.
pub(crate) struct Surroundings {
    pub(crate) node_types: Arc<NodeRegistry>,
    pub(crate) providers: Arc<ProviderRegistry>,
    pub(crate) circumstances: Circumstances,
    pub(crate) cache: NodeCache,
}

impl Surroundings {
    /// What a Run would take out of the cache for `port` of `node`, if anything,
    /// with its media in the project's blobs. For a multi-pass Set render Node,
    /// only `port` needs to be present.
    pub(crate) fn taken_port(
        &self,
        node: &DagNode,
        port: &str,
        asks: &Asks,
    ) -> io::Result<Option<NodeOutputs>> {
        let Some(descriptor) = self.node_types.get(&node.node_type) else {
            return Ok(None);
        };
        let cached = self.cache.get(&node.key, descriptor.cost)?;
        let outputs = cached.map(|(_, outputs)| outputs);
        let needed = descriptor
            .renders_set()
            .then(|| BTreeSet::from([port.to_owned()]));
        Ok(outputs.filter(|outputs| serve(descriptor, node, asks, outputs, needed.as_ref())))
    }

    /// What the cache has for `node`, if it has anything that a Run would take.
    pub(crate) fn made_before(&self, node: &DagNode, asks: &Asks) -> Option<Earlier> {
        let outputs = cached_for(&self.node_types, &self.cache, node, asks, None)?;
        let media = outputs.values.values().find_map(Value::as_media);
        Some(Earlier {
            media: media.map(|media| media.spec.clone()),
        })
    }
}

/// Which results of `dag`, of a Shot or a Cue of `writer`'s project, a Run started now
/// would find cached or join. Without a `runner` there is nothing to join.
pub(crate) fn reuse(
    dag: &ExecutionDag,
    asks: &Asks,
    services: &Services,
    writer: &WriterClient,
    runner: Option<&Runner>,
) -> Reuse {
    let cache = node_cache(services, writer);
    let is_cached = |node: &DagNode| {
        let needed = services
            .node_types
            .get(&node.node_type)
            .and_then(|descriptor| needed_outputs(dag, descriptor, node));
        cached_for(&services.node_types, &cache, node, asks, needed.as_ref()).is_some()
    };
    let mut result = Reuse::of(dag, |node| {
        // In this order: a result is cached before it stops being in flight.
        if runner.is_some_and(|runner| runner.is_making(&node.key)) {
            Standing::InFlight
        } else if is_cached(node) {
            Standing::Cached
        } else {
            Standing::Missing
        }
    });
    for node in &dag.nodes {
        let Some(descriptor) = services.node_types.get(&node.node_type) else {
            continue;
        };
        if !descriptor.renders_set() {
            continue;
        }
        let Some(outputs) = cache.peek(&node.key, descriptor.cost) else {
            continue;
        };
        if !asks.take(&outputs.fallbacks) {
            continue;
        }
        let present: Vec<String> = descriptor
            .outputs
            .iter()
            .filter(|port| outputs.values.contains_key(&port.name))
            .map(|port| port.name.clone())
            .collect();
        if !present.is_empty() {
            result.cached_outputs.push(CachedOutputs {
                node: node.id,
                outputs: present,
            });
        }
    }
    result
}

/// What a Run's coordinator is told.
enum Message {
    /// News of the execution behind the Node at this place in the DAG.
    Node(usize, Update),
    /// The Run is to stop: it was cancelled, or its project closed.
    Stop,
}

/// The Runs in progress, as `cancel_run` reaches them.
#[derive(Default)]
struct LiveRuns(Mutex<BTreeMap<RunId, LiveRun>>);

struct LiveRun {
    project: ProjectId,
    stopped: StopFlag,
    inbox: Sender<Message>,
}

impl LiveRun {
    fn stop(&self, why: Stopped) {
        // The first reason stands.
        let _ = self.stopped.set(why);
        // Wakes the coordinator, which may have no other news coming.
        let _ = self.inbox.send(Message::Stop);
    }
}

impl LiveRuns {
    fn runs(&self) -> MutexGuard<'_, BTreeMap<RunId, LiveRun>> {
        // Every update is a single insert, remove or flag.
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Remembers `run` and returns the flag that says it is to stop.
    fn add(&self, run: RunId, project: ProjectId, inbox: Sender<Message>) -> StopFlag {
        let stopped = StopFlag::default();
        let live = LiveRun {
            project,
            stopped: stopped.clone(),
            inbox,
        };
        self.runs().insert(run, live);
        stopped
    }

    fn cancel(&self, project: ProjectId, run: RunId) -> Result<(), Error> {
        self.runs()
            .get(&run)
            .filter(|live| live.project == project)
            .ok_or(Error::RunNotRunning { run })?
            .stop(Stopped::Cancelled);
        Ok(())
    }

    /// Stops every Run of `project`, which is closing.
    fn close_project(&self, project: ProjectId) {
        for live in self.runs().values() {
            if live.project == project {
                live.stop(Stopped::ProjectClosed);
            }
        }
    }

    /// Forgets `run`, saying what stopped it, if anything did. No cancel of
    /// it is accepted afterwards, so every accepted one is seen here.
    fn end(&self, run: RunId) -> Option<Stopped> {
        let live = self.runs().remove(&run)?;
        live.stopped.get().copied()
    }
}

/// What a Node's execution works with: where its Jobs go, how its media is
/// read and written, and where new media is ingested.
pub(crate) struct NodeEnv {
    jobs: Arc<JobLayer>,
    home: JobHome,
    reader: Arc<dyn MediaReader>,
    three_d_reader: Arc<dyn ThreeDReader>,
    writer: Arc<dyn MediaWriter>,
    previews: Arc<dyn PreviewSink>,
    /// What the Run was let start on, and the ledger to hold it against. The
    /// harness has neither, and submits whatever it is given.
    clearance: Option<(Clearance, OwnerLedger)>,
    /// What finds a Node another Endpoint. The harness has none, and its
    /// Nodes run where they were compiled to.
    standby: Option<Standby>,
}

impl NodeEnv {
    /// What the Run's Nodes asked Routing for.
    pub(crate) fn asks(&self) -> Option<&Asks> {
        self.standby.as_ref().map(|standby| &standby.asks)
    }

    /// Whether the Run may take a result with these `fallbacks` behind it.
    fn takes(&self, fallbacks: &Fallbacks) -> bool {
        self.asks().is_none_or(|asks| asks.take(fallbacks))
    }

    /// Whether the Run may submit a Job for `node` now, having `paid` that
    /// much for it already, or why not.
    fn may_submit(&self, node: &DagNode, paid: Estimate) -> Result<(), JobError> {
        let Some((clearance, ledger)) = &self.clearance else {
            return Ok(());
        };
        clearance.check(node, paid, ledger).map_err(|refusal| {
            let error = ExecError::failed(format!(
                "its Job was not submitted, because this has changed since the Run started: \
                 {refusal}. Run it again to agree to that"
            ));
            match refusal {
                Refusal::Needs { new_cost, needs } => JobError {
                    error,
                    cause: Cause::Barred(Box::new(WhyMissed::NeedsAcceptance { new_cost, needs })),
                },
                Refusal::Unreadable(_) | Refusal::Forgotten(_) => error.into(),
            }
        })?;
        if let Some(standby) = &self.standby {
            // A stand-in was agreed to before anybody knew it would be used.
            standby.host.remember(&Consent::needed_for(node));
        }
        Ok(())
    }

    /// Whether the Job of `node` keeps to the project's per-Job cap, if it costs
    /// something else by now than as `compiled`. What Routing let through at
    /// the old price it might not at the new one. A pin wins over the cap only
    /// where the Job was above it already, which its user was warned of.
    fn within_job_cap(&self, compiled: &DagNode, node: &DagNode) -> Result<(), JobError> {
        let (Some(standby), Some(estimate)) = (&self.standby, node.cost) else {
            return Ok(());
        };
        if compiled.cost == node.cost {
            return Ok(());
        }
        let policy = standby.writer.routing_policy().map_err(|error| {
            ExecError::failed(format!(
                "its Job was not submitted, because the Routing Policy can't be read: {error}"
            ))
        })?;
        let Some(cap) = policy.per_job_cap.filter(|cap| estimate.usd > *cap) else {
            return Ok(());
        };
        let is_pinned = || {
            standby
                .asks
                .0
                .get(&node.id)
                .is_some_and(|ask| ask.pin.is_some())
        };
        if compiled.cost.is_some_and(|cost| cost.usd > cap) && is_pinned() {
            return Ok(());
        }
        let reason = RejectionReason::OverJobCap { estimate, cap };
        Err(JobError {
            error: ExecError::failed(format!(
                "its Job was not submitted, because its price has changed since the Run \
                 started: {reason}"
            )),
            cause: Cause::Barred(Box::new(WhyMissed::RuledOut { reason })),
        })
    }

    /// Runs a Job for one Node, telling `supervisor` as it goes. The Run has
    /// `paid` that much for others that failed it.
    pub(crate) fn run_job(
        &self,
        order: JobOrder<'_>,
        paid: Estimate,
        supervisor: &dyn Supervisor,
    ) -> Result<NodeOutputs, JobError> {
        let compiled = order.node;
        let may_submit = |node: &DagNode| {
            self.within_job_cap(compiled, node)?;
            self.may_submit(node, paid)
        };
        self.jobs.run(order, &self.home, may_submit, supervisor)
    }

    /// Cuts `crop` out of `still`, or finds it as it was cut before.
    pub(crate) fn cut_out(&self, still: &MediaRef, crop: Crop) -> Result<MediaRef, ExecError> {
        self.once(crop::key(&still.blob, crop), || {
            crop::cut_out(&self.home.blobs, &*self.reader, &*self.writer, still, crop)
        })
    }

    /// Cuts `range` out of `sound`, or finds it as it was cut before. Stops
    /// between blocks once the `supervisor` is cancelled.
    pub(crate) fn excerpt(
        &self,
        sound: &MediaRef,
        range: TimeRange,
        supervisor: &dyn Supervisor,
    ) -> Result<MediaRef, ExecError> {
        self.once(excerpt::key(&sound.blob, range), || {
            excerpt::cut_out(&self.sound_io(), supervisor, sound, range)
        })
    }

    /// Fills `sound` up with silence to `length` seconds, or finds it as it was
    /// filled up before. Stops between blocks once the `supervisor` is
    /// cancelled.
    pub(crate) fn filled_up(
        &self,
        sound: &MediaRef,
        length: Rational,
        supervisor: &dyn Supervisor,
    ) -> Result<MediaRef, ExecError> {
        self.once(sound_fill::key(&sound.blob, length), || {
            sound_fill::fill_up(&self.sound_io(), supervisor, sound, length)
        })
    }

    /// `voice` as its Endpoint is told it. A reference with a range is cut out
    /// as 16-bit WAV, and one without is as it is.
    pub(crate) fn told_voice(
        &self,
        voice: &DagVoice,
        supervisor: &dyn Supervisor,
    ) -> Result<VoiceSource, ExecError> {
        let sound = |sent: &DagVoiceReference| match sent.range {
            Some(range) => self.excerpt(&sent.media, range, supervisor),
            None => Ok(sent.media.clone()),
        };
        match &voice.told {
            ToldVoice::Bound { bound_to } => Ok(VoiceSource::Id(bound_to.voice_id.clone())),
            ToldVoice::References { sent, .. } => {
                let sounds = sent.iter().map(sound).collect::<Result<_, _>>()?;
                Ok(VoiceSource::References(sounds))
            }
        }
    }

    /// The Control Map `map` at `size`, or as it was scaled before. One that
    /// has that size is as it is.
    pub(crate) fn scaled_map(&self, map: &MediaRef, size: Format) -> Result<MediaRef, ExecError> {
        if map.spec.size() == Some((size.width(), size.height())) {
            return Ok(map.clone());
        }
        self.once(control_map::key(&map.blob, size, None), || {
            control_map::scaled_still(&self.home.blobs, &*self.reader, &*self.writer, map, size)
        })
    }

    /// As [`NodeEnv::scaled_map`], for a video that steers a clip of `clip`
    /// seconds, and stops there. Stops between Frames once the `supervisor` is
    /// cancelled.
    pub(crate) fn scaled_video_map(
        &self,
        map: &MediaRef,
        size: Format,
        clip: Rational,
        supervisor: &dyn Supervisor,
    ) -> Result<MediaRef, ExecError> {
        if map.spec.size() == Some((size.width(), size.height()))
            && !control_map::goes_past(&map.spec, clip)
        {
            return Ok(map.clone());
        }
        self.once(control_map::key(&map.blob, size, Some(clip)), || {
            let io = FrameIo {
                blobs: &self.home.blobs,
                reader: &*self.reader,
                writer: &*self.writer,
                previews: None,
            };
            control_map::scaled_video(&io, supervisor, map, size, clip)
        })
    }

    /// What `make` makes, or made before under `key`: it is remembered as any
    /// Cheap output is.
    fn once(
        &self,
        key: CacheKey,
        make: impl FnOnce() -> Result<MediaRef, ExecError>,
    ) -> Result<MediaRef, ExecError> {
        const MADE: &str = "media";
        let cache = self.home.project.as_ref().map(|project| &project.cache);
        if let Some(cache) = cache {
            let made = cache.get(&key, CostClass::Cheap).ok().flatten();
            let made = made.and_then(|(_, outputs)| outputs.values.get(MADE)?.as_media().cloned());
            if let Some(made) = made {
                return Ok(made);
            }
        }
        let made = make()?;
        if let Some(cache) = cache {
            let outputs = NodeOutputs {
                values: Values::from([(MADE.to_owned(), Value::Media(made.clone()))]),
                fallbacks: Fallbacks::new(),
                made_with: None,
            };
            cache.put(key, CostClass::Cheap, &outputs);
        }
        Ok(made)
    }

    /// Where the Node's sound comes from and goes.
    pub(crate) fn sound_io(&self) -> SoundIo<'_> {
        SoundIo {
            blobs: &self.home.blobs,
            reader: &*self.reader,
            writer: &*self.writer,
        }
    }

    /// Maps the Frames of `input` into media of its kind, stopping once the
    /// `supervisor` is cancelled.
    pub(crate) fn map_frames(
        &self,
        input: &MediaRef,
        request: FrameRequest,
        map: impl FnMut(Frame) -> Result<Frame, ExecError>,
        supervisor: &dyn Supervisor,
    ) -> Result<MediaRef, ExecError> {
        map_frames(&self.frame_io(), supervisor, input, request, None, map)
    }

    /// Maps the Frames of `read` into media of its lead's kind, stopping once the
    /// `supervisor` is cancelled.
    pub(crate) fn map_together(
        &self,
        read: &Together<'_>,
        map: impl FnMut(Frame, &[Option<&Frame>]) -> Result<Frame, ExecError>,
        supervisor: &dyn Supervisor,
    ) -> Result<MediaRef, ExecError> {
        map_together(&self.frame_io(), supervisor, read, None, map)
    }

    /// Makes a video of `frames` Frames at `rate`, which `draw` draws, stopping once
    /// the `supervisor` is cancelled.
    pub(crate) fn make_video(
        &self,
        rate: Rational,
        frames: u32,
        draw: impl FnMut(u32, Rational) -> Result<Frame, ExecError>,
        supervisor: &dyn Supervisor,
    ) -> Result<Unkept, ExecError> {
        make_video(&self.frame_io(), supervisor, rate, frames, draw)
    }

    /// Makes a lossless PNG still from `frame`, stopping once the `supervisor`
    /// is cancelled.
    pub(crate) fn make_still(
        &self,
        frame: Frame,
        supervisor: &dyn Supervisor,
    ) -> Result<Unkept, ExecError> {
        make_still(&self.frame_io(), supervisor, frame)
    }

    /// Keeps the `.glb` in `bytes`, unless the `supervisor` is cancelled.
    pub(crate) fn make_three_d(
        &self,
        bytes: &[u8],
        supervisor: &dyn Supervisor,
    ) -> Result<MediaRef, ExecError> {
        if supervisor.is_cancelled() {
            return Err(ExecError::Cancelled);
        }
        let made = asset::ingest_three_d(&self.home.blobs, &*self.three_d_reader, bytes);
        let made = made.map_err(failed("ingest the output"))?;
        Ok(made.into())
    }

    /// Keeps what was `made` for each output port, unless the `supervisor` is
    /// cancelled.
    pub(crate) fn keep_outputs(
        &self,
        made: &[(&str, Unkept)],
        supervisor: &dyn Supervisor,
    ) -> Result<Values, ExecError> {
        keep_outputs(&self.frame_io(), supervisor, made)
    }

    /// Where the Node's Frames come from and go, and are previewed.
    fn frame_io(&self) -> FrameIo<'_> {
        FrameIo {
            blobs: &self.home.blobs,
            reader: &*self.reader,
            writer: &*self.writer,
            previews: Some(&*self.previews),
        }
    }

    /// Where the bytes of `blob` are.
    pub(crate) fn file(&self, blob: &BlobHash) -> PathBuf {
        self.home.blobs.path(blob)
    }

    /// The engine's media reader.
    pub(crate) fn media_reader(&self) -> Arc<dyn MediaReader> {
        self.reader.clone()
    }
}

/// Which Node is being executed, in which Run, and which of its output ports
/// are asked for (`None` means every required output port).
#[derive(Clone, Copy)]
struct NodeCall<'a> {
    run: RunId,
    node: &'a DagNode,
    wanted: Option<&'a BTreeSet<String>>,
}

/// Runs one Node with its type's executor, and checks that the executor
/// put a value of the right kind on each output port `call.wanted` asks for
/// (or each required output port when `call.wanted` is `None`).
fn execute(
    node_types: &NodeRegistry,
    env: &NodeEnv,
    call: NodeCall<'_>,
    attempt: &Attempt,
    inputs: &Values,
    supervisor: &dyn Supervisor,
) -> Result<Values, ExecError> {
    let NodeCall { run, node, wanted } = call;
    let (Some(descriptor), Some(executor)) = (
        node_types.get(&node.node_type),
        node_types.executor(&node.node_type),
    ) else {
        return Err(ExecError::failed(format!(
            "the Node type {} is no longer registered",
            node.node_type
        )));
    };
    if supervisor.is_cancelled() {
        return Err(ExecError::Cancelled);
    }
    let ctx = ExecCtx {
        run,
        node,
        outputs: &descriptor.outputs,
        wanted,
        attempt,
        env,
        supervisor,
    };
    let outputs = executor.execute(&ctx, inputs)?;
    if let Some(port) = unfilled_port(descriptor, node, &outputs, wanted) {
        return Err(ExecError::failed(format!(
            "the executor put no {} value on the output {:?}",
            port.ty, port.name
        )));
    }
    Ok(outputs)
}

/// The first of the type's output ports that holds a value of the wrong kind in
/// `outputs`, or that is empty and that `node` needs filled: every one in
/// `needed` when specified, or else every one that isn't optional and that for
/// Word Timings if it insists on them.
fn unfilled_port<'a>(
    descriptor: &'a NodeTypeDescriptor,
    node: &DagNode,
    outputs: &Values,
    needed: Option<&BTreeSet<String>>,
) -> Option<&'a PortDecl> {
    let insists = |port: &PortDecl| port.ty == PortType::Words && insists_on_words(&node.params);
    descriptor
        .outputs
        .iter()
        .find(|port| !match outputs.get(&port.name) {
            None => match needed {
                Some(ports) => !ports.contains(&port.name),
                None => port.optional && !insists(port),
            },
            Some(Value::Text(_)) => port.ty == PortType::Text,
            Some(Value::PoseTrack(_)) => port.ty == PortType::PoseTrack,
            Some(Value::Camera(_)) => port.ty == PortType::Camera,
            Some(Value::Set(_)) => port.ty == PortType::Set,
            Some(Value::Words(_)) => port.ty == PortType::Words,
            Some(Value::Media(media)) => {
                let is_three_d = media.spec.kind().is_three_d();
                port.ty.is_media() && is_three_d == (port.ty == PortType::ThreeD)
            }
            Some(Value::Faces(_) | Value::FaceEmbedding(_)) => false,
        })
}

/// Runs one Node as [`execute`] does, and again on another Endpoint for as
/// long as its Job fails in a way that says nothing about the request, and
/// there is one that the Run may use. `inputs` come with the fallbacks behind
/// them, and so do the outputs.
fn execute_somewhere(
    node_types: &NodeRegistry,
    env: &NodeEnv,
    call: NodeCall<'_>,
    mut live: Option<Arc<LiveJob>>,
    inputs: &NodeOutputs,
    supervisor: &dyn Supervisor,
) -> Result<NodeOutputs, NodeFailure> {
    let node = call.node;
    let mut tries = Tries::new(node, env.standby.as_ref());
    let mut stand_in = None;
    // How the last Job that was submitted ended.
    let mut last = None;
    loop {
        let (going, fallback) = match &stand_in {
            None => (node, None),
            Some(StandIn { node, fallback }) => (node, fallback.clone()),
        };
        let mut fallbacks = inputs.fallbacks.clone();
        let fell_back = fallback.is_some();
        fallbacks.extend(fallback.map(|fallback| (node.key, fallback)));
        let attempt = Attempt::new(fallbacks, tries.paid(), live.take());
        let made = execute(
            node_types,
            env,
            NodeCall {
                node: going,
                ..call
            },
            &attempt,
            &inputs.values,
            supervisor,
        );
        let error = match made {
            Ok(values) => return Ok(attempt.made(values)),
            Err(error) => error,
        };
        match attempt.cause() {
            Cause::Outage(outage) => {
                tries.failed(*outage);
                last = Some(error);
            }
            Cause::Barred(why) if fell_back => tries.barred(going, *why),
            _ => return Err(tries.stop(error)),
        }
        if let Some((clearance, _)) = &env.clearance {
            clearance.settle(node.key, tries.paid());
        }
        match tries.next() {
            Ok(next) => stand_in = Some(*next),
            Err(missed) => {
                let last = last.expect("a stand-in is only sought after a failure");
                return Err(tries.give_up(last, missed));
            }
        }
    }
}

/// One Node's outputs, and how it finished: from the cache if its key is
/// there, else from its executor, whose outputs are then cached. A cached
/// result that can't be read fails the Node rather than being made again,
/// and what a stopped executor returns is never cached: it may be partial.
/// One made on an Endpoint that a pin rules out is as good as none.
fn cached_or_execute(
    node_types: &NodeRegistry,
    cache: &NodeCache,
    env: &NodeEnv,
    call: NodeCall<'_>,
    inputs: &NodeOutputs,
    supervisor: &dyn Supervisor,
) -> NodeResult {
    let NodeCall {
        node,
        wanted: needed,
        ..
    } = call;
    // Before the cache: a Job leaves only once its result is there.
    let live = env.jobs.making(&node.key);
    let run_it = |wanted: Option<&BTreeSet<String>>| {
        execute_somewhere(
            node_types,
            env,
            NodeCall { wanted, ..call },
            live,
            inputs,
            supervisor,
        )
    };
    // An unregistered type has nothing to look up; executing it says so.
    let Some(descriptor) = node_types.get(&node.node_type) else {
        return Ok((NodeOutcome::Executed, run_it(needed)?));
    };
    let measure = |outputs: &mut NodeOutputs| {
        let cancelled = || supervisor.is_cancelled();
        measure_values(
            &mut outputs.values,
            &env.home.blobs,
            &*env.reader,
            &cancelled,
        )
    };
    let mut existing: Option<NodeOutputs> = None;
    if !supervisor.is_cancelled() {
        let cached = cache.get(&node.key, descriptor.cost).map_err(|error| {
            ExecError::failed(format!("cannot read the cached result: {error}"))
        })?;
        if let Some((tier, mut outputs)) = cached
            && env.takes(&outputs.fallbacks)
        {
            if unfilled_port(descriptor, node, &outputs.values, needed).is_none() {
                let outcome = match tier {
                    Tier::Memory => NodeOutcome::MemoryHit,
                    Tier::Disk => NodeOutcome::DiskHit,
                };
                // Made before M5, so nobody listened to it.
                if measure(&mut outputs) {
                    cache.put(node.key, descriptor.cost, &outputs);
                }
                return Ok((outcome, outputs));
            }
            if descriptor.renders_set() {
                existing = Some(outputs);
            }
        }
    }
    let missing: Option<BTreeSet<String>> = match (needed, &existing) {
        (Some(ports), Some(cached)) => Some(
            ports
                .iter()
                .filter(|port| !cached.values.contains_key(*port))
                .cloned()
                .collect(),
        ),
        _ => needed.cloned(),
    };
    let mut outputs = run_it(missing.as_ref())?;
    if let Some(mut prior) = existing {
        prior.values.extend(outputs.values);
        prior.fallbacks.extend(outputs.fallbacks);
        outputs = prior;
    }
    // An Asset source may give a video that was still to be measured when the
    // Run was compiled.
    measure(&mut outputs);
    if !supervisor.is_cancelled() {
        if descriptor.renders_set() {
            outputs = cache.merge_memory(node.key, &outputs);
        } else {
            cache.put(node.key, descriptor.cost, &outputs);
        }
    }
    Ok((NodeOutcome::Executed, outputs))
}

/// Where each Node of a Run stands.
#[derive(Clone, PartialEq)]
enum NodeState {
    Waiting,
    Running {
        ticket: Ticket,
        /// Whether another Node's execution of the same key is carried out
        /// for both.
        shared: bool,
    },
    Done(NodeOutputs),
    Failed,
    Skipped,
}

/// Which Nodes of a Run are ready, running and finished. A Node is named by
/// its position in the DAG.
struct Schedule {
    states: Vec<NodeState>,
    /// The Nodes fed by each Node.
    downstream: Vec<Vec<usize>>,
    /// How many Nodes feeding each Node are still to finish.
    upstream_left: Vec<usize>,
}

impl Schedule {
    fn new(dag: &ExecutionDag, index: &BTreeMap<NodeId, usize>) -> Schedule {
        let nodes = &dag.nodes;
        let mut downstream = vec![Vec::new(); nodes.len()];
        let mut upstream_left = vec![0usize; nodes.len()];
        for (i, node) in nodes.iter().enumerate() {
            let mut feeding: Vec<usize> = node.inputs.iter().map(|x| index[&x.from.node]).collect();
            feeding.sort_unstable();
            feeding.dedup();
            upstream_left[i] = feeding.len();
            for from in feeding {
                downstream[from].push(i);
            }
        }
        Schedule {
            states: vec![NodeState::Waiting; nodes.len()],
            downstream,
            upstream_left,
        }
    }

    /// The Nodes nothing feeds, which can start at once.
    fn sources(&self) -> Vec<usize> {
        (0..self.states.len())
            .filter(|&i| self.upstream_left[i] == 0)
            .collect()
    }

    fn is_over(&self) -> bool {
        !self
            .states
            .iter()
            .any(|s| matches!(s, NodeState::Waiting | NodeState::Running { .. }))
    }

    /// Finishes Node `i` with `outputs`, and returns the Nodes now ready.
    fn succeed(&mut self, i: usize, outputs: NodeOutputs) -> Vec<usize> {
        self.states[i] = NodeState::Done(outputs);
        let mut ready = Vec::new();
        for &next in &self.downstream[i] {
            self.upstream_left[next] -= 1;
            if self.upstream_left[next] == 0 && self.states[next] == NodeState::Waiting {
                ready.push(next);
            }
        }
        ready
    }

    /// Fails Node `i`, and returns the Nodes downstream of it, now skipped,
    /// in DAG order.
    fn fail(&mut self, i: usize) -> Vec<usize> {
        self.states[i] = NodeState::Failed;
        let mut reached = vec![false; self.states.len()];
        let mut stack = self.downstream[i].clone();
        while let Some(next) = stack.pop() {
            if !std::mem::replace(&mut reached[next], true) {
                stack.extend(&self.downstream[next]);
            }
        }
        // Nothing downstream of a failure can have started.
        let skipped: Vec<usize> = (0..self.states.len())
            .filter(|&j| reached[j] && self.states[j] == NodeState::Waiting)
            .collect();
        for &j in &skipped {
            self.states[j] = NodeState::Skipped;
        }
        skipped
    }
}

/// Drives one Run from its first Node to its Take, and publishes its events.
struct Coordinator {
    runner: Arc<Runner>,
    project: ProjectId,
    run: RunId,
    dag: ExecutionDag,
    /// Whether a Run of this DAG completes the graph's Output Nodes.
    yields_take: bool,
    env: Arc<NodeEnv>,
    events: EventBus,
    cache: Arc<NodeCache>,
    writer: WriterClient,
    inbox: Receiver<Message>,
    /// Consent to the executions this Run listens to.
    outbox: Sender<Message>,
    /// Set once this Run is to stop. Shared with those executions.
    stopped: StopFlag,
    /// Each Node's position in the DAG.
    index: BTreeMap<NodeId, usize>,
}

impl Coordinator {
    fn coordinate(self) {
        // Published here, so a Run that never got a thread announces nothing.
        self.publish(Event::RunStarted {
            project: self.project,
            run: self.run,
            owner: self.dag.owner,
            est_cost_usd: self.dag.est_cost_usd,
        });
        let mut schedule = Schedule::new(&self.dag, &self.index);
        if !self.is_cancelled() {
            for i in schedule.sources() {
                self.start_node(i, &mut schedule);
            }
        }
        let mut failure = None;
        while !self.is_cancelled() && !schedule.is_over() {
            let message = self
                .inbox
                .recv()
                .expect("the coordinator holds a sender of its own");
            let Message::Node(i, update) = message else {
                continue;
            };
            match update {
                Update::FellBack(fallback, cost) => self.publish_fell_back(i, fallback, cost),
                Update::Submitted(job, endpoint) => self.publish_submitted(i, job, endpoint),
                Update::Progress(progress, phase) => self.publish(Event::NodeProgress {
                    project: self.project,
                    run: self.run,
                    node: self.dag.nodes[i].id,
                    progress,
                    phase,
                }),
                Update::Previewed(stream, pts) => self.publish(Event::Preview {
                    project: self.project,
                    run: self.run,
                    node: self.dag.nodes[i].id,
                    stream,
                    pts,
                }),
                // A cancelled Run takes no more results.
                Update::Landed { .. } if self.is_cancelled() => {}
                Update::Landed { result, blobs } => {
                    self.settle(i, result, &blobs, &mut schedule, &mut failure);
                }
            }
        }
        self.stop_listening(&schedule);
        let (outcome, take) = match (self.runner.live.end(self.run), failure) {
            (Some(Stopped::Cancelled), _) => (RunOutcome::Cancelled, None),
            (Some(Stopped::ProjectClosed), _) => {
                let closed = RunOutcome::Failed {
                    reason: "the project was closed".to_owned(),
                    failure: None,
                };
                (closed, None)
            }
            (None, Some(failed)) => (failed, None),
            (None, None) => self.yield_take(&schedule.states),
        };
        self.publish(Event::RunFinished {
            project: self.project,
            run: self.run,
            outcome,
            take,
        });
    }

    /// Finishes Node `i` as its execution ended, and starts or skips what
    /// that decides. A result of another Run's that this one doesn't take, as
    /// it was made on an Endpoint a pin rules out, is made again.
    fn settle(
        &self,
        i: usize,
        result: NodeResult,
        blobs: &BlobStore,
        schedule: &mut Schedule,
        failure: &mut Option<RunOutcome>,
    ) {
        let node = &self.dag.nodes[i];
        let shared = matches!(schedule.states[i], NodeState::Running { shared: true, .. });
        if shared
            && let Ok((_, outputs)) = &result
            && (!self.env.takes(&outputs.fallbacks) || !self.has_needed(node, outputs))
        {
            return self.start_node(i, schedule);
        }
        let result = result.and_then(|(outcome, outputs)| {
            if shared {
                self.adopt(node, &outputs, blobs)?;
            }
            Ok((outcome, outputs))
        });
        match result {
            Ok((outcome, outputs)) => {
                let ready = schedule.succeed(i, outputs);
                self.publish_finished(node.id, outcome);
                for next in ready {
                    self.start_node(next, schedule);
                }
            }
            Err(NodeFailure {
                error,
                tried,
                missed,
            }) => {
                let reason = error.to_string();
                let kind = match error {
                    ExecError::Failed { failure, .. } => failure,
                    ExecError::Cancelled => None,
                };
                failure.get_or_insert_with(|| RunOutcome::Failed {
                    reason: format!("Node {} failed: {reason}", node.id),
                    failure: kind,
                });
                let failed = NodeOutcome::Failed {
                    reason,
                    failure: kind,
                    tried,
                    missed,
                };
                self.publish_finished(node.id, failed);
                for skipped in schedule.fail(i) {
                    self.publish_finished(self.dag.nodes[skipped].id, NodeOutcome::Skipped);
                }
            }
        }
    }

    /// Leaves whatever a cancelled Run still had running. A Job it had
    /// submitted is still announced.
    fn stop_listening(&self, schedule: &Schedule) {
        for state in &schedule.states {
            if let NodeState::Running { ticket, .. } = state {
                self.runner.in_flight.leave(*ticket);
            }
        }
        while let Ok(message) = self.inbox.try_recv() {
            match message {
                Message::Node(i, Update::FellBack(fallback, cost)) => {
                    self.publish_fell_back(i, fallback, cost);
                }
                Message::Node(i, Update::Submitted(job, endpoint)) => {
                    self.publish_submitted(i, job, endpoint);
                }
                _ => {}
            }
        }
    }

    fn is_cancelled(&self) -> bool {
        self.stopped.get().is_some()
    }

    fn publish(&self, event: Event) {
        self.events.publish(&event);
    }

    fn publish_submitted(&self, i: usize, job: JobId, endpoint: EndpointId) {
        self.publish(Event::JobSubmitted {
            project: self.project,
            run: self.run,
            node: self.dag.nodes[i].id,
            endpoint,
            job,
        });
    }

    fn publish_fell_back(&self, i: usize, fallback: Box<Fallback>, cost: Estimate) {
        self.publish(Event::FallbackUsed {
            project: self.project,
            run: self.run,
            node: self.dag.nodes[i].id,
            fallback,
            cost,
        });
    }

    fn publish_finished(&self, node: NodeId, outcome: NodeOutcome) {
        self.publish(Event::NodeFinished {
            project: self.project,
            run: self.run,
            node,
            outcome,
        });
    }

    /// Makes the outputs of an execution this Run didn't carry out its own.
    fn adopt(
        &self,
        node: &DagNode,
        outputs: &NodeOutputs,
        from: &BlobStore,
    ) -> Result<(), ExecError> {
        let Some(descriptor) = self.runner.services.node_types.get(&node.node_type) else {
            return Ok(());
        };
        self.cache
            .adopt(node.key, descriptor.cost, outputs, from)
            .map_err(|error| ExecError::failed(format!("cannot take the shared result: {error}")))
    }

    fn has_needed(&self, node: &DagNode, outputs: &NodeOutputs) -> bool {
        let Some(descriptor) = self.runner.services.node_types.get(&node.node_type) else {
            return true;
        };
        let needed = needed_outputs(&self.dag, descriptor, node);
        unfilled_port(descriptor, node, &outputs.values, needed.as_ref()).is_none()
    }

    /// Hands Node `i` its inputs and queues it on its pool.
    fn start_node(&self, i: usize, schedule: &mut Schedule) {
        let node = self.dag.nodes[i].clone();
        let mut inputs = NodeOutputs::default();
        for input in &node.inputs {
            let from = &schedule.states[self.index[&input.from.node]];
            if let NodeState::Done(outputs) = from {
                let value = outputs.values.get(&input.from.port).cloned();
                let value = value.map(|value| (input.port.clone(), value));
                inputs.values.extend(value);
                inputs.fallbacks.extend(outputs.fallbacks.clone());
            }
        }
        let needed = self
            .runner
            .services
            .node_types
            .get(&node.node_type)
            .and_then(|descriptor| needed_outputs(&self.dag, descriptor, &node));
        let outbox = self.outbox.clone();
        let stopped = self.stopped.clone();
        let is_cached = || match &needed {
            Some(_) => self
                .runner
                .services
                .node_types
                .get(&node.node_type)
                .and_then(|descriptor| {
                    let outputs = self.cache.peek(&node.key, descriptor.cost)?;
                    let ok = unfilled_port(descriptor, &node, &outputs.values, needed.as_ref())
                        .is_none()
                        && self.env.takes(&outputs.fallbacks);
                    ok.then_some(())
                })
                .is_some(),
            None => {
                let cached = self.cache.on_disk(&node.key);
                cached.is_some_and(|fallbacks| self.env.takes(&fallbacks))
            }
        };
        let tell = move |update| {
            // A coordinator that stopped listening has left first.
            let _ = outbox.send(Message::Node(i, update));
        };
        let in_flight = &self.runner.in_flight;
        let (ticket, execution) = in_flight.join(node.key, stopped, is_cached, tell);
        schedule.states[i] = NodeState::Running {
            ticket,
            shared: execution.is_none(),
        };
        let Some(execution) = execution else {
            return;
        };
        let (runner, env, cache) = (self.runner.clone(), self.env.clone(), self.cache.clone());
        let run = self.run;
        let work = move || {
            let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                let call = NodeCall {
                    run,
                    node: &node,
                    wanted: needed.as_ref(),
                };
                cached_or_execute(
                    &runner.services.node_types,
                    &cache,
                    &env,
                    call,
                    &inputs,
                    &*execution,
                )
            }))
            .unwrap_or_else(|_| Err(ExecError::failed("the executor panicked").into()));
            runner
                .in_flight
                .land(node.key, &execution, result, &env.home.blobs);
        };
        // A Node with a routed Endpoint waits on a Job (ADR-0019).
        let endpoint = self.dag.nodes[i].endpoint.as_ref();
        let waits = endpoint.and_then(|endpoint| self.runner.job_waits.get(&endpoint.provider));
        // Without its Provider the Node fails at once.
        waits.unwrap_or(&self.runner.cpu).spawn(work);
    }

    /// What `outputs`, which are those of `node`, were made with, now that all
    /// of `states` are done.
    fn made_with(
        &self,
        node: NodeId,
        outputs: &NodeOutputs,
        states: &[NodeState],
    ) -> Vec<MadeWith> {
        let behind = Behind {
            dag: &self.dag,
            fallbacks: &outputs.fallbacks,
            endpoints: &self.runner.services.providers.endpoints(),
        };
        behind.made_with(node, |behind| match &states[self.index[&behind.id]] {
            NodeState::Done(outputs) => Some(outputs.made_with.as_deref().cloned()),
            _ => unreachable!("every Node of a Run without failures finished"),
        })
    }

    /// The Take of a Run whose every Node finished, kept through the writer,
    /// if it completed the graph's Output Nodes and there are any.
    fn yield_take(&self, states: &[NodeState]) -> (RunOutcome, Option<crate::take::TakeId>) {
        if !self.yields_take {
            return (RunOutcome::Succeeded, None);
        }
        let mut media = Vec::new();
        let mut fallbacks = Fallbacks::new();
        for (node, state) in self.dag.nodes.iter().zip(states) {
            if !node.output {
                continue;
            }
            let NodeState::Done(outputs) = state else {
                unreachable!("every Node of a Run without failures finished");
            };
            fallbacks.extend(outputs.fallbacks.clone());
            let words = outputs.values.values().find_map(Value::as_words);
            let made_with = self.made_with(node.id, outputs, states);
            // Compile checked that an Output Node outputs media that a Take can
            // hold. Whatever it makes in 3D besides stays in the cache. Emit in
            // port declaration order so a multi-pass Node's primary picture
            // (such as Render Set's `guide`) is first for playback and Timeline.
            let ordered: Vec<&Value> = match self.runner.services.node_types.get(&node.node_type) {
                Some(descriptor) => descriptor
                    .outputs
                    .iter()
                    .filter_map(|port| outputs.values.get(&port.name))
                    .collect(),
                None => outputs.values.values().collect(),
            };
            media.extend(
                ordered
                    .into_iter()
                    .filter_map(Value::as_media)
                    .filter(|m| !m.spec.kind().is_three_d())
                    .map(|m| TakeMedia {
                        node: node.id,
                        key: node.key,
                        made: Made {
                            media: m.clone(),
                            user_media: node.makes_user_media,
                            made_with: made_with.clone(),
                        },
                        words: words.filter(|_| m.spec.sound().is_some()).cloned(),
                    }),
            );
        }
        if media.is_empty() {
            return (RunOutcome::Succeeded, None);
        }
        let behind = self.dag.nodes.iter().filter_map(|node| {
            let fallback = fallbacks.get(&node.key)?.clone();
            let node = node.id;
            Some(TakeFallback { node, fallback })
        });
        let made = NewTake {
            compiled_at: self.dag.revision,
            media,
            characters: character_lock::behind(&self.dag, &fallbacks),
            fallbacks: behind.collect(),
        };
        match self.writer.keep_take(self.dag.owner, made) {
            Ok(take) => (RunOutcome::Succeeded, Some(take)),
            Err(error) => (
                RunOutcome::Failed {
                    reason: format!("the Take could not be kept: {error}"),
                    failure: None,
                },
                None,
            ),
        }
    }
}

/// Runs single Nodes outside any Run, exactly as a Run executes them: with
/// the registered executor, the Job layer, and Job outputs ingested into a
/// blob folder of its own. For `Executor` contract suites.
pub struct NodeHarness {
    node_types: Arc<NodeRegistry>,
    env: NodeEnv,
}

impl NodeHarness {
    /// A harness over `services`, ingesting Job outputs into `blobs`, an
    /// existing folder.
    pub fn new(services: &Services, blobs: &Path) -> std::io::Result<NodeHarness> {
        let slots = JobSlots::new(
            services.job_limits_file.clone(),
            services.providers.providers(),
        );
        Ok(NodeHarness {
            node_types: services.node_types.clone(),
            env: NodeEnv {
                jobs: Arc::new(JobLayer::new(
                    services,
                    Arc::new(slots),
                    WeightNews::to_nobody(services),
                )?),
                home: JobHome {
                    blobs: BlobStore::new(blobs.to_owned()),
                    project: None,
                },
                reader: services.media_reader.clone(),
                three_d_reader: services.three_d_reader.clone(),
                writer: services.media_writer.clone(),
                previews: services.previews.clone(),
                clearance: None,
                standby: None,
            },
        })
    }

    /// Executes `node` with `inputs`, stopping once `cancel` is set.
    pub fn execute(
        &self,
        node: &DagNode,
        inputs: &Values,
        cancel: &AtomicBool,
    ) -> Result<Values, ExecError> {
        let (run, attempt) = (
            RunId(0),
            Attempt::new(Fallbacks::new(), Estimate::default(), None),
        );
        execute(
            &self.node_types,
            &self.env,
            NodeCall {
                run,
                node,
                wanted: None,
            },
            &attempt,
            inputs,
            cancel,
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::exec::Executor;

    /// An executor that outputs nothing, for tests that never run Nodes.
    pub(crate) struct NoOp;

    impl Executor for NoOp {
        fn execute(&self, _: &ExecCtx<'_>, _: &Values) -> Result<Values, ExecError> {
            Ok(Values::new())
        }
    }
}
