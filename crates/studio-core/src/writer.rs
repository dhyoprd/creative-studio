//! Each open project's single writer (ADR-0008): one thread that owns the
//! project's bundle and state and applies its requests one at a time.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;

use crate::acceptance::UnknownJobs;
use crate::analysis::AnalysisId;
use crate::api::{Event, Mutation, Reply, Snapshot};
use crate::asset::{self, Readers};
use crate::blobs::{BlobHash, BlobStore};
use crate::bundle::Bundle;
use crate::cache::MemoryCache;
use crate::camera::CameraTimes;
use crate::cloning::{CloningOutcome, MadeClone, VoiceClone};
use crate::compile::{CacheKey, DagNode, ExecutionDag, choices, compile_asking, rejected};
use crate::cue::CueId;
use crate::edit::{Change, Edit, Report};
use crate::error::Error;
use crate::events::EventBus;
use crate::export::{Export, ExportPlan, ExportRecord, ExportSettings, destination};
use crate::fallback::Asks;
use crate::graph::NodeId;
use crate::ledger::{JobChange, JobRecord, JobRecordId, JobState, NewJob, Spend, Timestamp};
use crate::media::VideoSound;
use crate::model::{Project, ProjectId, Revision, State};
use crate::owner::Owner;
use crate::playback::{PlaybackPlan, PlaybackRequest};
use crate::providers::{Capability, ProviderRegistry};
use crate::routing::weights_for;
use crate::routing::{Circumstances, RoutingPolicy};
use crate::run::{NewTake, Surroundings};
use crate::simple_shape::{self, PlacedShape, SimpleShape};
use crate::storyboard::{Shot, ShotId};
use crate::take::TakeId;
use crate::voice::{ProviderVoice, VoiceId};

/// What a project's writer can be asked to do.
pub(crate) enum ProjectOp {
    Change(Change),
    /// Ingests the file at the path, then applies [`Change::ImportMedia`].
    /// The copy runs on the writer, so the project's other requests wait
    /// for it.
    ImportMedia(PathBuf),
    /// Copies the shape into the bundle, then applies [`Change::AddSimpleShape`].
    AddSimpleShape(SimpleShape),
    /// The same with [`Change::PlaceSimpleShape`].
    PlaceSimpleShape(SimpleShape, PlacedShape),
    Undo,
    Redo,
    Snapshot,
    /// Says where a Shot's camera is at some moments.
    SampleCamera {
        shot: ShotId,
        times: CameraTimes,
    },
    /// Gives a Shot's resolved Set.
    ResolveSet(ShotId),
    /// Reads a Shot's camera as Camera Moves.
    ReadCameraMoves(ShotId),
    /// Says how a Cue fits its Shots.
    CueFit(CueId),
    /// Lists a Shot's or a Cue's Takes.
    ListTakes(Owner),
    /// Lists the Export history.
    ListExports,
    /// Lists the Endpoints that offer a Capability, and which of them the
    /// project's Routing Policy rules out.
    ListEndpoints {
        capability: Capability,
        providers: Arc<ProviderRegistry>,
        circumstances: Circumstances,
    },
    /// Lists what a Node may be pinned to.
    ListNodeEndpoints {
        owner: Owner,
        node: NodeId,
        surroundings: Surroundings,
    },
    /// Lists the Job ledger.
    ListJobs,
    /// Notes in the ledger that a Job is to be cancelled, for whoever drives
    /// it to act on.
    CancelJob(JobRecordId),
    /// Dismisses an `unknown` Job.
    DismissJob(JobRecordId),
}

/// What a writer is asked: a client's request, or the engine's own.
enum Work {
    /// A client's request, answered with a [`Reply`].
    Client(ProjectOp),
    /// Keeps a Run's result as a Take: [`Change::AddTake`], or if its owner
    /// already holds that result, [`Change::SelectTake`]. Unlike a client's
    /// change it is not recorded for undo, so undo keeps reverting the
    /// client's own edits.
    KeepTake { owner: Owner, made: NewTake },
    /// Notes what sound these videos have. Not recorded for undo either.
    KeepSounds(BTreeMap<BlobHash, VideoSound>),
    /// Keeps the clone that a Job made, and binds the Job's Voice to it. Only
    /// the binding is recorded for undo.
    KeepClone { job: JobRecordId, made: MadeClone },
    /// Names the Job in the ledger that is cloning this Voice, unless somebody
    /// has cancelled it.
    Cloning(VoiceId),
    /// Notes that the Provider lets this clone be used. Not recorded for undo.
    VerifyClone {
        clone: ProviderVoice,
        verified: bool,
    },
    /// Forgets this clone, which its Provider has removed, and every binding to
    /// it. Not recorded for undo.
    ForgetClone(ProviderVoice),
    /// Forgets this clone, which somebody deleted at its Provider. What is bound
    /// to it stays so, and says that it is gone. Not recorded for undo.
    LoseClone(ProviderVoice),
    /// Compiles a Shot's or a Cue's Node Graph as of the current revision, in the
    /// surroundings that were current when the request was made.
    Compile {
        owner: Owner,
        surroundings: Surroundings,
    },
    /// Finds the Jobs of unknown fate that a new one, for this Node if any,
    /// making what this key names, would repeat.
    UnknownJobs {
        owner: Option<Owner>,
        node: Option<NodeId>,
        key: CacheKey,
    },
    /// Hands out the id of a new analysis.
    BeginAnalysis,
    /// Plans a client's Export of the Timeline as of the current revision.
    PlanExport(ExportSettings),
    /// Adds a finished Export to the history.
    RecordExport(ExportRecord),
    /// Plans a client's Playback of a Shot's Take or an Asset as of the
    /// current revision.
    PlanPlayback(PlaybackRequest),
    /// Adds up what the ledger's Jobs cost.
    ReadSpend,
    /// Adds a Job to the ledger before it is submitted, if the project's
    /// budget has room for it.
    RecordJob(Box<NewJob>),
    /// Writes what became of a Job into the ledger.
    ChangeJob(JobRecordId, JobChange),
    /// Reads a Job's record.
    ReadJob(JobRecordId),
}

/// What the writer hands back for one piece of [`Work`].
enum Done {
    Reply(Box<Reply>),
    /// The Take holding a Run's result.
    Take(TakeId),
    Compiled(Box<Compiled>),
    UnknownJobs(Vec<JobRecordId>),
    Spend(Spend),
    Analysis(AnalysisId),
    /// An Export, ready to render.
    Export(Box<Export>),
    Recorded,
    Cloning(Option<JobRecordId>),
    /// A Playback plan, ready to play.
    Playback(PlaybackPlan),
    /// A Job's place in the ledger.
    Job(JobRecordId),
    /// A Job's record.
    JobRecord(Box<JobRecord>),
}

/// A Shot's Execution DAG, with what the project's Routing Policy was when it
/// was compiled, so that both are of one revision.
pub(crate) struct Compiled {
    pub(crate) dag: ExecutionDag,
    /// What its Nodes asked Routing for.
    pub(crate) asks: Asks,
    pub(crate) policy: RoutingPolicy,
    /// The project's clones.
    pub(crate) clones: Vec<VoiceClone>,
}

struct Message {
    expect_revision: Option<Revision>,
    work: Work,
    reply: Sender<Result<Done, Error>>,
}

/// What a writer's inbox carries.
enum Inbox {
    Message(Box<Message>),
    /// Stop once every earlier message is applied.
    Close,
}

/// The engine's side of a running writer.
pub(crate) struct WriterHandle {
    name: String,
    sender: Sender<Inbox>,
    blobs: BlobStore,
    memory: Arc<MemoryCache>,
    thread: JoinHandle<()>,
}

/// A cheap, cloneable way to send requests to one writer.
#[derive(Clone)]
pub(crate) struct WriterClient {
    sender: Sender<Inbox>,
    blobs: BlobStore,
    memory: Arc<MemoryCache>,
}

impl WriterHandle {
    pub(crate) fn spawn(
        id: ProjectId,
        bundle: Bundle,
        state: State,
        revision: Revision,
        events: EventBus,
        readers: Readers,
    ) -> std::io::Result<WriterHandle> {
        let name = state.project.name.clone();
        let blobs = bundle.blobs().clone();
        let (sender, inbox) = mpsc::channel();
        let writer = Writer {
            id,
            bundle,
            state,
            revision,
            history: History::default(),
            events,
            readers,
        };
        let thread = std::thread::Builder::new()
            .name(format!("studio-writer-{id}"))
            .spawn(move || writer.run(inbox))?;
        Ok(WriterHandle {
            name,
            sender,
            blobs,
            memory: Arc::default(),
            thread,
        })
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn client(&self) -> WriterClient {
        WriterClient {
            sender: self.sender.clone(),
            blobs: self.blobs.clone(),
            memory: self.memory.clone(),
        }
    }

    /// Applies every request already sent, then stops the writer and closes
    /// the bundle. Returns once the bundle is closed on disk. Clients still
    /// held, such as a Run's, have their later requests refused.
    pub(crate) fn close(self) {
        // A writer that stopped already has dropped its inbox.
        let _ = self.sender.send(Inbox::Close);
        // A writer that panicked has already dropped its bundle; there is
        // nothing more to close.
        let _ = self.thread.join();
    }
}

impl WriterClient {
    pub(crate) fn request(
        &self,
        expect_revision: Option<Revision>,
        op: ProjectOp,
    ) -> Result<Reply, Error> {
        match self.send(expect_revision, Work::Client(op))? {
            Done::Reply(reply) => Ok(*reply),
            _ => Err(unexpected()),
        }
    }

    /// Compiles the Node Graph of `owner` as of the current revision.
    pub(crate) fn compile(
        &self,
        expect_revision: Option<Revision>,
        owner: Owner,
        surroundings: Surroundings,
    ) -> Result<Compiled, Error> {
        let work = Work::Compile {
            owner,
            surroundings,
        };
        match self.send(expect_revision, work)? {
            Done::Compiled(compiled) => Ok(*compiled),
            _ => Err(unexpected()),
        }
    }

    /// The project as it stands.
    pub(crate) fn project(&self, expect_revision: Option<Revision>) -> Result<Project, Error> {
        match self.request(expect_revision, ProjectOp::Snapshot)? {
            Reply::Snapshot { snapshot } => Ok(snapshot.project),
            _ => Err(unexpected()),
        }
    }

    /// The project's Routing Policy as it stands.
    pub(crate) fn routing_policy(&self) -> Result<RoutingPolicy, Error> {
        Ok(self.project(None)?.routing_policy)
    }

    /// An id for a new analysis, never to be handed out again.
    pub(crate) fn begin_analysis(&self) -> Result<AnalysisId, Error> {
        match self.send(None, Work::BeginAnalysis)? {
            Done::Analysis(id) => Ok(id),
            _ => Err(unexpected()),
        }
    }

    /// Plans an Export as `settings` say and gives it its id.
    pub(crate) fn plan_export(
        &self,
        expect_revision: Option<Revision>,
        settings: ExportSettings,
    ) -> Result<Export, Error> {
        match self.send(expect_revision, Work::PlanExport(settings))? {
            Done::Export(export) => Ok(*export),
            _ => Err(unexpected()),
        }
    }

    /// Plans a playback of `request`'s source as of the current revision.
    pub(crate) fn plan_playback(
        &self,
        expect_revision: Option<Revision>,
        request: PlaybackRequest,
    ) -> Result<PlaybackPlan, Error> {
        match self.send(expect_revision, Work::PlanPlayback(request))? {
            Done::Playback(plan) => Ok(plan),
            _ => Err(unexpected()),
        }
    }

    /// Adds a finished Export to the project's history.
    pub(crate) fn record_export(&self, record: ExportRecord) -> Result<(), Error> {
        match self.send(None, Work::RecordExport(record))? {
            Done::Recorded => Ok(()),
            _ => Err(unexpected()),
        }
    }

    /// What the project has spent on Jobs so far.
    pub(crate) fn spend(&self) -> Result<Spend, Error> {
        match self.send(None, Work::ReadSpend)? {
            Done::Spend(spend) => Ok(spend),
            _ => Err(unexpected()),
        }
    }

    /// Records `job` in the ledger as submitting, or refuses it with
    /// [`Error::OverBudget`]. It is durable once this returns, so the request
    /// may then be sent.
    pub(crate) fn record_job(&self, job: NewJob) -> Result<JobRecordId, Error> {
        match self.send(None, Work::RecordJob(Box::new(job)))? {
            Done::Job(id) => Ok(id),
            _ => Err(unexpected()),
        }
    }

    /// Writes what became of the Job `id` into the ledger. It is durable once
    /// this returns. A Job that is over stays as it ended.
    pub(crate) fn change_job(&self, id: JobRecordId, change: JobChange) -> Result<(), Error> {
        match self.send(None, Work::ChangeJob(id, change))? {
            Done::Recorded => Ok(()),
            _ => Err(unexpected()),
        }
    }

    /// The Jobs of unknown fate that a Job for `node` of `owner`, if of
    /// anybody, would repeat.
    fn unknown_jobs(
        &self,
        owner: Option<Owner>,
        node: &DagNode,
    ) -> Result<Vec<JobRecordId>, Error> {
        let work = Work::UnknownJobs {
            owner,
            node: owner.map(|_| node.id),
            key: node.key,
        };
        match self.send(None, work)? {
            Done::UnknownJobs(jobs) => Ok(jobs),
            _ => Err(unexpected()),
        }
    }

    /// The ledger's record of the Job `id`, or [`Error::JobNotFound`].
    pub(crate) fn job(&self, id: JobRecordId) -> Result<JobRecord, Error> {
        match self.send(None, Work::ReadJob(id))? {
            Done::JobRecord(job) => Ok(*job),
            _ => Err(unexpected()),
        }
    }

    /// Keeps what a Run `made` as the selected Take of `owner`: the Take that
    /// already holds it, or a new one with an Asset for each of its media.
    pub(crate) fn keep_take(&self, owner: Owner, made: NewTake) -> Result<TakeId, Error> {
        match self.send(None, Work::KeepTake { owner, made })? {
            Done::Take(take) => Ok(take),
            _ => Err(unexpected()),
        }
    }

    /// Notes what sound the project's videos have, by their bytes.
    pub(crate) fn keep_sounds(&self, sounds: BTreeMap<BlobHash, VideoSound>) -> Result<(), Error> {
        match self.send(None, Work::KeepSounds(sounds))? {
            Done::Recorded => Ok(()),
            _ => Err(unexpected()),
        }
    }

    /// Keeps the clone `made` by the Job `id`, which is durable once this
    /// returns. Keeping it again changes nothing.
    pub(crate) fn keep_clone(&self, job: JobRecordId, made: MadeClone) -> Result<(), Error> {
        match self.send(None, Work::KeepClone { job, made })? {
            Done::Recorded => Ok(()),
            _ => Err(unexpected()),
        }
    }

    /// The Job in the ledger that is cloning `voice`, unless somebody has
    /// cancelled it.
    pub(crate) fn cloning(&self, voice: VoiceId) -> Result<Option<JobRecordId>, Error> {
        match self.send(None, Work::Cloning(voice))? {
            Done::Cloning(job) => Ok(job),
            _ => Err(unexpected()),
        }
    }

    /// Notes whether `clone` is `verified`.
    pub(crate) fn clone_is_verified(
        &self,
        clone: ProviderVoice,
        verified: bool,
    ) -> Result<(), Error> {
        match self.send(None, Work::VerifyClone { clone, verified })? {
            Done::Recorded => Ok(()),
            _ => Err(unexpected()),
        }
    }

    /// Notes that `clone` is no longer at its Provider, where nobody here had it
    /// removed.
    pub(crate) fn clone_is_gone(&self, clone: ProviderVoice) -> Result<(), Error> {
        match self.send(None, Work::LoseClone(clone))? {
            Done::Recorded => Ok(()),
            _ => Err(unexpected()),
        }
    }

    /// Forgets `clone`, which its Provider has removed.
    pub(crate) fn forget_clone(&self, clone: ProviderVoice) -> Result<Reply, Error> {
        match self.send(None, Work::ForgetClone(clone))? {
            Done::Reply(reply) => Ok(*reply),
            _ => Err(unexpected()),
        }
    }

    /// Whether both send to the same writer.
    pub(crate) fn is_of(&self, other: &WriterClient) -> bool {
        Arc::ptr_eq(&self.memory, &other.memory)
    }

    /// The project's blobs, which Runs ingest Job outputs into.
    pub(crate) fn blobs(&self) -> &BlobStore {
        &self.blobs
    }

    /// The open project's memory cache tier, which its Runs share.
    pub(crate) fn memory(&self) -> &Arc<MemoryCache> {
        &self.memory
    }

    fn send(&self, expect_revision: Option<Revision>, work: Work) -> Result<Done, Error> {
        let (reply, response) = mpsc::channel();
        let gone = || Error::Internal {
            message: "the project's writer stopped".to_owned(),
        };
        self.sender
            .send(Inbox::Message(Box::new(Message {
                expect_revision,
                work,
                reply,
            })))
            .map_err(|_| gone())?;
        response.recv().map_err(|_| gone())?
    }
}

/// The ledger as the Runs of one Shot or Cue ask it, or what is done outside
/// any Run.
pub(crate) struct OwnerLedger {
    pub(crate) writer: WriterClient,
    pub(crate) owner: Option<Owner>,
}

impl UnknownJobs for OwnerLedger {
    fn of(&self, node: &DagNode) -> Result<Vec<JobRecordId>, Error> {
        self.writer.unknown_jobs(self.owner, node)
    }
}

struct Writer {
    id: ProjectId,
    bundle: Bundle,
    state: State,
    revision: Revision,
    history: History,
    events: EventBus,
    readers: Readers,
}

impl Writer {
    /// Applies requests until told to stop, or until every client is gone.
    fn run(mut self, inbox: Receiver<Inbox>) {
        for inbox in inbox {
            let Inbox::Message(message) = inbox else {
                return;
            };
            let result = self.handle(message.expect_revision, message.work);
            // The requester may have given up waiting; the work is done either way.
            let _ = message.reply.send(result);
        }
    }

    fn handle(&mut self, expect_revision: Option<Revision>, work: Work) -> Result<Done, Error> {
        if let Some(expected) = expect_revision
            && expected != self.revision
        {
            return Err(Error::StaleRevision {
                expected,
                current: self.revision,
            });
        }
        match work {
            Work::Client(op) => self.reply(op).map(Box::new).map(Done::Reply),
            Work::KeepTake { owner, made } => self.keep_take(owner, made).map(Done::Take),
            Work::KeepSounds(sounds) => {
                self.keep_sounds(&sounds)?;
                Ok(Done::Recorded)
            }
            Work::KeepClone { job, made } => {
                self.keep_clone(job, made)?;
                Ok(Done::Recorded)
            }
            Work::Cloning(voice) => {
                let going = self.bundle.unfinished_jobs()?;
                let is_it = |job: &JobRecord| {
                    let of = job.cloning.as_ref().map(|of| of.voice);
                    of == Some(voice) && job.cancel_requested_at.is_none()
                };
                let cloning = going.iter().find(|job| is_it(&job.record));
                Ok(Done::Cloning(cloning.map(|job| job.record.id)))
            }
            Work::VerifyClone { clone, verified } => {
                self.verify_clone(&clone, verified)?;
                Ok(Done::Recorded)
            }
            Work::LoseClone(clone) => {
                self.lose_clone(&clone)?;
                Ok(Done::Recorded)
            }
            Work::ForgetClone(clone) => self.forget_clone(clone).map(Box::new).map(Done::Reply),
            Work::Compile {
                owner,
                surroundings,
            } => {
                let project = &self.state.project;
                let (mut dag, asks) = compile_asking(
                    project,
                    owner,
                    self.revision,
                    &surroundings.node_types,
                    &surroundings.providers.endpoints(),
                    &surroundings.circumstances,
                    &|node, asks| surroundings.made_before(node, asks),
                )?;
                dag.warn_of_reroutes(&self.bundle.last_results(owner)?, &asks);
                Ok(Done::Compiled(Box::new(Compiled {
                    dag,
                    asks,
                    policy: project.routing_policy.clone(),
                    clones: project.clones.clone(),
                })))
            }
            Work::UnknownJobs { owner, node, key } => {
                let jobs = self.bundle.unknown_jobs(owner, node, &key)?;
                Ok(Done::UnknownJobs(jobs))
            }
            Work::BeginAnalysis => self.bundle.allocate_analysis().map(Done::Analysis),
            Work::PlanExport(settings) => {
                self.plan_export(settings).map(Box::new).map(Done::Export)
            }
            Work::RecordExport(record) => {
                self.bundle.record_export(&record)?;
                Ok(Done::Recorded)
            }
            Work::PlanPlayback(request) => self.plan_playback(&request).map(Done::Playback),
            Work::ReadSpend => self.spend().map(Done::Spend),
            Work::RecordJob(job) => {
                // In one step with the entry, so that no two Jobs are let
                // spend the same money.
                if let Some(budget) = self.state.project.routing_policy.budget {
                    self.spend()?.hold_to(budget, job.est_cost)?;
                }
                let job = self.bundle.record_job(&job, Timestamp::now())?;
                let id = job.id;
                self.publish_job(job);
                Ok(Done::Job(id))
            }
            Work::ChangeJob(id, change) => {
                self.change_job(id, &change)?;
                Ok(Done::Recorded)
            }
            Work::ReadJob(id) => {
                let job = self.bundle.job(id)?;
                Ok(Done::JobRecord(Box::new(job)))
            }
        }
    }

    fn spend(&self) -> Result<Spend, Error> {
        Ok(Spend::of(&self.bundle.jobs()?))
    }

    /// Writes `change` into the ledger and announces it, unless where the Job
    /// stands allows none or it is made already.
    fn change_job(&mut self, id: JobRecordId, change: &JobChange) -> Result<(), Error> {
        if let Some(job) = self.bundle.change_job(id, change, Timestamp::now())? {
            self.publish_job(job);
        }
        Ok(())
    }

    /// Announces where `job` stands by now, and how cloning a Voice ended if it
    /// did by that.
    fn publish_job(&self, job: JobRecord) {
        let cloned = job.cloning.as_ref().zip(CloningOutcome::of(&job));
        let cloned = cloned.map(|(of, outcome)| (of.voice, outcome));
        self.events.publish(&Event::JobUpdated {
            project: self.id,
            job: Box::new(job),
        });
        if let Some((voice, outcome)) = cloned {
            self.events.publish(&Event::VoiceCloningFinished {
                project: self.id,
                voice,
                outcome,
            });
        }
    }

    /// Plans playback of `request`'s source at the current revision, with
    /// every Clip's media resolved to its file.
    fn plan_playback(&self, request: &PlaybackRequest) -> Result<PlaybackPlan, Error> {
        PlaybackPlan::new(&self.state.project, self.bundle.blobs(), request)
    }

    fn plan_export(&mut self, settings: ExportSettings) -> Result<Export, Error> {
        let settings = ExportSettings {
            path: destination(&settings.path, self.bundle.path())?,
            ..settings
        };
        let plan = ExportPlan::new(&self.state.project, self.bundle.blobs(), settings.clone())?;
        let record = ExportRecord {
            export: self.bundle.allocate_export()?,
            revision: self.revision,
            settings,
        };
        Ok(Export {
            project: self.id,
            record,
            plan,
        })
    }

    /// The Take of `owner` holding what a Run `made`, made the selected one: an
    /// existing Take if one holds it already, else a new one.
    fn keep_take(&mut self, owner: Owner, made: NewTake) -> Result<TakeId, Error> {
        let project = &self.state.project;
        let target = project.owned(owner)?;
        if let Some(take) = target.take_holding(&made, &project.assets) {
            if target.selected_take != Some(take) {
                self.apply(Change::SelectTake { owner, take })?;
            }
            return Ok(take);
        }
        let added = self.apply(Change::AddTake { owner, made })?;
        match added {
            (_, Some(Report::Take(take))) => Ok(take),
            _ => Err(Error::Internal {
                message: "adding a Take handed out no Take id".to_owned(),
            }),
        }
    }

    fn keep_sounds(&mut self, sounds: &BTreeMap<BlobHash, VideoSound>) -> Result<(), Error> {
        let mut next = self.state.clone();
        let mut news = false;
        for asset in &mut next.project.assets {
            if let Some(sound) = sounds.get(&asset.blob) {
                news |= asset.spec.note_sound(sound.clone());
            }
        }
        if news {
            self.commit(next, Edit::All(Vec::new()), Mutation::MeasureSounds)?;
        }
        Ok(())
    }

    /// Keeps what `job` cloned, `made` by its Provider. Its Voice is bound to
    /// it, as one step to undo, unless it is deleted by now or the Job was to be
    /// cancelled.
    fn keep_clone(&mut self, job: JobRecordId, made: MadeClone) -> Result<(), Error> {
        let record = self.bundle.job(job)?;
        let cloning = record.cloning.ok_or_else(|| Error::Internal {
            message: format!("Job {job} clones no Voice"),
        })?;
        let voice = cloning.voice;
        let mut clone = cloning.made(made);
        clone.voice = clone.voice.kept()?;
        let mut next = self.state.clone();
        let project = &mut next.project;
        if project
            .clones
            .iter()
            .any(|known| known.voice == clone.voice)
        {
            return Ok(());
        }
        project.clones.push(clone.clone());
        let is_wanted = record.cancel_requested_at.is_none() && project.voice(voice).is_ok();
        let edit = match is_wanted {
            true => Edit::SetVoiceBindings {
                voice,
                bindings: project.bindings_with(voice, clone.voice)?,
            },
            false => Edit::All(Vec::new()),
        };
        let inverse = self.commit(next, edit, Mutation::AddClone)?;
        if is_wanted {
            self.history.record(inverse);
        }
        Ok(())
    }

    fn verify_clone(&mut self, voice: &ProviderVoice, verified: bool) -> Result<(), Error> {
        let mut next = self.state.clone();
        let mut clones = next.project.clones.iter_mut();
        let found = clones.find(|clone| clone.voice == *voice && clone.verified != verified);
        if let Some(clone) = found {
            clone.verified = verified;
            self.commit(next, Edit::All(Vec::new()), Mutation::VerifyClone)?;
        }
        Ok(())
    }

    fn lose_clone(&mut self, voice: &ProviderVoice) -> Result<(), Error> {
        let mut next = self.state.clone();
        let clones = &mut next.project.clones;
        let before = clones.len();
        clones.retain(|known| known.voice != *voice);
        if clones.len() != before {
            self.commit(next, Edit::All(Vec::new()), Mutation::LoseClone)?;
        }
        Ok(())
    }

    fn forget_clone(&mut self, clone: ProviderVoice) -> Result<Reply, Error> {
        let mut next = self.state.clone();
        let project = &mut next.project;
        project.clones.retain(|known| known.voice != clone);
        for voice in &mut project.voices {
            voice.bindings.retain(|binding| binding.voice != clone);
        }
        // It may have turned out to be gone before, which leaves the bindings.
        let now = &self.state.project;
        if next.project.clones != now.clones || next.project.voices != now.voices {
            self.commit(next, Edit::All(Vec::new()), Mutation::RemoveClone)?;
        }
        Ok(Reply::CloneRemoved {
            revision: self.revision,
            clone,
        })
    }

    fn shot(&self, shot: ShotId) -> Result<&Shot, Error> {
        let found = self.state.project.storyboard.shot(shot);
        found.ok_or(Error::ShotNotFound { shot })
    }

    fn reply(&mut self, op: ProjectOp) -> Result<Reply, Error> {
        match op {
            ProjectOp::Snapshot => Ok(Reply::Snapshot {
                snapshot: Snapshot {
                    revision: self.revision,
                    project: self.state.project.clone(),
                    cue_fits: self.state.project.cue_fits(),
                },
            }),
            ProjectOp::Change(change) => self.change(change),
            ProjectOp::ImportMedia(path) => {
                let ingested = asset::ingest_any(self.bundle.blobs(), &self.readers, &path)?;
                self.change(Change::ImportMedia(ingested))
            }
            ProjectOp::AddSimpleShape(shape) => {
                let shape = simple_shape::ingest(self.bundle.blobs(), &self.readers, shape)?;
                self.change(Change::AddSimpleShape(shape))
            }
            ProjectOp::PlaceSimpleShape(shape, place) => {
                let shape = simple_shape::ingest(self.bundle.blobs(), &self.readers, shape)?;
                self.change(Change::PlaceSimpleShape { shape, place })
            }
            ProjectOp::Undo => self.step(Direction::Undo),
            ProjectOp::Redo => self.step(Direction::Redo),
            ProjectOp::ListExports => Ok(Reply::Exports {
                exports: self.bundle.exports()?,
            }),
            ProjectOp::ListEndpoints {
                capability,
                providers,
                circumstances,
            } => {
                let endpoints = providers.endpoints();
                let project = &self.state.project;
                Ok(Reply::Endpoints {
                    rejected: Some(rejected(project, capability, &endpoints, &circumstances)),
                    weights: weights_for(&circumstances.weights, capability, &endpoints),
                    endpoints: endpoints
                        .iter()
                        .filter(|endpoint| endpoint.offers(capability))
                        .cloned()
                        .collect(),
                })
            }
            ProjectOp::ListNodeEndpoints {
                owner,
                node,
                surroundings,
            } => {
                let (endpoints, models) = choices(
                    &self.state.project,
                    owner,
                    node,
                    &surroundings.node_types,
                    &surroundings.providers.endpoints(),
                    &surroundings.circumstances,
                    &|node, asks| surroundings.made_before(node, asks),
                )?;
                Ok(Reply::NodeEndpoints { endpoints, models })
            }
            ProjectOp::ListJobs => {
                let jobs = self.bundle.jobs()?;
                Ok(Reply::Jobs {
                    spend: Spend::of(&jobs),
                    jobs,
                    budget: self.state.project.routing_policy.budget,
                })
            }
            ProjectOp::CancelJob(job) => {
                let state = self.bundle.job(job)?.state;
                if !state.is_going() {
                    return Err(Error::JobIsOver { job, state });
                }
                self.change_job(job, &JobChange::CancelRequested)?;
                Ok(Reply::JobCancelRequested { job })
            }
            ProjectOp::DismissJob(job) => {
                let state = self.bundle.job(job)?.state;
                if state != JobState::Unknown {
                    return Err(Error::JobNotUnknown { job, state });
                }
                self.change_job(job, &JobChange::Dismissed)?;
                Ok(Reply::JobDismissed { job })
            }
            ProjectOp::SampleCamera { shot, times } => {
                let camera = &self.shot(shot)?.set.camera;
                let format = self.state.project.primary_format;
                Ok(Reply::CameraSamples {
                    samples: camera.sample(&times, format)?,
                })
            }
            ProjectOp::ResolveSet(shot) => Ok(Reply::ResolvedSet {
                set: self.state.project.resolved_set(shot)?,
            }),
            ProjectOp::ReadCameraMoves(shot) => Ok(Reply::CameraMoves {
                reading: self.shot(shot)?.set.camera.as_moves(),
            }),
            ProjectOp::CueFit(cue) => Ok(Reply::CueFit {
                fit: self.state.project.cue_fit(cue)?,
            }),
            ProjectOp::ListTakes(owner) => {
                let owned = self.state.project.owned(owner)?;
                Ok(Reply::Takes {
                    takes: owned.takes.to_vec(),
                    selected: owned.selected_take,
                })
            }
        }
    }

    /// Applies a client's change and records its inverse for undo. A change
    /// that turns out to change nothing leaves the revision and the undo and
    /// redo history as they were.
    fn change(&mut self, change: Change) -> Result<Reply, Error> {
        let (inverse, report) = self.apply(change)?;
        if !inverse.changes_nothing() {
            self.history.record(inverse);
        }
        let revision = self.revision;
        Ok(match report {
            None => Reply::Applied { revision },
            Some(Report::Scene(scene)) => Reply::SceneCreated { revision, scene },
            Some(Report::Shot(shot)) => Reply::ShotCreated { revision, shot },
            Some(Report::SetItem(item)) => Reply::SetItemPlaced { revision, item },
            Some(Report::Cue(cue)) => Reply::CueCreated { revision, cue },
            Some(Report::Character(character)) => Reply::CharacterCreated {
                revision,
                character,
            },
            Some(Report::Voice(voice)) => Reply::VoiceCreated { revision, voice },
            Some(Report::VoiceDeleted { clones }) => Reply::VoiceDeleted {
                revision,
                clones_left: clones,
            },
            Some(Report::Node(node)) => Reply::NodeAdded { revision, node },
            Some(Report::Asset(asset)) => Reply::AssetImported { revision, asset },
            Some(Report::Kept { asset, already }) => Reply::AssetKept {
                revision,
                asset,
                already,
            },
            Some(Report::Track(track)) => Reply::TrackAdded { revision, track },
            Some(Report::Clip {
                clip,
                sound,
                unmeasured,
            }) => Reply::ClipPlaced {
                revision,
                clip,
                sound,
                unmeasured,
            },
            Some(Report::Take(_)) => Reply::Applied { revision },
            Some(Report::Seeded {
                placed,
                sounds,
                unmeasured,
                skipped,
                audio_only,
                cues,
                unplaced_cues,
            }) => Reply::TimelineSeeded {
                revision,
                placed,
                sounds,
                unmeasured,
                skipped,
                audio_only,
                cues,
                unplaced_cues,
            },
        })
    }

    /// Applies `change`, returning the edit that reverts it and any id it
    /// handed out.
    fn apply(&mut self, change: Change) -> Result<(Edit, Option<Report>), Error> {
        let what = change.mutation();
        let mut next = self.state.clone();
        let (edit, report) = change.into_edit(&mut next)?;
        if edit.changes_nothing() {
            return Ok((edit, report));
        }
        Ok((self.commit(next, edit, what)?, report))
    }

    /// Undoes or redoes one mutation, moving it to the opposite stack. If it
    /// fails, the mutation stays where it was.
    fn step(&mut self, direction: Direction) -> Result<Reply, Error> {
        let edit = self.history.peek(direction)?.clone();
        let inverse = self.commit(self.state.clone(), edit, direction.mutation())?;
        self.history.pop(direction);
        self.history.push(direction.opposite(), inverse);
        Ok(Reply::Applied {
            revision: self.revision,
        })
    }

    /// Applies `edit` to `next`, persists `next` at the next revision, makes
    /// it the current state and announces it, returning the edit that
    /// reverts it. On error the current state and revision are unchanged.
    fn commit(&mut self, mut next: State, edit: Edit, what: Mutation) -> Result<Edit, Error> {
        let inverse = edit.apply(&mut next.project)?;
        let revision = self.revision.next();
        self.bundle.save(&next, revision)?;
        let selected_before = selected_takes(&self.state);
        self.state = next;
        self.revision = revision;
        self.events.publish(&Event::Changed {
            project: self.id,
            revision,
            what,
        });
        for (owner, take) in selected_takes(&self.state) {
            if selected_before.get(&owner).copied().flatten() != take {
                self.events.publish(&Event::TakeSelected {
                    project: self.id,
                    owner,
                    take,
                });
            }
        }
        Ok(inverse)
    }
}

/// The writer answered one kind of work with the result of another.
fn unexpected() -> Error {
    Error::Internal {
        message: "the writer replied with something else".to_owned(),
    }
}

/// The selected Take of each Shot and Cue.
fn selected_takes(state: &State) -> BTreeMap<Owner, Option<TakeId>> {
    let project = &state.project;
    let selected = |owner| Some((owner, project.owned(owner).ok()?.selected_take));
    project.owners().filter_map(selected).collect()
}

/// The session's undo and redo stacks. Undo history lasts only as long as
/// the project stays open (ADR-0008).
#[derive(Default)]
struct History {
    undo: Vec<Edit>,
    redo: Vec<Edit>,
}

impl History {
    /// Records a new mutation's inverse. A new mutation abandons anything undone.
    fn record(&mut self, inverse: Edit) {
        self.undo.push(inverse);
        self.redo.clear();
    }

    fn stack(&mut self, direction: Direction) -> &mut Vec<Edit> {
        match direction {
            Direction::Undo => &mut self.undo,
            Direction::Redo => &mut self.redo,
        }
    }

    /// The edit an undo or redo would apply next.
    fn peek(&mut self, direction: Direction) -> Result<&Edit, Error> {
        self.stack(direction).last().ok_or(match direction {
            Direction::Undo => Error::NothingToUndo,
            Direction::Redo => Error::NothingToRedo,
        })
    }

    /// Drops the edit [`History::peek`] returned, once it has been applied.
    fn pop(&mut self, direction: Direction) {
        self.stack(direction).pop();
    }

    fn push(&mut self, direction: Direction, edit: Edit) {
        self.stack(direction).push(edit);
    }
}

#[derive(Clone, Copy)]
enum Direction {
    Undo,
    Redo,
}

impl Direction {
    fn opposite(self) -> Direction {
        match self {
            Direction::Undo => Direction::Redo,
            Direction::Redo => Direction::Undo,
        }
    }

    fn mutation(self) -> Mutation {
        match self {
            Direction::Undo => Mutation::Undo,
            Direction::Redo => Mutation::Redo,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blobs::BlobHash;
    use crate::jobs::{JobFailure, JobRequest};
    use crate::ledger::JobEnd;
    use crate::model::{EditRate, Format, Project};
    use crate::money::Usd;
    use crate::pricing::Estimate;
    use crate::providers::EndpointDescriptor;
    use crate::services::NoMedia;
    use crate::storyboard::Storyboard;
    use crate::time::Rational;
    use crate::timeline::Timeline;

    /// The writer of a new project with `budget`.
    fn writer_with(budget: Usd, dir: &std::path::Path) -> WriterHandle {
        let project = Project {
            clones: Vec::new(),
            voices: Vec::new(),
            cues: Vec::new(),
            characters: Vec::new(),
            name: "Pilot".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(2, 2).unwrap(),
            storyboard: Storyboard::default(),
            assets: Vec::new(),
            timeline: Timeline::default(),
            routing_policy: RoutingPolicy {
                budget: Some(budget),
                ..RoutingPolicy::default()
            },
        };
        let bundle = Bundle::create(dir, &project).unwrap();
        WriterHandle::spawn(
            ProjectId(1),
            bundle,
            State::new(project),
            Revision::INITIAL,
            EventBus::default(),
            Readers {
                media: Arc::new(NoMedia),
                three_d: Arc::new(NoMedia),
                simple_shapes: |_| &[],
            },
        )
        .unwrap()
    }

    /// The `number`th of Jobs that are each estimated to cost ten cents.
    fn a_job(number: usize) -> NewJob {
        NewJob {
            cloning: None,
            analysis: None,
            owner: None,
            node: None,
            key: CacheKey(BlobHash::of(&number.to_le_bytes())),
            endpoint: EndpointDescriptor::new("fake/video", "fake", "fake", "fake-1", &[]),
            fallbacks: Default::default(),
            est_cost: Estimate::exactly(Usd::from_cents(10)),
            request: JobRequest::TextToVideo {
                audio: None,
                controls: Vec::new(),
                characters: Vec::new(),
                prompt: "a lighthouse".to_owned(),
                duration: Rational::whole(1),
                frame_size: Format::new(2, 2).unwrap(),
                resolution: None,
                rate: EditRate::new(24, 1).unwrap(),
                camera: None,
                seed: 7,
            },
            ports: Vec::new(),
        }
    }

    #[test]
    fn jobs_recorded_at_the_same_time_never_pass_the_budget_together() {
        let dir = tempfile::tempdir().unwrap();
        let writer = writer_with(Usd::from_cents(35), dir.path());
        let together = std::sync::Barrier::new(8);

        let recorded: Vec<_> = std::thread::scope(|scope| {
            let record = |number| {
                let (client, together) = (writer.client(), &together);
                scope.spawn(move || {
                    together.wait();
                    client.record_job(a_job(number))
                })
            };
            let threads: Vec<_> = (0..8).map(record).collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });

        let (let_through, refused): (Vec<_>, Vec<_>) =
            recorded.into_iter().partition(|recorded| recorded.is_ok());
        assert_eq!((let_through.len(), refused.len()), (3, 5));
        let spent = Spend {
            estimated: Estimate::exactly(Usd::from_cents(30)),
            ..Spend::default()
        };
        for refused in refused {
            let expected = Error::OverBudget {
                budget: Usd::from_cents(35),
                spent,
                new_cost: Estimate::exactly(Usd::from_cents(10)),
            };
            assert_eq!(refused, Err(expected));
        }
        assert_eq!(writer.client().spend(), Ok(spent));

        // One that was never sent makes room for another, once.
        let client = writer.client();
        let end = JobEnd::Failed(JobFailure::other("refused"));
        let unsent = *let_through[0].as_ref().unwrap();
        client.change_job(unsent, JobChange::Ended(end)).unwrap();
        assert!(client.record_job(a_job(8)).is_ok());
        assert!(client.record_job(a_job(9)).is_err());
        writer.close();
    }
}
