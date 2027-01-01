//! The Job layer (ADR-0004, ADR-0019): it drives Provider Jobs async on the
//! one tokio runtime it owns, while the worker that asked for a Job blocks
//! until there is a result or its Run is cancelled. The Job is driven on its
//! own, so one Run can leave it to another. Every Job of a project is in its
//! ledger before its request is sent, and its Provider's handle before its Run
//! hears of it, so an engine that opens the project later can pick the Job up
//! again.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

use crate::blobs::BlobStore;
use crate::cache::copy_media;
use crate::compile::{CacheKey, DagNode};
use crate::error::Error;
use crate::exec::{ExecError, MediaRef, Supervisor};
use crate::fallback::{Asks, Cause, Fallbacks, JobError, NodeOutputs, WhyMissed};
use crate::job_cancel::CLOSING_PATIENCE;
use crate::job_slots::{JobSlots, Slot};
use crate::job_watch::{Desk, JobHome, JobProject, LedgerEntry, Watch, Workspace, blocking};
use crate::jobs::{FailureKind, JobFailure, JobHandle, JobInput, JobPhase, JobRequest};
use crate::ledger::{AfterRestart, JobChange, JobEnd, JobRecord, NewJob, Unfinished};
use crate::live_jobs::{ListenerId, LiveJob, LiveJobs, Placed, Update};
use crate::model::ProjectId;
use crate::models::WeightNews;
use crate::money::Usd;
use crate::node_types::PortDecl;
use crate::pricing::Estimate;
use crate::providers::{EndpointDescriptor, Provider, ProviderError, ProviderRegistry};
use crate::services::Services;
use crate::voice::VoiceId;
use crate::writer::WriterClient;

/// How often a worker waiting on a Job checks whether its Run was cancelled.
const CANCEL_CHECK: Duration = Duration::from_millis(20);
/// How long to wait before each new attempt at a submission the Provider
/// certainly didn't take.
const RETRY_WAITS: [Duration; 3] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
];
/// How long the Provider may take to answer a submission nobody wants any
/// more. Without its answer nobody can tell whether there is a Job.
const ANSWER_PATIENCE: Duration = Duration::from_secs(30);

pub(crate) struct JobLayer {
    /// Taken only on drop.
    runtime: Option<tokio::runtime::Runtime>,
    providers: Arc<ProviderRegistry>,
    desk: Desk,
    live: Arc<LiveJobs>,
    slots: Arc<JobSlots>,
    answer_patience: Duration,
}

/// What a Node asks of the Job layer.
pub(crate) struct JobOrder<'a> {
    pub(crate) node: &'a DagNode,
    /// The Endpoint the Node's Job is to go to.
    pub(crate) endpoint: &'a EndpointDescriptor,
    /// Those behind the result, that of this very Job included.
    pub(crate) fallbacks: &'a Fallbacks,
    /// What the Run's Nodes asked for, if that limits which Job it may join.
    pub(crate) asks: Option<&'a Asks>,
    pub(crate) request: JobRequest,
    /// Where the Node puts the Job's outputs, in order.
    pub(crate) ports: Vec<PortDecl>,
    /// The Job that was already making this Node's outputs, if any, when the
    /// cache was found to lack them.
    pub(crate) live: Option<Arc<LiveJob>>,
}

impl JobOrder<'_> {
    /// What the Job is estimated to cost.
    fn est_cost(&self) -> Estimate {
        // Compile costs every Node it routes. One made by hand may lack it.
        let typical = || Estimate::exactly(Usd::from_f32(self.endpoint.est_cost_usd));
        self.node.cost.unwrap_or_else(typical)
    }
}

/// One submission, as often as it is attempted, and then the Job it made.
struct Submission {
    provider: Arc<dyn Provider>,
    endpoint: EndpointDescriptor,
    request: JobRequest,
    ports: Vec<PortDecl>,
    live: Arc<LiveJob>,
    home: JobHome,
    entry: Option<LedgerEntry>,
    desk: Desk,
    workspace: Workspace,
    slot: Slot,
    slots: Arc<JobSlots>,
    answer_patience: Duration,
}

/// What a Node that needs a Job has waited for.
enum Turn {
    /// Its Job can be submitted.
    Slot(Slot),
    /// This one makes the same.
    Made(Arc<LiveJob>),
}

impl JobLayer {
    /// A Job layer over the Providers, media and previews of `services`, which
    /// gives each Provider as many Jobs at once as `slots` lets it, and tells
    /// `weights` when a Job has downloaded some.
    pub(crate) fn new(
        services: &Services,
        slots: Arc<JobSlots>,
        weights: WeightNews,
    ) -> std::io::Result<JobLayer> {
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
                weights,
            },
            live: Arc::default(),
            slots,
            answer_patience: ANSWER_PATIENCE,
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
    /// is cancelled this returns [`ExecError::Cancelled`] at once. The Job is
    /// then given up if `supervisor` says so and nobody else waits for it: it
    /// is cancelled at its Provider, and what it makes anyway is cached.
    ///
    /// A Job waits here for a slot of its Provider first. Only one that is
    /// submitted has to pass `may_submit`, just before, when that wait is over,
    /// and then the project's budget. Both go by what the Job costs by then.
    pub(crate) fn run(
        &self,
        mut order: JobOrder<'_>,
        home: &JobHome,
        may_submit: impl Fn(&DagNode) -> Result<(), JobError>,
        supervisor: &dyn Supervisor,
    ) -> Result<NodeOutputs, JobError> {
        let making = [order.live.take(), self.like(&order)];
        for live in making.into_iter().flatten() {
            if let Some(joined) = self.join(&live, order.asks, home, supervisor) {
                return joined;
            }
        }

        let provider = (self.providers.provider(&order.endpoint.provider)).ok_or_else(|| {
            ExecError::failed(format!(
                "no Provider {} serves the Endpoint {}",
                order.endpoint.provider.0, order.endpoint.id
            ))
        })?;
        let inputs = inputs(&home.blobs, order.request.inputs())?;
        let slot = loop {
            match self.turn(&order, supervisor)? {
                Turn::Slot(slot) => break slot,
                Turn::Made(live) => {
                    if let Some(joined) = self.join(&live, order.asks, home, supervisor) {
                        return joined;
                    }
                }
            }
        };
        let repriced = self.repriced(&order)?;
        let node = repriced.as_ref().unwrap_or(order.node);
        let order = JobOrder {
            node,
            endpoint: node.endpoint.as_ref().unwrap_or(order.endpoint),
            ..order
        };
        let est_cost = order.est_cost();
        let endpoint = order.endpoint.id.clone();
        let live = Arc::new(LiveJob::new(
            home.project.as_ref().map(|project| project.id),
            order.node.key,
            Placed {
                endpoint: order.endpoint.id.clone(),
                est_cost,
                fallbacks: order.fallbacks.clone(),
            },
            home.blobs.clone(),
            provider.can_resume() || order.endpoint.local,
            order.endpoint.local,
        ));
        let workspace = Workspace::new(&self.desk, &home.blobs, &live, Some(endpoint), inputs)
            .map_err(|error| {
                ExecError::failed(format!("cannot make the Job a workspace: {error}"))
            })?;
        let (updates, news) = mpsc::channel();
        let listener = live
            .listen(updates, supervisor.gives_up())
            .expect("nobody gave the new Job up");
        if supervisor.is_cancelled() {
            return Err(ExecError::Cancelled.into());
        }
        may_submit(order.node)?;
        if !self.live.admit(&live) {
            return Err(ExecError::failed("the project was closed").into());
        }
        let recorded = home.project.as_ref().map(|project| {
            let job = NewJob {
                owner: project.owner,
                node: project.owner.map(|_| order.node.id),
                analysis: project.analysis.clone(),
                cloning: project.cloning.clone(),
                key: order.node.key,
                endpoint: order.endpoint.clone(),
                fallbacks: order.fallbacks.clone(),
                est_cost,
                request: order.request.clone(),
                ports: order.ports.clone(),
            };
            project.writer.record_job(job).map(|id| {
                live.recorded(id);
                let writer = project.writer.clone();
                LedgerEntry { writer, id }
            })
        });
        let entry = match recorded.transpose() {
            Ok(entry) => entry,
            Err(error) => {
                let error = unrecorded(error);
                self.live.end(&live, Err(error.clone()));
                return Err(error);
            }
        };
        let submission = Submission {
            provider,
            endpoint: order.endpoint.clone(),
            request: order.request,
            ports: order.ports,
            live: live.clone(),
            home: home.clone(),
            entry,
            desk: self.desk.clone(),
            workspace,
            slot,
            slots: self.slots.clone(),
            answer_patience: self.answer_patience,
        };
        self.runtime()
            .spawn(submission.carry_out(self.live.clone()));
        self.wait(&live, listener, &news, supervisor)
    }

    /// The Job in flight that makes what `order` asks for, if it can be another
    /// one than its own.
    fn like(&self, order: &JobOrder<'_>) -> Option<Arc<LiveJob>> {
        let is_shared = !order.request.makes_clone();
        is_shared.then(|| self.making(&order.node.key)).flatten()
    }

    /// The Node of `order` with what its Job costs now, if its Provider has
    /// changed the price since it was compiled. A new price that can't be told
    /// for it is an error: the old one may be too low.
    fn repriced(&self, order: &JobOrder<'_>) -> Result<Option<DagNode>, ExecError> {
        let endpoints = self.providers.endpoints();
        let same = |now: &&EndpointDescriptor| {
            now.price == order.endpoint.price && now.est_cost_usd == order.endpoint.est_cost_usd
        };
        let now = endpoints.iter().find(|now| now.id == order.endpoint.id);
        let Some(now) = now.filter(|now| !same(now)) else {
            return Ok(None);
        };
        let untold = |why: &str| {
            ExecError::failed(format!(
                "its Job was not submitted, because {} has another price since the Run started, \
                 and what the Job would cost by that can't be told: {why}",
                now.id
            ))
        };
        let ask = order.asks.and_then(|asks| asks.0.get(&order.node.id));
        let ask = ask.ok_or_else(|| untold("nothing says what was asked for"))?;
        let quote = now.quote(&ask.wishes);
        let quote = quote.map_err(|unmet| untold(&unmet.to_string()))?;
        Ok(Some(DagNode {
            cost: Some(quote.cost),
            endpoint: Some(now.clone()),
            ..order.node.clone()
        }))
    }

    /// Waits for `live`, which a client follows for a project, as
    /// [`JobLayer::run`] does for the Job it submits.
    pub(crate) fn follow(
        &self,
        live: &LiveJob,
        home: &JobHome,
        supervisor: &dyn Supervisor,
    ) -> Result<NodeOutputs, JobError> {
        let given_up = || Err(ExecError::failed("the Job was cancelled").into());
        self.join(live, None, home, supervisor)
            .unwrap_or_else(given_up)
    }

    /// The outputs of `live`, once it has made them, for `home`. `None` if it
    /// can't be joined: it was given up, or `asks` don't take where it went.
    fn join(
        &self,
        live: &LiveJob,
        asks: Option<&Asks>,
        home: &JobHome,
        supervisor: &dyn Supervisor,
    ) -> Option<Result<NodeOutputs, JobError>> {
        if !takes(asks, live) {
            return None;
        }
        let (updates, news) = mpsc::channel();
        let listener = live.listen(updates, supervisor.gives_up())?;
        if live.is_submitted() {
            // It won't be announced again.
            fell_back(live, supervisor);
        }
        let outputs = self.wait(live, listener, &news, supervisor);
        Some(outputs.map_err(JobError::joined).and_then(|outputs| {
            // The Job may be another project's.
            copy_media(&outputs.values, &live.blobs, &home.blobs).map_err(|error| {
                ExecError::failed(format!("cannot take the Job's result: {error}"))
            })?;
            Ok(outputs)
        }))
    }

    /// Waits for a slot of the Provider that `order` goes to, telling
    /// `supervisor` if there is none at once, or until it is cancelled.
    /// Nothing knows of the Job yet. If another one turns up that makes the
    /// same and can be joined, such as one that is resumed as its project
    /// opens, there is nothing to wait for.
    fn turn(&self, order: &JobOrder<'_>, supervisor: &dyn Supervisor) -> Result<Turn, ExecError> {
        let waits = || supervisor.progress(0.0, Some(JobPhase::WaitingForSlot));
        let made = || {
            let live = self.like(order);
            live.filter(|live| !live.is_cancelled() && takes(order.asks, live))
        };
        let not_needed = async {
            loop {
                if supervisor.is_cancelled() {
                    return Err(ExecError::Cancelled);
                }
                if let Some(live) = made() {
                    return Ok(Turn::Made(live));
                }
                tokio::time::sleep(CANCEL_CHECK).await;
            }
        };
        self.runtime().block_on(async {
            tokio::select! {
                biased;
                other = not_needed => other,
                // One may have turned up since the last look.
                slot = self.slots.take(&order.endpoint.provider, waits) => Ok(match made() {
                    Some(live) => Turn::Made(live),
                    None => Turn::Slot(slot),
                }),
            }
        })
    }

    /// Waits as `listener` for the outputs of `live`, passing the rest of the
    /// `news` on to `supervisor`, or leaves once that is cancelled.
    fn wait(
        &self,
        live: &LiveJob,
        listener: ListenerId,
        news: &Receiver<Update>,
        supervisor: &dyn Supervisor,
    ) -> Result<NodeOutputs, JobError> {
        loop {
            if supervisor.is_cancelled() {
                let gives_up = supervisor.gives_up_its_job();
                self.live.stop_listening(live, listener, gives_up);
                return Err(ExecError::Cancelled.into());
            }
            match news.recv_timeout(CANCEL_CHECK) {
                Ok(Update::Submitted(job)) => {
                    fell_back(live, supervisor);
                    supervisor.submitted(&job, &live.order.endpoint);
                }
                Ok(Update::Progress(progress, phase)) => supervisor.progress(progress, phase),
                Ok(Update::Previewed(stream, pts)) => supervisor.previewed(stream, pts),
                Ok(Update::Over(result)) => {
                    let fallbacks = live.order.fallbacks.clone();
                    return result.map(|values| NodeOutputs { values, fallbacks });
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(ExecError::failed("the Job stopped without a result").into());
                }
            }
        }
    }

    /// Gives up the Job that the ledger of `project` has as `job`, so that it
    /// is cancelled at its Provider. Says whether there is such a live Job, and
    /// refuses with [`Error::JobInUse`] while a Run whose result is `wanted`
    /// listens to it.
    pub(crate) fn cancel(
        &self,
        project: ProjectId,
        job: &JobRecord,
        wanted: impl Fn(&CacheKey) -> bool,
    ) -> Result<bool, Error> {
        self.live.cancel(project, job, wanted)
    }

    /// Picks up the Jobs an earlier engine left in the ledger of `project`,
    /// polling again those their Providers still have. Call it before any Run
    /// of the project can start. Returns those that clone a Voice, and which.
    pub(crate) fn resume(
        &self,
        project: &JobProject,
        blobs: &BlobStore,
        unfinished: Vec<Unfinished>,
    ) -> Vec<(VoiceId, Arc<LiveJob>)> {
        let mut cloning = Vec::new();
        for job in unfinished {
            let entry = LedgerEntry {
                writer: project.writer.clone(),
                id: job.record.id,
            };
            let provider = self.providers.provider(&job.provider);
            let can_resume = provider.as_ref().map(|provider| provider.can_resume());
            // By another Endpoint, it isn't what this Job made.
            let made = project.cache.on_disk(&job.record.key);
            let cached = made.is_some_and(|fallbacks| fallbacks == job.fallbacks);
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
            let placed = Placed {
                endpoint: job.record.ran_on.clone(),
                est_cost: job.record.est_cost,
                fallbacks: job.fallbacks,
            };
            let live = Arc::new(LiveJob::new(
                id,
                key,
                placed,
                blobs.clone(),
                true,
                job.local,
            ));
            live.recorded(job.record.id);
            self.live.admit(&live);
            self.live.submitted(&live);
            if job.record.cancel_requested_at.is_some() {
                // Nobody can tell whether the Provider heard of it.
                live.give_up_again();
            }
            if let Some(of) = &job.record.cloning {
                cloning.push((of.voice, live.clone()));
            }
            let watch = Watch {
                provider,
                local: job.local,
                handle,
                ports: job.ports,
                passed_on: job.passed_on,
                makes_clone: job.record.cloning.is_some(),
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
                // The Provider runs it, however many others it does.
                slot: self.slots.hold(&job.provider),
            };
            self.runtime().spawn(watch.see_through(self.live.clone()));
        }
        cloning
    }

    /// Stops waiting on the Jobs of `project`, which is closing, without
    /// cancelling any at its Provider that no cancelled Run gave up. Those
    /// `wanted` by another project's Run go on. The ledger behind `writer` has
    /// every cancel that a Provider is yet to hear of once this returns, so
    /// that the next engine asks.
    pub(crate) fn leave(
        &self,
        project: ProjectId,
        writer: &WriterClient,
        wanted: impl Fn(&CacheKey) -> bool,
    ) {
        for id in self.live.leave(project, CLOSING_PATIENCE, wanted) {
            // Changes nothing for a Job that is over or whose cancel it has.
            let writer = writer.clone();
            LedgerEntry { writer, id }.write(JobChange::CancelRequested);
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

impl Submission {
    /// Submits the Job, whose ledger entry is written, and sees what comes of
    /// it through. The handle is stored before any Run hears of the Job.
    async fn carry_out(mut self, jobs: Arc<LiveJobs>) {
        let handle = match self.submit().await {
            Ok(handle) => handle,
            Err(error) => {
                let (end, refused) = refused(&error);
                let (on, local) = (&self.endpoint.id, self.endpoint.local);
                let error = match (&error, &end) {
                    // There is no Job, for certain, and so no bill.
                    (
                        ProviderError::Failed(_) | ProviderError::UnknownEndpoint { .. },
                        JobEnd::Failed(why),
                    ) => JobError::ended(refused, why, on, local, Estimate::default()),
                    _ => refused.into(),
                };
                self.write(JobChange::Ended(end)).await;
                // Before its Node may wait for a slot of another Provider.
                self.slot.give_back();
                return jobs.end(&self.live, Err(error));
            }
        };
        let stored = self.write(JobChange::Submitted(handle.clone())).await;
        if stored {
            self.live.announce(&handle.id);
        }
        jobs.submitted(&self.live);
        let watch = Watch {
            provider: self.provider,
            local: self.endpoint.local,
            handle,
            passed_on: self.request.passed_on().cloned(),
            makes_clone: self.request.makes_clone(),
            ports: self.ports,
            live: self.live,
            home: self.home,
            entry: self.entry,
            stored,
            desk: self.desk,
            workspace: Some(self.workspace),
            trouble: None,
            slot: self.slot,
        };
        watch.see_through(jobs).await;
    }

    /// Submits the Job, and again for as long as the Provider certainly has
    /// no Job and may take it the next time. While it waits for that, the
    /// ledger says that it isn't being sent.
    async fn submit(&mut self) -> Result<JobHandle, ProviderError> {
        let closed = || {
            let reason = "the project was closed before the Job was sent";
            ProviderError::Failed(JobFailure::other(reason))
        };
        let mut waits = RETRY_WAITS.into_iter();
        loop {
            if self.live.is_left() {
                return Err(closed());
            }
            if self.live.is_cancelled() {
                // There is no Job, and now nobody wants one.
                return Err(ProviderError::Cancelled);
            }
            let error = match self.attempt().await {
                Ok(handle) => return Ok(handle),
                // The adapter only knows that it was to stop.
                Err(ProviderError::Cancelled)
                    if self.live.is_left() && !self.live.is_cancelled() =>
                {
                    return Err(closed());
                }
                Err(error) => error,
            };
            let asked = self.live.take_asked_to_wait();
            let turned_away = error.kind() == Some(FailureKind::Overloaded);
            if turned_away {
                self.slot.turned_away(asked);
            }
            let Some((failure, wait)) = safe_to_retry(&error).zip(waits.next()) else {
                return Err(error);
            };
            self.write(JobChange::Waiting(Some(failure.clone()))).await;
            let (live, slots) = (self.live.clone(), self.slots.clone());
            let provider = self.endpoint.provider.clone();
            let again = async {
                tokio::time::sleep(wait).await;
                if turned_away {
                    // The Provider runs fewer now, which this one makes way
                    // for as any other.
                    self.slot.give_back();
                    let waits = || self.live.phase(JobPhase::WaitingForSlot);
                    self.slot = slots.take_again(&provider, waits).await;
                }
            };
            tokio::select! {
                () = live.left() => {}
                () = live.cancelled() => {}
                () = again => {}
            }
            // From here on the ledger must not say that there is no Job.
            if !self.write(JobChange::Waiting(None)).await {
                let reason = "cannot record that the Job is sent again, so it was not";
                return Err(ProviderError::Failed(JobFailure::other(reason)));
            }
        }
    }

    /// Submits the Job once. The answer is waited for even once the Job is
    /// given up, as the request may have been sent: only the Provider can say
    /// that it made no Job.
    async fn attempt(&self) -> Result<JobHandle, ProviderError> {
        let provider = self.provider.clone();
        let (endpoint, request) = (self.endpoint.clone(), self.request.clone());
        let workspace = self.workspace.given.clone();
        let mut submitting =
            tokio::spawn(async move { provider.submit(&endpoint, &request, &workspace).await });
        let unanswered = |reason: &str| ProviderError::Unanswered {
            reason: reason.to_owned(),
        };
        tokio::select! {
            biased;
            // An adapter that panicked may have sent the request.
            answer = &mut submitting => answer
                .unwrap_or_else(|_| Err(unanswered("the submission stopped without an answer"))),
            () = self.overdue() => {
                let provider = self.provider.clone();
                tokio::spawn(async move {
                    // The ledger has given up on it, but it may still cost.
                    if let Ok(Ok(handle)) = submitting.await {
                        let _ = provider.cancel(&handle).await;
                    }
                });
                Err(unanswered("it was cancelled, and the Provider never answered"))
            }
        }
    }

    /// Waits until the Job is given up, recording that, and the Provider has
    /// had time enough to answer its submission.
    async fn overdue(&self) {
        self.live.cancelled().await;
        self.write(JobChange::CancelRequested).await;
        tokio::time::sleep(self.answer_patience).await;
    }

    /// Writes `change` into the ledger, if the Job is in one. Says whether
    /// that worked.
    async fn write(&self, change: JobChange) -> bool {
        let Some(entry) = self.entry.clone() else {
            return true;
        };
        let live = self.live.clone();
        blocking(move || entry.write_for(&live, change))
            .await
            .unwrap_or(false)
    }
}

/// Why a submission failed with `error`, if it made no Job for certain and may
/// work a moment later: the Provider was out of reach or said "not now".
fn safe_to_retry(error: &ProviderError) -> Option<&JobFailure> {
    match error {
        ProviderError::Failed(
            failure @ JobFailure {
                kind: Some(FailureKind::Unavailable | FailureKind::Overloaded),
                ..
            },
        ) => Some(failure),
        _ => None,
    }
}

/// Whether a Node of a Run that asked for `asks` takes what `live` makes.
fn takes(asks: Option<&Asks>, live: &LiveJob) -> bool {
    asks.is_none_or(|asks| asks.take(&live.order.fallbacks))
}

/// Tells `supervisor` that `live`, which its Provider has taken, went to
/// another Endpoint than the one compiled, if it did.
fn fell_back(live: &LiveJob, supervisor: &dyn Supervisor) {
    if let Some(fallback) = live.fallback() {
        supervisor.fell_back(fallback, live.order.est_cost);
    }
}

/// Why a Job that the ledger didn't take, for `error`, was not submitted.
fn unrecorded(error: Error) -> JobError {
    match error {
        Error::OverBudget {
            budget,
            spent,
            new_cost,
        } => JobError {
            error: ExecError::failed(format!("its Job was not submitted: {error}")),
            cause: Cause::Barred(Box::new(WhyMissed::OverBudget {
                budget,
                spent,
                new_cost,
            })),
        },
        error => {
            let reason = format!("cannot record the Job, so it was not sent: {error}");
            ExecError::failed(reason).into()
        }
    }
}

/// How a Job that could not be submitted ended, and what its Run hears.
fn refused(error: &ProviderError) -> (JobEnd, ExecError) {
    let failed = |end| {
        let error = ExecError::Failed {
            reason: format!("the Provider did not take the Job: {error}"),
            failure: error.kind(),
        };
        (end, error)
    };
    match error {
        ProviderError::Cancelled => (JobEnd::Cancelled, ExecError::Cancelled),
        ProviderError::Unanswered { .. } => {
            failed(JobEnd::Unknown(JobFailure::other(error.to_string())))
        }
        ProviderError::Failed(failure) => failed(JobEnd::Failed(failure.clone())),
        _ => failed(JobEnd::Failed(JobFailure {
            kind: error.kind(),
            reason: error.to_string(),
        })),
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
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, Ordering};

    use tokio::sync::Semaphore;

    use super::*;
    use crate::blobs::BlobHash;
    use crate::graph::NodeId;
    use crate::jobs::{CancelOutcome, JobId, JobStatus, JobWorkspace};
    use crate::media::{ImageSpec, MediaSpec};
    use crate::model::{EditRate, Format};
    use crate::node_types::{NodeTypeId, NodeVersion};
    use crate::providers::ProviderId;
    use crate::providers::{Capability, ProviderFuture};
    use crate::time::Rational;

    /// A Provider that answers a submission only when it is let to.
    struct Slow {
        sent: Semaphore,
        answers: Semaphore,
        cancelled: Semaphore,
    }

    impl Provider for Slow {
        fn id(&self) -> ProviderId {
            ProviderId("slow".to_owned())
        }

        fn endpoints(&self) -> Vec<EndpointDescriptor> {
            vec![EndpointDescriptor {
                est_cost_usd: 0.5,
                quality: 0.5,
                ..EndpointDescriptor::new(
                    "slow/text-to-video",
                    "slow",
                    "slow",
                    "slow-1",
                    &[Capability::TextToVideo],
                )
            }]
        }

        fn can_resume(&self) -> bool {
            true
        }

        fn submit<'a>(
            &'a self,
            _: &'a EndpointDescriptor,
            _: &'a JobRequest,
            _: &'a JobWorkspace,
        ) -> ProviderFuture<'a, Result<JobHandle, ProviderError>> {
            Box::pin(async {
                self.sent.add_permits(1);
                self.answers.acquire().await.unwrap().forget();
                Ok(JobHandle::new(JobId("late".to_owned()), ()))
            })
        }

        fn poll<'a>(
            &'a self,
            _: &'a JobHandle,
            _: &'a JobWorkspace,
        ) -> ProviderFuture<'a, Result<JobStatus, ProviderError>> {
            Box::pin(async { Ok(JobStatus::Running { progress: 0.0 }) })
        }

        fn cancel<'a>(
            &'a self,
            _: &'a JobHandle,
        ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>> {
            self.cancelled.add_permits(1);
            Box::pin(async { Ok(CancelOutcome::Honoured) })
        }
    }

    fn until(what: &str, condition: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while !condition() {
            assert!(std::time::Instant::now() < deadline, "never {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    impl Slow {
        fn new() -> Arc<Slow> {
            Arc::new(Slow {
                sent: Semaphore::new(0),
                answers: Semaphore::new(0),
                cancelled: Semaphore::new(0),
            })
        }
    }

    fn slots(services: &Services) -> Arc<JobSlots> {
        let file = services.job_limits_file.clone();
        Arc::new(JobSlots::new(file, services.providers.providers()))
    }

    /// A Job layer over `slow`, with its files in `dir`.
    fn layer(slow: &Arc<Slow>, dir: &std::path::Path) -> (JobLayer, JobHome) {
        let services = Services {
            providers: Arc::new(ProviderRegistry::new(vec![slow.clone()])),
            ..Services::bare(dir.to_owned())
        };
        let home = JobHome {
            blobs: BlobStore::new(dir.to_owned()),
            project: None,
        };
        let weights = WeightNews::to_nobody(&services);
        (
            JobLayer::new(&services, slots(&services), weights).unwrap(),
            home,
        )
    }

    /// A Node that `slow` makes.
    fn film(slow: &Slow) -> DagNode {
        DagNode {
            voice: None,
            characters: Vec::new(),
            camera: None,
            sound_length: None,
            id: NodeId(1),
            node_type: NodeTypeId::new("film"),
            version: NodeVersion::Native(1),
            params: BTreeMap::new(),
            assets: BTreeMap::new(),
            set: None,
            seed: 7,
            endpoint: Some(slow.endpoints().remove(0)),
            cost: None,
            takes_user_media: false,
            makes_user_media: false,
            warnings: Vec::new(),
            rejected: Vec::new(),
            inputs: Vec::new(),
            output: true,
            key: CacheKey(BlobHash::of(b"a Node")),
        }
    }

    static NONE: Fallbacks = Fallbacks::new();

    fn order(node: &DagNode) -> JobOrder<'_> {
        JobOrder {
            node,
            endpoint: node.endpoint.as_ref().unwrap(),
            fallbacks: &NONE,
            asks: None,
            request: JobRequest::TextToVideo {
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
            live: None,
        }
    }

    #[test]
    fn a_cancelled_submission_is_waited_for_only_so_long_and_a_late_job_is_cancelled() {
        let (slow, dir) = (Slow::new(), tempfile::tempdir().unwrap());
        let (mut layer, home) = layer(&slow, dir.path());
        layer.answer_patience = Duration::from_millis(50);
        let node = film(&slow);
        let cancelled = AtomicBool::new(false);
        let result = std::thread::scope(|scope| {
            let run = scope.spawn(|| layer.run(order(&node), &home, |_| Ok(()), &cancelled));
            until("sent", || slow.sent.available_permits() == 1);
            cancelled.store(true, Ordering::SeqCst);
            run.join().unwrap()
        });
        assert_eq!(result, Err(ExecError::Cancelled.into()));

        until("given up on", || layer.making(&node.key).is_none());
        assert_eq!(slow.cancelled.available_permits(), 0, "there is no handle");
        slow.answers.add_permits(1);

        until("cancelled", || slow.cancelled.available_permits() == 1);
    }

    /// A Run may count on a Job in flight. If that was given up by the time
    /// the Run gets to it, only another can make the result, and nobody has
    /// agreed to that one yet.
    #[test]
    fn a_job_that_is_joined_needs_no_leave_and_one_after_a_given_up_job_does() {
        let (slow, dir) = (Slow::new(), tempfile::tempdir().unwrap());
        let (layer, home) = layer(&slow, dir.path());
        let node = film(&slow);
        let asked = Semaphore::new(0);
        let refuse = |_: &DagNode| {
            asked.add_permits(1);
            Err(ExecError::failed("not agreed to").into())
        };
        let (first, second) = (AtomicBool::new(false), AtomicBool::new(false));
        std::thread::scope(|scope| {
            let submitting = scope.spawn(|| layer.run(order(&node), &home, |_| Ok(()), &first));
            until("sent", || slow.sent.available_permits() == 1);
            let joining = scope.spawn(|| layer.run(order(&node), &home, refuse, &second));
            let making = layer.making(&node.key).unwrap();
            until("joined", || making.listeners() == 2);
            // Once the first has left, only the second keeps the Job.
            first.store(true, Ordering::SeqCst);
            assert_eq!(submitting.join().unwrap(), Err(ExecError::Cancelled.into()));
            let kept = layer
                .making(&node.key)
                .is_some_and(|job| !job.is_cancelled());
            assert!(kept, "the second joined it");
            second.store(true, Ordering::SeqCst);
            assert_eq!(joining.join().unwrap(), Err(ExecError::Cancelled.into()));
        });
        assert_eq!(asked.available_permits(), 0);
        let live = layer.making(&node.key);
        assert!(live.as_ref().is_some_and(|job| job.is_cancelled()));

        let after = JobOrder {
            live,
            ..order(&node)
        };
        let result = layer.run(after, &home, refuse, &AtomicBool::new(false));

        assert_eq!(result, Err(ExecError::failed("not agreed to").into()));
        assert_eq!(asked.available_permits(), 1);
        assert_eq!(slow.sent.available_permits(), 1, "no other Job was sent");
    }

    /// A Run may have waited for hours, so what it was let do is looked at
    /// only when it is its Job's turn.
    #[test]
    fn a_job_that_waited_for_a_slot_is_held_against_what_was_agreed_to_afterwards() {
        let (slow, dir) = (Slow::new(), tempfile::tempdir().unwrap());
        let (layer, home) = layer(&slow, dir.path());
        let node = film(&slow);
        let slot = layer.slots.hold(&slow.id());
        layer.slots.choose(&slow.id(), Some(1)).unwrap();
        let asked = Semaphore::new(0);
        let refuse = |_: &DagNode| {
            asked.add_permits(1);
            Err(ExecError::failed("not agreed to").into())
        };

        let result = std::thread::scope(|scope| {
            let flag = AtomicBool::new(false);
            let (layer, home, node) = (&layer, &home, &node);
            let run = scope.spawn(move || layer.run(order(node), home, refuse, &flag));
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(asked.available_permits(), 0, "it isn't its turn");
            drop(slot);
            run.join().unwrap()
        });

        assert_eq!(result, Err(ExecError::failed("not agreed to").into()));
        assert_eq!(asked.available_permits(), 1);
        assert_eq!(slow.sent.available_permits(), 0);
        assert!(layer.making(&node.key).is_none());
    }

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
