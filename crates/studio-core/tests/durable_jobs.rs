//! Ticket #109: Jobs outlive the engine that submitted them. A fake cloud
//! Provider keeps its Jobs on the test's side, as a real one keeps them on
//! its servers, while engines over one project come and go. A crash is a copy
//! of the project's folder taken at that moment, opened by another engine.
//!
//! Ticket #110: cancelling a Run or a Job reaches that Provider, and what the
//! Provider says of it is what the ledger says.
//!
//! Ticket #120: a Provider gets only so many Jobs at once, and the others wait
//! without anything having been sent.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use studio_core::api::{Command, EngineEvent, Event, NodeOutcome, Reply, Request, RunOutcome};
use studio_core::{
    CancelOutcome, CancelSignal, Capability, CostClass, Date, EditRate, EndpointDescriptor,
    EndpointId, Engine, Error, Estimate, ExecCtx, FailureKind, Format, FrameRequest, FrameStream,
    JobFailure, JobHandle, JobId, JobLimit, JobNode, JobOutput, JobPhase, JobRecord, JobRecordId,
    JobRequest, JobState, JobStatus, JobWorkspace, MediaError, MediaReader, MediaSpec,
    NodeRegistry, NodeTypeDescriptor, NodeTypeId, NodeVersion, PortDecl, PortType, Price,
    PriceUnit, ProjectId, Provider, ProviderError, ProviderFuture, ProviderId, ProviderRegistry,
    Rational, Reuse, Revision, RoutingPolicy, RunAcceptance, RunId, RunNeed, Services, ShotId,
    Spend, Take, Usd, Values, VideoSpec, Workers,
};
use tempfile::TempDir;

const ENDPOINT: &str = "cloud/text-to-video";
/// What compile estimates each Job to cost.
const EST_COST: Usd = Usd::from_cents(50);

/// How the cloud answers a submission.
enum Answer {
    Fails(FailureKind),
    /// It has too much to do, and asks to be left alone for this long.
    Busy(Duration),
    /// The request went out and nothing came back.
    Lost,
    /// No answer comes for as long as the test runs.
    Hangs,
    /// The Job was given up before the request went out.
    NotSent,
}

/// How the cloud answers a cancel.
enum CancelAnswer {
    /// It stops the Job.
    Honours,
    /// The cancel itself fails.
    Fails(FailureKind),
    /// Never comes.
    Hangs,
}

/// How the cloud answers every poll.
#[derive(Clone)]
enum Standing {
    Running,
    Done,
    /// The poll itself fails.
    Unreachable(JobFailure),
    /// The Job failed.
    Failed(JobFailure),
    /// The Job was stopped.
    Cancelled,
    /// The cloud has never heard of the Job.
    Forgotten,
}

type Hook = Box<dyn FnOnce() + Send>;

/// The Provider's side, which no engine's end touches.
struct Cloud {
    name: &'static str,
    local: bool,
    can_resume: bool,
    submissions: AtomicUsize,
    polls: AtomicUsize,
    cancels: AtomicUsize,
    /// How the next submissions are answered. The rest are taken.
    answers: Mutex<VecDeque<Answer>>,
    standing: Mutex<Standing>,
    /// Where single Jobs stand, whatever `standing` says.
    own: Mutex<BTreeMap<JobId, Standing>>,
    /// How the next cancels are answered. The rest are not honoured.
    cancel_answers: Mutex<VecDeque<CancelAnswer>>,
    /// The Jobs it was asked to cancel.
    cancelled: Mutex<Vec<JobId>>,
    /// What each submission was given to know that nobody wants its Job.
    signals: Mutex<Vec<CancelSignal>>,
    /// Called once a request has arrived and before it is answered.
    received: Mutex<Option<Hook>>,
    /// What the next polls report that their Job cost.
    charges: Mutex<Vec<f64>>,
}

impl Cloud {
    fn new() -> Arc<Cloud> {
        Cloud::of_kind(false, true)
    }

    fn of_kind(local: bool, can_resume: bool) -> Arc<Cloud> {
        Arc::new(Cloud::named("cloud", local, can_resume))
    }

    fn named(name: &'static str, local: bool, can_resume: bool) -> Cloud {
        Cloud {
            name,
            local,
            can_resume,
            submissions: AtomicUsize::new(0),
            polls: AtomicUsize::new(0),
            cancels: AtomicUsize::new(0),
            answers: Mutex::default(),
            standing: Mutex::new(Standing::Running),
            own: Mutex::default(),
            cancel_answers: Mutex::default(),
            cancelled: Mutex::default(),
            signals: Mutex::default(),
            received: Mutex::default(),
            charges: Mutex::default(),
        }
    }

    fn now(&self, standing: Standing) {
        *self.standing.lock().unwrap() = standing;
    }

    /// The next poll reports each of `charges`, and later ones none.
    fn charge(&self, charges: &[f64]) {
        *self.charges.lock().unwrap() = charges.to_vec();
    }

    fn answer(&self, answers: impl IntoIterator<Item = Answer>) {
        self.answers.lock().unwrap().extend(answers);
    }

    fn answer_cancels(&self, answers: impl IntoIterator<Item = CancelAnswer>) {
        self.cancel_answers.lock().unwrap().extend(answers);
    }

    fn cancelled(&self) -> Vec<String> {
        let cancelled = self.cancelled.lock().unwrap();
        cancelled.iter().map(|job| job.0.clone()).collect()
    }

    /// Whether the first submission was told that nobody wants its Job.
    fn is_told_to_stop(&self) -> bool {
        self.signals.lock().unwrap()[0].is_cancelled()
    }

    /// Holds the next submission after its request arrived, until the sender
    /// is used.
    fn hold_a_submission(&self) -> mpsc::Sender<()> {
        let (release, held) = mpsc::channel();
        let hook: Hook = Box::new(move || {
            let _ = held.recv_timeout(Duration::from_secs(20));
        });
        *self.received.lock().unwrap() = Some(hook);
        release
    }

    fn submissions(&self) -> usize {
        self.submissions.load(Ordering::SeqCst)
    }
}

struct Adapter(Arc<Cloud>);

impl Provider for Adapter {
    fn id(&self) -> ProviderId {
        ProviderId(self.0.name.to_owned())
    }

    fn jobs_at_once(&self) -> Option<u32> {
        Some(2)
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        vec![EndpointDescriptor {
            local: self.0.local,
            // What a listing says, and not what its Jobs cost.
            est_cost_usd: 9.0,
            price: Some(Price::new(
                EST_COST,
                PriceUnit::Job,
                Date::new(2026, 12, 23).unwrap(),
            )),
            quality: 0.5,
            ..EndpointDescriptor::new(
                &format!("{}/text-to-video", self.0.name),
                self.0.name,
                "cloud",
                "cloud-1",
                &[Capability::TextToVideo],
            )
        }]
    }

    fn can_resume(&self) -> bool {
        self.0.can_resume
    }

    fn submit<'a>(
        &'a self,
        _: &'a EndpointDescriptor,
        _: &'a JobRequest,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobHandle, ProviderError>> {
        Box::pin(async move {
            let signal = workspace.cancel.clone();
            self.0.signals.lock().unwrap().push(signal);
            let nth = self.0.submissions.fetch_add(1, Ordering::SeqCst) + 1;
            if let Some(received) = self.0.received.lock().unwrap().take() {
                received();
            }
            let answer = self.0.answers.lock().unwrap().pop_front();
            match answer {
                None => Ok(JobHandle::new(JobId(format!("job-{nth}")), nth)),
                Some(Answer::Fails(kind)) => {
                    Err(ProviderError::Failed(JobFailure::new(kind, "not taken")))
                }
                Some(Answer::Busy(wait)) => {
                    workspace.phases.asked_to_wait(wait);
                    let busy = JobFailure::new(FailureKind::Overloaded, "not now");
                    Err(ProviderError::Failed(busy))
                }
                Some(Answer::Lost) => Err(ProviderError::Unanswered {
                    reason: "the connection broke".to_owned(),
                }),
                Some(Answer::NotSent) => Err(ProviderError::Cancelled),
                Some(Answer::Hangs) => std::future::pending().await,
            }
        })
    }

    fn poll<'a>(
        &'a self,
        job: &'a JobHandle,
        workspace: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobStatus, ProviderError>> {
        Box::pin(async move {
            let polls = self.0.polls.fetch_add(1, Ordering::SeqCst);
            let own = self.0.own.lock().unwrap().get(&job.id).cloned();
            let standing = own.unwrap_or_else(|| self.0.standing.lock().unwrap().clone());
            // Read after `standing`, so that charges set before it are reported
            // by the poll that ends the Job at the latest.
            for usd in std::mem::take(&mut *self.0.charges.lock().unwrap()) {
                workspace.phases.charged(usd);
            }
            match standing {
                // Always news, so that whoever starts to listen hears it.
                Standing::Running => Ok(JobStatus::Running {
                    progress: 1.0 - 1.0 / (polls + 1) as f32,
                }),
                Standing::Done => {
                    let output = workspace.dir.join("out.bin");
                    std::fs::write(&output, &job.id.0).unwrap();
                    Ok(JobStatus::Succeeded {
                        outputs: vec![JobOutput::File(output)],
                    })
                }
                Standing::Unreachable(failure) => Err(ProviderError::Failed(failure)),
                Standing::Failed(failure) => Ok(JobStatus::Failed(failure)),
                Standing::Cancelled => Ok(JobStatus::Cancelled),
                Standing::Forgotten => Err(ProviderError::UnknownJob {
                    job: job.id.clone(),
                }),
            }
        })
    }

    fn cancel<'a>(
        &'a self,
        job: &'a JobHandle,
    ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>> {
        self.0.cancels.fetch_add(1, Ordering::SeqCst);
        self.0.cancelled.lock().unwrap().push(job.id.clone());
        let answer = self.0.cancel_answers.lock().unwrap().pop_front();
        let answer = match answer {
            None => Ok(CancelOutcome::NotHonoured),
            Some(CancelAnswer::Honours) => {
                let mut own = self.0.own.lock().unwrap();
                own.insert(job.id.clone(), Standing::Cancelled);
                Ok(CancelOutcome::Honoured)
            }
            Some(CancelAnswer::Hangs) => return Box::pin(std::future::pending()),
            Some(CancelAnswer::Fails(kind)) => {
                Err(ProviderError::Failed(JobFailure::new(kind, "not asked")))
            }
        };
        Box::pin(async { answer })
    }
}

/// A reader that probes every file as a one-frame video.
struct AnyVideo;

impl MediaReader for AnyVideo {
    fn probe(&self, _: &Path) -> Result<MediaSpec, MediaError> {
        Ok(MediaSpec::Video(VideoSpec {
            width: 2,
            height: 2,
            codec: "fake".to_owned(),
            frame_rate: Rational::whole(24),
            frames: 1,
            duration: Rational::new(1, 24).unwrap(),
            sound: None,
        }))
    }

    fn open(&self, _: &Path, _: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
        Err(MediaError::Unsupported {
            reason: "fake".to_owned(),
        })
    }
}

/// `film` makes a video with one Job, and `still` claims that the same Job
/// makes an image.
fn node_types() -> NodeRegistry {
    let request = |ctx: &ExecCtx<'_>, _: &Values| {
        Ok(JobRequest::TextToVideo {
            audio: None,
            controls: Vec::new(),
            characters: Vec::new(),
            prompt: "a lighthouse".to_owned(),
            duration: Rational::whole(1),
            frame_size: Format::new(2, 2).unwrap(),
            resolution: None,
            rate: EditRate::new(24, 1).unwrap(),
            camera: None,
            seed: ctx.node.seed,
        })
    };
    let mut registry = NodeRegistry::default();
    for (id, ty) in [("film", PortType::Video), ("still", PortType::Image)] {
        let descriptor = NodeTypeDescriptor {
            ordered_params: Vec::new(),
            ranges: BTreeMap::new(),
            id: NodeTypeId::new(id),
            version: NodeVersion::Native(1),
            inputs: Vec::new(),
            outputs: vec![PortDecl::new("made", ty)],
            params: BTreeMap::new(),
            added_params: Default::default(),
            reads_set: false,
            cost: CostClass::Expensive,
            capability: Some(Capability::TextToVideo),
        };
        registry
            .register(descriptor, Arc::new(JobNode::new(request, &["made"])))
            .unwrap();
    }
    registry
}

/// One engine's life, with a disk cache no other shares.
struct App {
    engine: Engine,
    events: Receiver<Event>,
    _cache: TempDir,
}

impl App {
    fn new(cloud: &Arc<Cloud>) -> App {
        App::with_cache(cloud, tempfile::tempdir().unwrap())
    }

    /// An engine whose disk cache takes nothing: a file is where it keeps its
    /// entries.
    fn without_a_disk_cache(cloud: &Arc<Cloud>) -> App {
        let cache = tempfile::tempdir().unwrap();
        std::fs::write(cache.path().join("nodes"), b"").unwrap();
        App::with_cache(cloud, cache)
    }

    fn with_cache(cloud: &Arc<Cloud>, cache: TempDir) -> App {
        App::with_clouds(&[cloud], Workers::default(), cache)
    }

    fn with_clouds(clouds: &[&Arc<Cloud>], workers: Workers, cache: TempDir) -> App {
        let adapter = |&cloud: &&Arc<Cloud>| Arc::new(Adapter(cloud.clone())) as Arc<dyn Provider>;
        let engine = Engine::new(Services {
            node_types: Arc::new(node_types()),
            providers: Arc::new(ProviderRegistry::new(clouds.iter().map(adapter).collect())),
            media_reader: Arc::new(AnyVideo),
            workers,
            ..Services::bare(cache.path().to_owned())
        });
        App {
            events: engine.subscribe(),
            engine,
            _cache: cache,
        }
    }

    fn send(&self, command: Command) -> Reply {
        self.engine.request(Request::new(command)).unwrap()
    }

    /// A new project in `dir` whose one Shot has a Node of `node_type` as its
    /// Output Node.
    fn create(&self, dir: &Path, node_type: &str) -> Film<'_> {
        let created = self.send(Command::CreateProject {
            path: dir.to_owned(),
            name: "Pilot".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(2, 2).unwrap(),
        });
        let Reply::Opened {
            project, bundle, ..
        } = created
        else {
            panic!("expected Opened, got {created:?}");
        };
        Film {
            app: self,
            project,
            shot: self.create_shot(project, node_type),
            bundle,
        }
    }

    /// A new Shot with a Node of `node_type` as its Output Node.
    fn create_shot(&self, project: ProjectId, node_type: &str) -> ShotId {
        let created = self.send(Command::CreateShot {
            project,
            name: "Lighthouse".to_owned(),
            scene: None,
            index: None,
        });
        let Reply::ShotCreated { shot, .. } = created else {
            panic!("expected ShotCreated, got {created:?}");
        };
        let added = self.send(Command::AddNode {
            project,
            owner: shot.into(),
            node_type: NodeTypeId::new(node_type),
            params: BTreeMap::new(),
        });
        let Reply::NodeAdded { node, .. } = added else {
            panic!("expected NodeAdded, got {added:?}");
        };
        self.send(Command::SetOutputNode {
            project,
            owner: shot.into(),
            node,
            output: true,
        });
        // Unpinned, Routing chooses local Endpoints only.
        self.send(Command::PinEndpoint {
            project,
            owner: shot.into(),
            node,
            endpoint: Some(EndpointId(ENDPOINT.to_owned())),
        });
        shot
    }

    /// Opens the project in `bundle`, which [`App::create`] made.
    fn open(&self, bundle: &Path) -> Film<'_> {
        let opened = self.send(Command::OpenProject {
            path: bundle.to_owned(),
        });
        let Reply::Opened { project, .. } = opened else {
            panic!("expected Opened, got {opened:?}");
        };
        let snapshot = self.send(Command::Snapshot { project });
        let Reply::Snapshot { snapshot } = snapshot else {
            panic!("expected Snapshot, got {snapshot:?}");
        };
        Film {
            app: self,
            project,
            shot: snapshot.project.storyboard.unplaced[0].id,
            bundle: bundle.to_owned(),
        }
    }

    /// Every event up to the first that is `wanted`.
    fn hear(&self, what: &str, wanted: impl Fn(&Event) -> bool) -> Vec<Event> {
        // For all of them: a Job that goes on is never out of news.
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut seen = Vec::new();
        while !seen.last().is_some_and(&wanted) {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self.events.recv_timeout(left);
            seen.push(event.unwrap_or_else(|_| panic!("never {what}; saw {seen:#?}")));
        }
        seen
    }

    /// Waits until the ledger says something of a Job that is `wanted`.
    fn hear_of_job(&self, what: &str, wanted: impl Fn(&JobRecord) -> bool) -> JobRecord {
        let heard = self.hear(
            what,
            |event| matches!(event, Event::JobUpdated { job, .. } if wanted(job)),
        );
        match heard.last() {
            Some(Event::JobUpdated { job, .. }) => (**job).clone(),
            other => unreachable!("{other:?}"),
        }
    }

    fn hear_state(&self, state: JobState) -> JobRecord {
        self.hear_of_job(&format!("{state:?}"), |job| job.state == state)
    }

    /// Starts a Run of `film` whose Job its Provider has taken.
    fn run_until_submitted(&self, film: &Film<'_>) -> RunId {
        let run = film.run();
        self.hear("submitted", |e| matches!(e, Event::JobSubmitted { .. }));
        run
    }

    /// The outcome of `run`, among those of other Runs.
    fn outcome_of(&self, wanted: RunId) -> RunOutcome {
        let events = self.hear(
            "finished",
            |e| matches!(e, Event::RunFinished { run, .. } if *run == wanted),
        );
        match events.last() {
            Some(Event::RunFinished { outcome, .. }) => outcome.clone(),
            other => unreachable!("{other:?}"),
        }
    }

    fn run_outcome(&self) -> (Vec<Event>, RunOutcome) {
        let events = self.hear("finished", |e| matches!(e, Event::RunFinished { .. }));
        match events.last() {
            Some(Event::RunFinished { outcome, .. }) => (events.clone(), outcome.clone()),
            other => unreachable!("{other:?}"),
        }
    }
}

/// An open project with its one Shot.
struct Film<'a> {
    app: &'a App,
    project: ProjectId,
    shot: ShotId,
    bundle: PathBuf,
}

impl Film<'_> {
    fn run(&self) -> RunId {
        let started = self.app.send(Command::Run {
            project: self.project,
            owner: self.shot.into(),
            targets: None,
            acceptance: None,
        });
        match started {
            Reply::RunStarted { run } => run,
            other => panic!("expected RunStarted, got {other:?}"),
        }
    }

    /// Starts a Run that has to be refused, and returns why.
    fn refused(&self, acceptance: Option<RunAcceptance>) -> Error {
        let command = Command::Run {
            project: self.project,
            owner: self.shot.into(),
            targets: None,
            acceptance,
        };
        self.app.engine.request(Request::new(command)).unwrap_err()
    }

    fn set_budget(&self, budget: Option<Usd>) {
        self.app.send(Command::SetRoutingPolicy {
            project: self.project,
            policy: RoutingPolicy {
                budget,
                ..RoutingPolicy::default()
            },
        });
    }

    fn cancel(&self, run: RunId) {
        let project = self.project;
        let reply = self.app.send(Command::CancelRun { project, run });
        assert_eq!(reply, Reply::CancelRequested { run });
    }

    fn cancel_job(&self, job: JobRecordId) -> Result<Reply, Error> {
        let project = self.project;
        let command = Command::CancelJob { project, job };
        self.app.engine.request(Request::new(command))
    }

    fn dismiss_job(&self, job: JobRecordId) -> Result<Reply, Error> {
        let project = self.project;
        let command = Command::DismissJob { project, job };
        self.app.engine.request(Request::new(command))
    }

    /// Gives the Shot's Node a new seed, so its next Run needs a new result.
    fn reroll(&self) {
        let (project, shot) = (self.project, self.shot);
        let reply = self.app.send(Command::Snapshot { project });
        let Reply::Snapshot { snapshot } = reply else {
            panic!("expected Snapshot, got {reply:?}");
        };
        let node = snapshot.project.storyboard.unplaced[0].graph.nodes[0].id;
        self.app.send(Command::Reroll {
            project,
            owner: shot.into(),
            node,
        });
    }

    fn close(&self) {
        self.app.send(Command::CloseProject {
            project: self.project,
        });
    }

    fn reuse(&self) -> Reuse {
        let (project, shot) = (self.project, self.shot);
        match self.app.send(Command::Compile {
            project,
            owner: shot.into(),
        }) {
            Reply::Compiled { reuse, .. } => reuse,
            other => panic!("expected Compiled, got {other:?}"),
        }
    }

    fn jobs(&self) -> (Vec<JobRecord>, Spend) {
        let project = self.project;
        match self.app.send(Command::ListJobs { project }) {
            Reply::Jobs { jobs, spend, .. } => (jobs, spend),
            other => panic!("expected Jobs, got {other:?}"),
        }
    }

    /// The ledger's only Job.
    fn job(&self) -> JobRecord {
        match &self.jobs().0[..] {
            [job] => job.clone(),
            jobs => panic!("expected one Job, got {jobs:#?}"),
        }
    }

    fn takes(&self) -> Vec<Take> {
        let listed = self.app.send(Command::ListTakes {
            project: self.project,
            owner: self.shot.into(),
        });
        match listed {
            Reply::Takes { takes, .. } => takes,
            other => panic!("expected Takes, got {other:?}"),
        }
    }

    fn revision(&self) -> Revision {
        let project = self.project;
        match self.app.send(Command::Snapshot { project }) {
            Reply::Snapshot { snapshot } => snapshot.revision,
            other => panic!("expected Snapshot, got {other:?}"),
        }
    }
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_folder(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

fn until(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !condition() {
        assert!(Instant::now() < deadline, "never {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn is_disk_hit(events: &[Event]) -> bool {
    finished_as(events, &NodeOutcome::DiskHit)
}

fn finished_as(events: &[Event], wanted: &NodeOutcome) -> bool {
    events
        .iter()
        .any(|event| matches!(event, Event::NodeFinished { outcome, .. } if outcome == wanted))
}

/// Makes the closed project in `bundle` refuse writes to its ledger as `sql`
/// says, through triggers in its own database.
fn sabotage(bundle: &Path, sql: &str) {
    let database = std::fs::read_dir(bundle)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.is_file()
                && std::fs::read(path).is_ok_and(|bytes| bytes.starts_with(b"SQLite format 3\0"))
        })
        .expect("the bundle's database");
    let database = rusqlite::Connection::open(database).unwrap();
    database.execute_batch(sql).unwrap();
}

/// A closed project whose Shot is ready to Run, and nothing submitted yet.
fn an_idle_project(cloud: &Arc<Cloud>, dir: &Path) -> PathBuf {
    let app = App::new(cloud);
    let bundle = app.create(dir, "film").bundle;
    app.engine.shutdown();
    bundle
}

fn submitted_events(events: &[Event]) -> usize {
    let submitted = |event: &&Event| matches!(event, Event::JobSubmitted { .. });
    events.iter().filter(submitted).count()
}

/// Leaves a Job `submitted` in a closed project, and returns the project's
/// folder.
fn leave_a_job(cloud: &Arc<Cloud>, dir: &Path) -> PathBuf {
    let app = App::new(cloud);
    let film = app.create(dir, "film");
    film.run();
    app.hear("submitted", |e| matches!(e, Event::JobSubmitted { .. }));
    app.engine.shutdown();
    film.bundle.clone()
}

#[test]
fn a_crash_between_sending_and_the_answer_leaves_the_job_unknown() {
    let (dir, crashed) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cloud = Cloud::new();
    let before = App::new(&cloud);
    let film = before.create(dir.path(), "film");
    let copy = crashed.path().join("Pilot.studio");
    let (from, to) = (film.bundle.clone(), copy.clone());
    *cloud.received.lock().unwrap() = Some(Box::new(move || copy_folder(&from, &to)));
    film.run();
    before.hear("submitted", |e| matches!(e, Event::JobSubmitted { .. }));
    before.engine.shutdown();

    let after = App::new(&cloud);
    let reopened = after.open(&copy);

    let job = reopened.job();
    assert_eq!(job.state, JobState::Unknown);
    assert_eq!((job.job, job.submitted_at), (None, None));
    assert!(job.finished_at.is_some());
    let spend = reopened.jobs().1;
    let estimated = Estimate::exactly(EST_COST);
    assert_eq!((spend.actual_usd, spend.estimated), (Usd::ZERO, estimated));
    assert_eq!(cloud.submissions(), 1, "nothing is sent again by itself");
    // Only a Run whose user knows of it pays again, and the old Job stays
    // unknown.
    cloud.now(Standing::Done);
    let repeat = RunNeed::RepeatUnknownJob {
        node: job.node.unwrap(),
        job: job.id,
    };
    let run = |acceptance| {
        after.engine.request(Request::new(Command::Run {
            project: reopened.project,
            owner: reopened.shot.into(),
            targets: None,
            acceptance,
        }))
    };
    let refused = Error::AcceptanceRequired {
        new_cost: estimated,
        needs: vec![repeat.clone()],
    };
    assert_eq!(run(None), Err(refused));
    assert_eq!(cloud.submissions(), 1);
    run(Some(RunAcceptance {
        items: vec![repeat],
        ..RunAcceptance::default()
    }))
    .unwrap();
    assert_eq!(after.run_outcome().1, RunOutcome::Succeeded);
    let states = |jobs: Vec<JobRecord>| jobs.iter().map(|job| job.state).collect::<Vec<_>>();
    assert_eq!(
        states(reopened.jobs().0),
        [JobState::Unknown, JobState::Succeeded]
    );
    assert_eq!(cloud.submissions(), 2);
}

#[test]
fn a_crash_as_the_run_hears_of_its_job_loses_nothing() {
    let (dir, crashed) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cloud = Cloud::new();
    let before = App::new(&cloud);
    let film = before.create(dir.path(), "film");
    let copy = crashed.path().join("Pilot.studio");
    let (from, to) = (film.bundle.clone(), copy.clone());
    let (copied, done) = mpsc::channel();
    before.engine.subscribe_with(move |event| {
        let heard = matches!(event, Event::JobSubmitted { .. });
        if heard {
            copy_folder(&from, &to);
            copied.send(()).unwrap();
        }
        !heard
    });
    film.run();
    done.recv_timeout(Duration::from_secs(20)).unwrap();
    before.engine.shutdown();
    cloud.now(Standing::Done);

    let after = App::new(&cloud);
    let reopened = after.open(&copy);
    let job = after.hear_state(JobState::Succeeded);

    assert_eq!(job, reopened.job());
    assert_eq!(job.job, Some(JobId("job-1".to_owned())));
    assert_eq!(reopened.takes(), [], "a result nobody waits for is no Take");
    reopened.run();
    let (events, outcome) = after.run_outcome();
    assert_eq!(outcome, RunOutcome::Succeeded);
    assert!(is_disk_hit(&events), "{events:#?}");
    assert_eq!(reopened.takes().len(), 1);
    assert_eq!(reopened.jobs().0.len(), 1);
    assert_eq!(cloud.submissions(), 1);
}

#[test]
fn an_engine_that_stops_before_the_answer_leaves_the_job_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    cloud.answer([Answer::Hangs]);
    let before = App::new(&cloud);
    let film = before.create(dir.path(), "film");
    film.run();
    until("sent", || cloud.submissions() == 1);
    assert_eq!(film.job().state, JobState::Submitting);
    before.engine.shutdown();

    let after = App::new(&cloud);

    assert_eq!(after.open(&film.bundle).job().state, JobState::Unknown);
    assert_eq!(cloud.submissions(), 1);
}

#[test]
fn closing_a_project_stops_waiting_without_cancelling() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    film.run();
    app.hear("submitted", |e| matches!(e, Event::JobSubmitted { .. }));

    let closing = Instant::now();
    film.close();

    assert!(
        closing.elapsed() < Duration::from_secs(2),
        "it doesn't wait"
    );
    let (_, outcome) = app.run_outcome();
    assert!(
        matches!(&outcome, RunOutcome::Failed { reason, .. } if reason.contains("closed")),
        "{outcome:?}"
    );
    let polls = cloud.polls.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(cloud.polls.load(Ordering::SeqCst), polls, "no more polls");
    assert_eq!(cloud.cancels.load(Ordering::SeqCst), 0);
    // The same engine picks it up too.
    cloud.now(Standing::Done);
    let reopened = app.open(&film.bundle);
    app.hear_state(JobState::Succeeded);
    assert_eq!(reopened.job().state, JobState::Succeeded);
    assert_eq!(cloud.submissions(), 1);
}

#[test]
fn closing_just_as_a_job_ends_keeps_its_end_and_its_result() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    cloud.charge(&[0.07]);
    cloud.now(Standing::Done);
    film.run();
    // The ledger has it now, and whoever waits for the Job is yet to be told.
    let ended = app.hear_state(JobState::Succeeded);

    film.close();

    let reopened = app.open(&film.bundle);
    assert_eq!(reopened.job(), ended);
    assert_eq!(ended.actual_cost_usd, Some(Usd::from_cents(7)));
    let again = reopened.run();
    assert_eq!(app.outcome_of(again), RunOutcome::Succeeded);
    assert_eq!(cloud.submissions(), 1, "its result is cached");
}

/// The refusal of one more Job, where `budget` is set and `spent` is spent.
fn no_room(budget: Usd, spent: Spend) -> Error {
    Error::OverBudget {
        budget,
        spent,
        new_cost: Estimate::exactly(EST_COST),
    }
}

fn estimated(usd: Usd) -> Spend {
    Spend {
        estimated: Estimate::exactly(usd),
        ..Spend::default()
    }
}

#[test]
fn a_resumed_job_counts_once_against_the_budget() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let bundle = leave_a_job(&cloud, dir.path());
    let app = App::new(&cloud);
    let film = app.open(&bundle);
    // Less than it is estimated to cost, but it was submitted already.
    film.set_budget(Some(Usd::from_cents(20)));
    cloud.now(Standing::Done);
    app.hear_state(JobState::Succeeded);
    assert_eq!(film.jobs().1, estimated(EST_COST));
    film.reroll();

    // A cent short of room for a second one, and then not.
    let short = Usd::from_cents(99);
    film.set_budget(Some(short));
    assert_eq!(film.refused(None), no_room(short, estimated(EST_COST)));
    film.set_budget(Some(Usd::from_cents(100)));
    let run = film.run();

    assert_eq!(app.outcome_of(run), RunOutcome::Succeeded);
    assert_eq!(film.jobs().1, estimated(Usd::from_cents(100)));
    assert_eq!(cloud.submissions(), 2);
}

#[test]
fn a_job_of_unknown_fate_keeps_its_place_in_the_budget_once_dismissed() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    film.set_budget(Some(EST_COST));
    cloud.now(Standing::Forgotten);
    film.run();
    app.run_outcome();
    let lost = film.job();
    assert_eq!(lost.state, JobState::Unknown);
    let over = no_room(EST_COST, estimated(EST_COST));

    // It is refused outright, before it asks whether to repeat the Job.
    assert_eq!(film.refused(None), over);
    let agreed = RunAcceptance {
        max_cost_usd: Some(Usd::from_cents(100_000)),
        ..RunAcceptance::default()
    };
    assert_eq!(film.refused(Some(agreed)), over);
    film.dismiss_job(lost.id).unwrap();

    assert_eq!(film.refused(None), over);
    assert_eq!(film.jobs().1, estimated(EST_COST));
    assert_eq!(cloud.submissions(), 1);
}

#[test]
fn a_reported_cost_makes_the_room_that_the_estimate_took() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    // Room for one estimate and a half.
    let budget = Usd::from_cents(75);
    film.set_budget(Some(budget));
    cloud.now(Standing::Done);
    for charged in [0.10, 0.20] {
        cloud.charge(&[charged]);
        assert_eq!(app.outcome_of(film.run()), RunOutcome::Succeeded);
        film.reroll();
    }

    let spent = Spend {
        actual_usd: Usd::from_cents(30),
        ..Spend::default()
    };
    assert_eq!(film.refused(None), no_room(budget, spent));
    assert_eq!(cloud.submissions(), 2);
}

#[test]
fn a_budget_below_what_is_spent_stops_all_but_what_is_free() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    cloud.now(Standing::Done);
    assert_eq!(app.outcome_of(film.run()), RunOutcome::Succeeded);

    let little = Usd::from_cents(1);
    film.set_budget(Some(little));

    // Its result is cached, so it costs nothing.
    assert_eq!(app.outcome_of(film.run()), RunOutcome::Succeeded);
    film.reroll();
    assert_eq!(film.refused(None), no_room(little, estimated(EST_COST)));
    assert_eq!(cloud.submissions(), 1);
}

/// Closes the project that submitted a Job while another project's Run waits
/// for it, then goes on with that other project.
fn outlast_its_project(then: fn(&App, &Cloud, &Film<'_>)) {
    let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let owner = app.create(first.path(), "film");
    let other = app.create(second.path(), "film");
    owner.run();
    app.hear("submitted", |e| matches!(e, Event::JobSubmitted { .. }));
    other.run();
    let joined = other.project;
    app.hear(
        "joined",
        |e| matches!(e, Event::NodeProgress { project, .. } if *project == joined),
    );
    owner.close();
    app.hear("the owner's end", |e| {
        matches!(e, Event::RunFinished { .. })
    });
    then(&app, &cloud, &other);
    assert_eq!(cloud.submissions(), 1);
}

#[test]
fn a_job_another_projects_run_waits_for_outlasts_its_own_project() {
    outlast_its_project(|app, cloud, other| {
        cloud.now(Standing::Done);

        assert_eq!(app.run_outcome().1, RunOutcome::Succeeded);
        assert_eq!(other.takes().len(), 1);
    });
}

#[test]
fn a_job_is_let_go_once_the_last_project_that_wants_it_closes() {
    outlast_its_project(|_, cloud, other| {
        other.close();

        let polls = cloud.polls.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(cloud.polls.load(Ordering::SeqCst), polls);
        assert_eq!(cloud.cancels.load(Ordering::SeqCst), 0);
    });
}

#[test]
fn a_run_joins_the_resumed_job_that_makes_what_it_needs() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let bundle = leave_a_job(&cloud, dir.path());
    let app = App::new(&cloud);
    let film = app.open(&bundle);
    let reuse = film.reuse();
    let free = Estimate::exactly(Usd::ZERO);
    assert_eq!((reuse.in_flight.len(), reuse.new_cost), (1, free));

    film.run();
    app.hear("progress", |e| matches!(e, Event::NodeProgress { .. }));
    cloud.now(Standing::Done);
    let (events, outcome) = app.run_outcome();

    assert_eq!(outcome, RunOutcome::Succeeded);
    assert_eq!(film.takes().len(), 1);
    assert_eq!(submitted_events(&events), 0);
    assert_eq!(film.job().state, JobState::Succeeded);
    assert_eq!(cloud.submissions(), 1);
}

#[test]
fn a_resumed_job_that_cannot_be_polled_waits_with_the_reason() {
    for kind in [FailureKind::BadKey, FailureKind::Unavailable] {
        let dir = tempfile::tempdir().unwrap();
        let cloud = Cloud::new();
        let bundle = leave_a_job(&cloud, dir.path());
        let why = JobFailure::new(kind, "cannot ask");
        cloud.now(Standing::Unreachable(why.clone()));
        let app = App::new(&cloud);
        let film = app.open(&bundle);

        let waiting = app.hear_of_job("waiting", |job| job.error.is_some());

        assert_eq!(waiting.state, JobState::Submitted);
        assert_eq!(waiting.error, Some(why));
        assert_eq!(waiting.finished_at, None);
        // It carries on once the reason is gone.
        cloud.now(Standing::Done);
        let done = app.hear_state(JobState::Succeeded);
        assert_eq!(done.error, None);
        assert_eq!(film.job(), done);
        assert_eq!(cloud.submissions(), 1);
    }
}

#[test]
fn a_run_that_needs_a_job_waiting_for_a_key_hears_why_and_pays_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let bundle = leave_a_job(&cloud, dir.path());
    let no_key = JobFailure::new(FailureKind::BadKey, "no key is set");
    cloud.now(Standing::Unreachable(no_key));
    let app = App::new(&cloud);
    let film = app.open(&bundle);
    app.hear_of_job("waiting", |job| job.error.is_some());

    film.run();
    let (_, outcome) = app.run_outcome();

    assert!(
        matches!(
            &outcome,
            RunOutcome::Failed { reason, failure: Some(FailureKind::BadKey) }
                if reason.contains("no key is set")
        ),
        "{outcome:?}"
    );
    assert_eq!(film.job().state, JobState::Submitted);
    assert_eq!(cloud.submissions(), 1);
    // The next Run needs no new Job either.
    cloud.now(Standing::Done);
    film.run();
    assert_eq!(app.run_outcome().1, RunOutcome::Succeeded);
    assert_eq!(cloud.submissions(), 1);
}

#[test]
fn a_poll_that_fails_in_passing_costs_the_run_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let trouble = JobFailure::new(FailureKind::Unavailable, "503");
    cloud.now(Standing::Unreachable(trouble));
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    film.run();
    app.hear_of_job("waiting", |job| job.error.is_some());

    cloud.now(Standing::Done);

    assert_eq!(app.run_outcome().1, RunOutcome::Succeeded);
    assert_eq!(film.job().error, None);
    assert_eq!(cloud.submissions(), 1);
}

/// What a Job that `ends` so counts as in the spend, if its Provider reports
/// each of `charges` for it.
fn spend_after(charges: &[f64], ends: Standing, state: JobState) -> (Option<Usd>, Spend) {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    // Before it runs, so that its first poll ends it.
    cloud.charge(charges);
    cloud.now(ends);
    film.run();
    app.run_outcome();
    let job = film.job();
    assert_eq!(job.state, state);
    (job.actual_cost_usd, film.jobs().1)
}

#[test]
fn what_a_provider_charged_counts_instead_of_the_estimate_however_the_job_ended() {
    let refused = JobFailure::new(FailureKind::RefusedContent, "flagged");
    let expired = JobFailure::new(FailureKind::Expired, "deleted");
    let reported = |usd| {
        (
            Some(usd),
            Spend {
                actual_usd: usd,
                ..Spend::default()
            },
        )
    };
    let cases = [
        (Standing::Done, JobState::Succeeded),
        (Standing::Failed(refused), JobState::Failed),
        (Standing::Cancelled, JobState::Cancelled),
        (Standing::Unreachable(expired), JobState::Expired),
        (Standing::Forgotten, JobState::Unknown),
    ];
    for (ends, state) in cases {
        let charged = spend_after(&[0.07], ends.clone(), state);
        assert_eq!(charged, reported(Usd::from_cents(7)), "{state:?}");
        let free = spend_after(&[0.0], ends, state);
        assert_eq!(free, reported(Usd::ZERO), "{state:?}");
    }
    let corrected = spend_after(&[0.02, 0.05], Standing::Done, JobState::Succeeded);
    assert_eq!(corrected, reported(Usd::from_cents(5)));
}

#[test]
fn an_unusable_report_leaves_the_estimate_standing() {
    let estimated = Spend {
        estimated: Estimate::exactly(EST_COST),
        ..Spend::default()
    };
    for unusable in [-0.05, f64::NAN, f64::INFINITY, 1e9] {
        let counted = spend_after(&[unusable], Standing::Done, JobState::Succeeded);
        assert_eq!(counted, (None, estimated), "{unusable}");
    }
    let (usable, _) = spend_after(&[0.05, -1.0], Standing::Done, JobState::Succeeded);
    assert_eq!(usable, Some(Usd::from_cents(5)), "the usable one stands");
}

#[test]
fn a_charge_reported_before_a_poll_that_fails_is_not_lost() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    app.run_until_submitted(&film);
    cloud.charge(&[0.07]);
    let trouble = JobFailure::new(FailureKind::Unavailable, "503");
    cloud.now(Standing::Unreachable(trouble));

    let waiting = app.hear_of_job("waiting", |job| job.error.is_some());

    // The Job isn't over, so it still counts as its estimate.
    assert_eq!(
        (waiting.state, waiting.actual_cost_usd),
        (JobState::Submitted, None)
    );
    assert_eq!(film.jobs().1.estimated, Estimate::exactly(EST_COST));
    cloud.now(Standing::Done);
    app.run_outcome();
    let done = film.job();
    assert_eq!(done.state, JobState::Succeeded);
    assert_eq!(done.actual_cost_usd, Some(Usd::from_cents(7)));
    let spend = film.jobs().1;
    assert_eq!(
        (spend.actual_usd, spend.estimated),
        (Usd::from_cents(7), Estimate::default())
    );
}

#[test]
fn a_resumed_jobs_charge_is_recorded_and_outlives_the_engine() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let bundle = leave_a_job(&cloud, dir.path());
    cloud.charge(&[0.07]);
    cloud.now(Standing::Done);
    let app = App::new(&cloud);
    let film = app.open(&bundle);

    let done = app.hear_state(JobState::Succeeded);

    let charged = Usd::from_cents(7);
    assert_eq!(done.actual_cost_usd, Some(charged));
    assert_eq!(film.jobs().1.actual_usd, charged);
    app.engine.shutdown();
    let next = App::new(&cloud);
    let film = next.open(&bundle);
    assert_eq!(film.job(), done);
    assert_eq!(
        (film.jobs().1.actual_usd, cloud.submissions()),
        (charged, 1)
    );
}

#[test]
fn a_submission_is_repeated_only_when_there_is_no_job_for_certain() {
    use FailureKind::{Overloaded, RefusedContent, Unavailable};
    let cases = [
        (
            vec![Answer::Fails(Unavailable), Answer::Fails(Overloaded)],
            3,
            JobState::Succeeded,
        ),
        (vec![Answer::Fails(RefusedContent)], 1, JobState::Failed),
        (vec![Answer::Lost], 1, JobState::Unknown),
    ];
    for (answers, submissions, state) in cases {
        let dir = tempfile::tempdir().unwrap();
        let cloud = Cloud::new();
        cloud.now(Standing::Done);
        cloud.answer(answers);
        let app = App::new(&cloud);
        let film = app.create(dir.path(), "film");

        film.run();
        let (_, outcome) = app.run_outcome();

        assert_eq!(cloud.submissions(), submissions, "{state:?}");
        let job = film.job();
        assert_eq!(job.state, state);
        assert_eq!(job.error.is_some(), state != JobState::Succeeded);
        assert_eq!(
            outcome == RunOutcome::Succeeded,
            state == JobState::Succeeded
        );
    }
}

#[test]
fn a_run_cancelled_between_two_attempts_submits_nothing_more() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    // Every attempt there can be.
    cloud.answer([(); 4].map(|()| Answer::Fails(FailureKind::Unavailable)));
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    let project = film.project;
    let run = film.run();
    until("sent", || cloud.submissions() > 0);

    app.send(Command::CancelRun { project, run });

    let job = app.hear_state(JobState::Cancelled);
    assert!(cloud.submissions() < 4, "{}", cloud.submissions());
    let (_, spend) = film.jobs();
    assert_eq!(spend, Spend::default(), "there was no Job to bill");
    assert_eq!(film.job(), job);
}

#[test]
fn a_job_of_a_provider_that_cannot_resume_ends_with_the_engine() {
    for (local, state) in [(true, JobState::Failed), (false, JobState::Unknown)] {
        let dir = tempfile::tempdir().unwrap();
        let cloud = Cloud::of_kind(local, false);
        let bundle = leave_a_job(&cloud, dir.path());
        let app = App::new(&cloud);

        let job = app.open(&bundle).job();

        assert_eq!(job.state, state);
        assert_eq!(job.error, Some(JobFailure::other("the app closed")));
        assert_eq!(cloud.submissions(), 1);
    }
}

#[test]
fn a_resumed_job_ends_as_its_provider_says() {
    let expired = JobFailure::new(FailureKind::Expired, "deleted after 7 days");
    let refused = JobFailure::new(FailureKind::RefusedContent, "flagged");
    let cases = [
        (Standing::Failed(expired.clone()), JobState::Expired),
        (Standing::Unreachable(expired), JobState::Expired),
        (Standing::Failed(refused), JobState::Failed),
        (Standing::Forgotten, JobState::Unknown),
    ];
    for (standing, state) in cases {
        let dir = tempfile::tempdir().unwrap();
        let cloud = Cloud::new();
        let bundle = leave_a_job(&cloud, dir.path());
        cloud.now(standing);
        let app = App::new(&cloud);
        let film = app.open(&bundle);

        let job = app.hear_state(state);

        assert!(job.error.is_some());
        assert_eq!(film.job(), job);
        assert_eq!(cloud.submissions(), 1);
    }
}

#[test]
fn a_result_of_another_kind_than_the_nodes_fails_the_job() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    cloud.now(Standing::Done);
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "still");

    film.run();
    let (_, outcome) = app.run_outcome();

    assert!(matches!(outcome, RunOutcome::Failed { .. }), "{outcome:?}");
    assert_eq!(film.job().state, JobState::Failed);
}

#[test]
fn the_ledger_is_no_part_of_what_undo_and_revisions_cover() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    let revision = film.revision();

    film.run();
    app.hear("submitted", |e| matches!(e, Event::JobSubmitted { .. }));

    assert_eq!(film.job().state, JobState::Submitted);
    assert_eq!(film.revision(), revision, "a Job is no edit");
    // Undo reverts the edit before the Run, and the ledger stays.
    let jobs = film.jobs();
    let project = film.project;
    app.send(Command::Undo { project });
    assert_eq!(film.jobs(), jobs);
    for _ in ["the output", "the Node", "the Shot"] {
        app.send(Command::Undo { project });
    }
    cloud.now(Standing::Done);
    app.hear_state(JobState::Succeeded);
    let job = film.job();
    assert_eq!(job.owner, Some(film.shot.into()), "though the Shot is gone");
    app.send(Command::Redo { project });
    assert_eq!(film.job(), job);
}

#[test]
fn a_job_that_cannot_be_recorded_is_never_sent() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let bundle = an_idle_project(&cloud, dir.path());
    sabotage(
        &bundle,
        "CREATE TRIGGER full BEFORE INSERT ON job
         BEGIN SELECT RAISE(ABORT, 'no room for a Job'); END;",
    );
    let app = App::new(&cloud);
    let film = app.open(&bundle);

    film.run();
    let (events, outcome) = app.run_outcome();

    assert!(
        matches!(
            &outcome,
            RunOutcome::Failed { reason, .. }
                if reason.contains("cannot record the Job") && reason.contains("no room for a Job")
        ),
        "{outcome:?}"
    );
    assert_eq!(submitted_events(&events), 0);
    assert_eq!(film.jobs(), (Vec::new(), Spend::default()));
    assert_eq!(cloud.submissions(), 0);
}

/// FAIL keeps what the trigger did before it, so only the first write of a
/// handle fails.
const REFUSE_THE_FIRST_HANDLE: &str = "
    CREATE TABLE refused (at INTEGER);
    CREATE TRIGGER full BEFORE UPDATE ON job
    WHEN NEW.handle IS NOT NULL AND NOT EXISTS (SELECT 1 FROM refused)
    BEGIN
        INSERT INTO refused VALUES (1);
        SELECT RAISE(FAIL, 'no room for a handle');
    END;";

#[test]
fn a_handle_not_yet_stored_is_stored_as_the_project_closes() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let bundle = an_idle_project(&cloud, dir.path());
    sabotage(&bundle, REFUSE_THE_FIRST_HANDLE);
    let app = App::new(&cloud);
    let film = app.open(&bundle);
    film.run();
    app.hear("progress", |e| matches!(e, Event::NodeProgress { .. }));
    assert_eq!(film.job().state, JobState::Submitting);

    film.close();
    cloud.now(Standing::Done);
    let reopened = app.open(&bundle);

    app.hear_state(JobState::Succeeded);
    assert_eq!(reopened.jobs().0.len(), 1);
    assert_eq!(cloud.submissions(), 1);
}

#[test]
fn a_handle_that_cannot_be_stored_is_stored_with_the_next_change() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let bundle = an_idle_project(&cloud, dir.path());
    sabotage(&bundle, REFUSE_THE_FIRST_HANDLE);
    let app = App::new(&cloud);
    let film = app.open(&bundle);

    film.run();
    app.hear("progress", |e| matches!(e, Event::NodeProgress { .. }));
    let job = film.job();
    assert_eq!((job.state, job.job), (JobState::Submitting, None));
    cloud.now(Standing::Done);
    let (events, outcome) = app.run_outcome();

    assert_eq!(outcome, RunOutcome::Succeeded, "{events:#?}");
    assert_eq!(film.takes().len(), 1);
    let states: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::JobUpdated { job, .. } => Some(job.state),
            _ => None,
        })
        .collect();
    assert_eq!(states, [JobState::Submitted, JobState::Succeeded]);
    let job = film.job();
    assert_eq!(job.job, Some(JobId("job-1".to_owned())));
    assert!(job.submitted_at.is_some());
    film.run();
    assert!(is_disk_hit(&app.run_outcome().0));
    assert_eq!(cloud.submissions(), 1);
}

/// Checks a Job of `film` whose result `app` got but could not write to the
/// disk cache, then opens the project with an engine that can.
fn is_fetched_again(cloud: &Arc<Cloud>, app: &App, film: &Film<'_>) {
    let left = film.job();
    assert_eq!(left.state, JobState::Submitted);
    let why = left.error.expect("a reason");
    assert!(
        why.reason.contains("cannot be written to the cache"),
        "{why}"
    );
    film.run();
    let (events, outcome) = app.run_outcome();
    assert_eq!(outcome, RunOutcome::Succeeded);
    assert!(finished_as(&events, &NodeOutcome::MemoryHit), "{events:#?}");
    assert_eq!(film.takes().len(), 1);
    assert_eq!(film.job().state, JobState::Submitted);
    app.engine.shutdown();

    let next = App::new(cloud);
    let reopened = next.open(&film.bundle);
    let job = next.hear_state(JobState::Succeeded);
    assert_eq!((job.id, job.error), (left.id, None));
    reopened.run();
    let (events, outcome) = next.run_outcome();
    assert_eq!(outcome, RunOutcome::Succeeded);
    assert!(is_disk_hit(&events), "{events:#?}");
    assert_eq!(reopened.jobs().0.len(), 1);
    assert_eq!(cloud.submissions(), 1);
}

#[test]
fn a_result_the_disk_cache_cannot_take_is_fetched_again_by_the_next_engine() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    cloud.now(Standing::Done);
    let app = App::without_a_disk_cache(&cloud);
    let film = app.create(dir.path(), "film");
    film.run();
    assert_eq!(app.run_outcome().1, RunOutcome::Succeeded);

    is_fetched_again(&cloud, &app, &film);
}

#[test]
fn a_resumed_result_the_disk_cache_cannot_take_is_fetched_again_too() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let bundle = leave_a_job(&cloud, dir.path());
    cloud.now(Standing::Done);
    let app = App::without_a_disk_cache(&cloud);
    let film = app.open(&bundle);
    app.hear_of_job("kept", |job| job.error.is_some());
    assert_eq!(film.takes(), []);

    is_fetched_again(&cloud, &app, &film);
}

#[test]
fn cancelling_a_run_cancels_its_job_at_the_provider() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    let run = app.run_until_submitted(&film);
    cloud.answer_cancels([CancelAnswer::Honours]);

    film.cancel(run);

    let job = app.hear_state(JobState::Cancelled);
    assert_eq!(cloud.cancelled(), ["job-1"]);
    assert_eq!(film.job(), job);
    assert!(job.submitted_at <= job.cancel_requested_at);
    assert!(job.cancel_requested_at.is_some() && job.cancel_requested_at <= job.finished_at);
    assert!(!cloud.is_told_to_stop(), "it runs elsewhere");
    // Nobody says what the Provider charged for what ran until then.
    assert_eq!(film.jobs().1.estimated, Estimate::exactly(EST_COST));
    // What was cancelled is made anew.
    cloud.now(Standing::Done);
    film.run();
    assert_eq!(app.run_outcome().1, RunOutcome::Succeeded);
    assert_eq!(cloud.submissions(), 2);
}

#[test]
fn a_job_that_finishes_despite_the_cancel_makes_the_next_run_a_hit() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    let run = app.run_until_submitted(&film);

    film.cancel(run);

    // The Run is over at once. The Job isn't.
    assert_eq!(app.outcome_of(run), RunOutcome::Cancelled);
    until("asked", || cloud.cancelled() == ["job-1"]);
    let job = film.job();
    assert_eq!((job.state, job.finished_at), (JobState::Submitted, None));
    assert!(job.cancel_requested_at.is_some());
    cloud.now(Standing::Done);
    let job = app.hear_state(JobState::Succeeded);
    assert!(job.cancel_requested_at.is_some());
    assert_eq!(film.takes(), []);
    film.run();
    let (events, outcome) = app.run_outcome();
    assert_eq!(outcome, RunOutcome::Succeeded);
    assert!(is_disk_hit(&events), "{events:#?}");
    assert_eq!(film.takes().len(), 1);
    assert_eq!((cloud.submissions(), cloud.cancelled().len()), (1, 1));
}

#[test]
fn a_job_another_run_needs_is_cancelled_only_with_the_last_of_them() {
    let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let owner = app.create(first.path(), "film");
    let other = app.create(second.path(), "film");
    let submitter = app.run_until_submitted(&owner);
    let same = owner.run();
    let elsewhere = other.run();
    let joined = other.project;
    app.hear(
        "joined",
        |e| matches!(e, Event::NodeProgress { project, .. } if *project == joined),
    );

    for (film, run) in [(&owner, submitter), (&owner, same)] {
        film.cancel(run);
        assert_eq!(app.outcome_of(run), RunOutcome::Cancelled);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(cloud.cancelled(), [] as [&str; 0]);
        assert_eq!(owner.job().cancel_requested_at, None);
    }
    cloud.answer_cancels([CancelAnswer::Honours]);
    other.cancel(elsewhere);

    let job = app.hear_state(JobState::Cancelled);
    assert_eq!(owner.job(), job);
    assert_eq!((cloud.submissions(), cloud.cancelled().len()), (1, 1));
}

#[test]
fn the_run_left_with_a_shared_job_gets_its_result() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    let first = app.run_until_submitted(&film);
    let second = film.run();
    app.hear(
        "joined",
        |e| matches!(e, Event::NodeProgress { run, .. } if *run == second),
    );

    film.cancel(first);
    assert_eq!(app.outcome_of(first), RunOutcome::Cancelled);
    cloud.now(Standing::Done);

    assert_eq!(app.outcome_of(second), RunOutcome::Succeeded);
    assert_eq!(film.takes().len(), 1);
    assert_eq!((cloud.submissions(), cloud.cancelled().len()), (1, 0));
}

#[test]
fn a_run_never_waits_for_a_job_that_is_being_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    let run = app.run_until_submitted(&film);
    film.cancel(run);
    until("asked", || cloud.cancelled() == ["job-1"]);

    let reuse = film.reuse();
    let price = Estimate::exactly(EST_COST);
    assert_eq!((reuse.in_flight, reuse.new_cost), (vec![], price));

    // The cancel isn't honoured, and the first Job goes on.
    let next = app.run_until_submitted(&film);
    let second = JobId("job-2".to_owned());
    cloud.own.lock().unwrap().insert(second, Standing::Done);

    assert_eq!(app.outcome_of(next), RunOutcome::Succeeded);
    let states: Vec<_> = film.jobs().0.iter().map(|job| job.state).collect();
    assert_eq!(states, [JobState::Submitted, JobState::Succeeded]);
}

/// Whichever comes first, the second Run gets a result: from the first Run's
/// Job, which then isn't cancelled, or from one of its own.
#[test]
fn a_run_that_starts_as_the_last_one_is_cancelled_gets_its_result() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    for round in 0..20 {
        cloud.now(Standing::Running);
        cloud.answer_cancels([CancelAnswer::Honours]);
        let first = app.run_until_submitted(&film);
        film.cancel(first);
        // A worker sees the cancel within 20 ms.
        std::thread::sleep(Duration::from_millis(round * 3 / 2));
        let second = film.run();
        // Long enough for a Job it should not have joined to be cancelled.
        std::thread::sleep(Duration::from_millis(50));
        cloud.now(Standing::Done);

        assert_eq!(app.outcome_of(second), RunOutcome::Succeeded, "{round}");

        cloud.cancel_answers.lock().unwrap().clear();
        film.reroll();
    }
}

#[test]
fn a_cancel_that_does_not_get_through_loses_nothing_and_is_repeated() {
    use FailureKind::{BadKey, Unavailable};
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    let run = app.run_until_submitted(&film);
    cloud.answer_cancels([
        CancelAnswer::Fails(BadKey),
        CancelAnswer::Fails(Unavailable),
        CancelAnswer::Honours,
    ]);

    film.cancel(run);

    for kind in [BadKey, Unavailable] {
        let waiting = app.hear_of_job("waiting", |job| job.error.is_some());
        assert_eq!(waiting.state, JobState::Submitted);
        let why = waiting.error.unwrap();
        assert_eq!(why.kind, Some(kind));
        assert!(why.reason.contains("asked to cancel"), "{why}");
    }
    let job = app.hear_state(JobState::Cancelled);
    assert_eq!(job.error, None);
    assert_eq!(cloud.cancelled(), ["job-1"; 3]);
}

#[test]
fn a_run_cancelled_as_its_job_is_sent_cancels_the_job_once_it_has_a_handle() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    let release = cloud.hold_a_submission();
    cloud.answer_cancels([CancelAnswer::Honours]);
    let run = film.run();
    until("sent", || cloud.submissions() == 1);

    film.cancel(run);

    assert_eq!(app.outcome_of(run), RunOutcome::Cancelled);
    until("noted", || film.job().cancel_requested_at.is_some());
    assert_eq!(film.job().state, JobState::Submitting, "nobody can tell");
    assert!(cloud.is_told_to_stop());
    release.send(()).unwrap();
    let job = app.hear_state(JobState::Cancelled);
    assert_eq!(job.job, Some(JobId("job-1".to_owned())));
    assert_eq!(cloud.cancelled(), ["job-1"]);
    assert_eq!(film.jobs().1.estimated, Estimate::exactly(EST_COST));
}

#[test]
fn a_submission_cancelled_under_way_ends_as_its_answer_says() {
    let cases = [
        (Answer::NotSent, JobState::Cancelled, Usd::ZERO),
        (Answer::Lost, JobState::Unknown, EST_COST),
        (
            Answer::Fails(FailureKind::RefusedContent),
            JobState::Failed,
            Usd::ZERO,
        ),
        // There is no second attempt.
        (
            Answer::Fails(FailureKind::Unavailable),
            JobState::Cancelled,
            Usd::ZERO,
        ),
    ];
    for (answer, state, spent) in cases {
        let dir = tempfile::tempdir().unwrap();
        let cloud = Cloud::new();
        cloud.answer([answer]);
        let release = cloud.hold_a_submission();
        let app = App::new(&cloud);
        let film = app.create(dir.path(), "film");
        let run = film.run();
        until("sent", || cloud.submissions() == 1);
        film.cancel(run);
        until("told", || cloud.is_told_to_stop());

        release.send(()).unwrap();

        let job = app.hear_state(state);
        assert!(job.cancel_requested_at.is_some());
        assert_eq!(film.jobs().1.estimated, Estimate::exactly(spent), "{state}");
        assert_eq!((cloud.submissions(), cloud.cancelled().len()), (1, 0));
    }
}

#[test]
fn a_job_whose_handle_could_not_be_stored_is_cancelled_all_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let bundle = an_idle_project(&cloud, dir.path());
    sabotage(&bundle, REFUSE_THE_FIRST_HANDLE);
    let app = App::new(&cloud);
    let film = app.open(&bundle);
    let run = film.run();
    app.hear("progress", |e| matches!(e, Event::NodeProgress { .. }));
    assert_eq!(film.job().state, JobState::Submitting);
    cloud.answer_cancels([CancelAnswer::Honours]);

    film.cancel(run);

    let job = app.hear_state(JobState::Cancelled);
    assert_eq!(cloud.cancelled(), ["job-1"]);
    assert_eq!(job.job, Some(JobId("job-1".to_owned())));
}

/// The ledger can't take the first request to cancel a Job.
const REFUSE_THE_FIRST_CANCEL: &str = "
    CREATE TABLE refused (at INTEGER);
    CREATE TRIGGER full BEFORE UPDATE ON job
    WHEN NEW.cancel_requested_at IS NOT NULL AND NOT EXISTS (SELECT 1 FROM refused)
    BEGIN
        INSERT INTO refused VALUES (1);
        SELECT RAISE(FAIL, 'no room for a request');
    END;";

/// As when the Job stops before the request to cancel it is written.
#[test]
fn a_job_that_ends_before_its_cancel_is_noted_says_it_was_requested() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let bundle = an_idle_project(&cloud, dir.path());
    sabotage(&bundle, REFUSE_THE_FIRST_CANCEL);
    let app = App::new(&cloud);
    let film = app.open(&bundle);
    let run = app.run_until_submitted(&film);
    film.cancel(run);
    until("asked", || cloud.cancelled() == ["job-1"]);
    assert_eq!(film.job().cancel_requested_at, None);

    cloud.now(Standing::Cancelled);

    let requested = app.hear_of_job("requested", |job| job.cancel_requested_at.is_some());
    assert_eq!(requested.state, JobState::Submitted);
    let job = app.hear_state(JobState::Cancelled);
    assert_eq!(job.cancel_requested_at, requested.cancel_requested_at);
}

#[test]
fn a_cancel_that_got_no_answer_is_asked_again_after_a_restart() {
    let (dir, crashed) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cloud = Cloud::new();
    let before = App::new(&cloud);
    let film = before.create(dir.path(), "film");
    let run = before.run_until_submitted(&film);
    cloud.answer_cancels([CancelAnswer::Fails(FailureKind::Unavailable)]);
    film.cancel(run);
    before.hear_of_job("waiting", |job| job.error.is_some());
    let copy = crashed.path().join("Pilot.studio");
    copy_folder(&film.bundle, &copy);
    before.engine.shutdown();
    cloud.cancelled.lock().unwrap().clear();
    cloud.answer_cancels([CancelAnswer::Honours]);

    let after = App::new(&cloud);
    let reopened = after.open(&copy);

    let job = after.hear_state(JobState::Cancelled);
    assert_eq!(job, reopened.job());
    assert_eq!(cloud.cancelled(), ["job-1"]);
    assert_eq!(cloud.submissions(), 1);
}

#[test]
fn a_run_cancelled_just_before_its_project_closes_still_cancels_its_job() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    let run = app.run_until_submitted(&film);
    cloud.answer_cancels([CancelAnswer::Honours]);

    film.cancel(run);
    film.close();

    // The Provider was asked by now, unless the machine is too slow for that.
    // Then the ledger says that it has to be, which only a Run could have it
    // say, and the project asks once it is open again.
    let reopened = app.open(&film.bundle);
    assert!(reopened.job().cancel_requested_at.is_some());
    until("cancelled", || reopened.job().state == JobState::Cancelled);
    let asked = cloud.cancelled();
    assert!(!asked.is_empty());
    assert!(asked.iter().all(|job| job == "job-1"), "{asked:?}");
    assert_eq!(cloud.submissions(), 1);
}

/// The ledger refused the request at first, and the Provider doesn't answer.
#[test]
fn a_cancel_unanswered_as_its_project_closes_is_in_the_ledger_and_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let bundle = an_idle_project(&cloud, dir.path());
    sabotage(&bundle, REFUSE_THE_FIRST_CANCEL);
    let app = App::new(&cloud);
    let film = app.open(&bundle);
    let run = app.run_until_submitted(&film);
    cloud.answer_cancels([CancelAnswer::Hangs, CancelAnswer::Honours]);
    film.cancel(run);
    until("asked", || cloud.cancelled() == ["job-1"]);
    assert_eq!(film.job().cancel_requested_at, None);

    film.close();

    let reopened = app.open(&bundle);
    assert!(reopened.job().cancel_requested_at.is_some());
    until("cancelled", || reopened.job().state == JobState::Cancelled);
    assert_eq!(cloud.cancelled(), ["job-1"; 2]);
    assert_eq!(cloud.submissions(), 1);
}

#[test]
fn a_job_whose_own_project_closed_is_let_go_and_not_cancelled() {
    let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let owner = app.create(first.path(), "film");
    let other = app.create(second.path(), "film");
    app.run_until_submitted(&owner);
    let run = other.run();
    let joined = other.project;
    app.hear(
        "joined",
        |e| matches!(e, Event::NodeProgress { project, .. } if *project == joined),
    );
    owner.close();

    other.cancel(run);

    assert_eq!(app.outcome_of(run), RunOutcome::Cancelled);
    std::thread::sleep(Duration::from_millis(100));
    cloud.now(Standing::Done);
    let reopened = app.open(&owner.bundle);
    app.hear_state(JobState::Succeeded);
    assert_eq!(reopened.job().cancel_requested_at, None);
    assert_eq!((cloud.submissions(), cloud.cancelled().len()), (1, 0));
}

#[test]
fn a_local_job_is_told_to_stop_once_no_run_needs_it() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::of_kind(true, false);
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    let first = app.run_until_submitted(&film);
    let second = film.run();
    app.hear(
        "joined",
        |e| matches!(e, Event::NodeProgress { run, .. } if *run == second),
    );
    cloud.answer_cancels([CancelAnswer::Honours]);

    film.cancel(first);
    assert_eq!(app.outcome_of(first), RunOutcome::Cancelled);
    std::thread::sleep(Duration::from_millis(100));
    assert!(!cloud.is_told_to_stop());
    film.cancel(second);

    app.hear_state(JobState::Cancelled);
    assert!(cloud.is_told_to_stop());
}

#[test]
fn a_resumed_job_is_cancelled_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let bundle = leave_a_job(&cloud, dir.path());
    let app = App::new(&cloud);
    let film = app.open(&bundle);
    let (job, revision) = (film.job().id, film.revision());

    // The Provider takes note, and a second request changes nothing.
    for _ in 0..2 {
        let requested = Reply::JobCancelRequested { job };
        assert_eq!(film.cancel_job(job), Ok(requested));
        let record = film.job();
        assert_eq!(record.state, JobState::Submitted);
        assert!(record.cancel_requested_at.is_some());
    }
    until("asked", || cloud.cancelled() == ["job-1"]);
    cloud.now(Standing::Cancelled);

    let ended = app.hear_state(JobState::Cancelled);
    assert_eq!(film.job(), ended);
    assert_eq!(film.revision(), revision);
    let over = Error::JobIsOver {
        job,
        state: JobState::Cancelled,
    };
    assert_eq!(film.cancel_job(job), Err(over));
    assert_eq!((cloud.submissions(), cloud.cancelled().len()), (1, 1));
}

#[test]
fn a_job_that_a_run_needs_is_not_cancelled_by_itself() {
    let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cloud = Cloud::new();
    let bundle = leave_a_job(&cloud, first.path());
    let app = App::new(&cloud);
    let owner = app.open(&bundle);
    let other = app.create(second.path(), "film");
    let job = owner.job().id;
    let run = other.run();
    app.hear("joined", |e| matches!(e, Event::NodeProgress { .. }));

    let refused = owner.cancel_job(job);

    assert_eq!(refused, Err(Error::JobInUse { job }));
    assert_eq!(owner.job().cancel_requested_at, None);
    cloud.now(Standing::Done);
    assert_eq!(app.outcome_of(run), RunOutcome::Succeeded);
    assert_eq!(cloud.cancelled(), [] as [&str; 0]);
}

#[test]
fn a_job_whose_provider_is_missing_is_cancelled_by_the_engine_that_has_it() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let bundle = leave_a_job(&cloud, dir.path());
    let without = Engine::new(Services::bare(dir.path().join("cache")));
    let opened = without.request(Request::new(Command::OpenProject {
        path: bundle.clone(),
    }));
    let Ok(Reply::Opened { project, .. }) = opened else {
        panic!("expected Opened, got {opened:?}");
    };
    let job = JobRecordId(1);

    let cancel = Request::new(Command::CancelJob { project, job });

    let requested = Reply::JobCancelRequested { job };
    assert_eq!(without.request(cancel), Ok(requested));
    without.shutdown();
    cloud.answer_cancels([CancelAnswer::Honours]);
    let app = App::new(&cloud);
    app.open(&bundle);
    app.hear_state(JobState::Cancelled);
    assert_eq!(cloud.cancelled(), ["job-1"]);
}

#[test]
fn only_an_unknown_job_is_dismissed_and_it_stays_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    cloud.answer([Answer::Lost]);
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    film.run();
    app.run_outcome();
    let (job, revision) = (film.job(), film.revision());
    let spend = film.jobs().1;
    assert_eq!((job.state, job.dismissed), (JobState::Unknown, false));

    let id = job.id;
    assert_eq!(film.dismiss_job(id), Ok(Reply::JobDismissed { job: id }));

    let heard = app.hear_of_job("dismissed", |job| job.dismissed);
    let expected = JobRecord {
        dismissed: true,
        ..job
    };
    assert_eq!(heard, expected);
    assert_eq!(film.jobs(), (vec![expected], spend));
    assert_eq!(film.dismiss_job(id), Ok(Reply::JobDismissed { job: id }));
    assert_eq!(app.events.try_iter().count(), 0, "it is dismissed already");
    assert_eq!(film.revision(), revision);
    let over = Error::JobIsOver {
        job: id,
        state: JobState::Unknown,
    };
    assert_eq!(film.cancel_job(id), Err(over));
    // One that is going has nothing to dismiss.
    app.run_until_submitted(&film);
    let going = film.jobs().0[1].id;
    let refused = Error::JobNotUnknown {
        job: going,
        state: JobState::Submitted,
    };
    assert_eq!(film.dismiss_job(going), Err(refused));
}

#[test]
fn a_job_command_names_a_job_of_an_open_project_and_expects_no_revision() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    let (project, job) = (film.project, JobRecordId(7));
    let nowhere = ProjectId(99);
    let commands: [fn(ProjectId, JobRecordId) -> Command; 2] = [
        |project, job| Command::CancelJob { project, job },
        |project, job| Command::DismissJob { project, job },
    ];
    for command in commands {
        let send = |project| app.engine.request(Request::new(command(project, job)));

        assert_eq!(send(project), Err(Error::JobNotFound { job }));
        let not_open = Error::ProjectNotOpen { project: nowhere };
        assert_eq!(send(nowhere), Err(not_open));
        let expecting = Request::new(command(project, job)).expecting(film.revision());
        let refused = app.engine.request(expecting);
        assert!(
            matches!(refused, Err(Error::InvalidRequest { .. })),
            "{refused:?}"
        );
    }
}

/// Lets the cloud run `max` Jobs at once.
fn limit(app: &App, max: u32) {
    app.send(Command::SetProviderJobLimit {
        provider: ProviderId("cloud".to_owned()),
        max: Some(max),
    });
}

/// A new project in `dir` whose Job is no other's.
fn another<'a>(app: &'a App, dir: &TempDir) -> Film<'a> {
    let film = app.create(dir.path(), "film");
    film.reroll();
    film
}

/// Waits until the Job of `run` waits for a slot.
fn hear_wait(app: &App, wanted: RunId) {
    let waits = |event: &Event| {
        matches!(event, Event::NodeProgress { run, phase, .. }
            if *run == wanted && *phase == Some(JobPhase::WaitingForSlot))
    };
    app.hear("waiting", waits);
}

#[test]
fn a_job_beyond_the_limit_waits_and_neither_provider_nor_ledger_knows_of_it() {
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    let films = dirs.each_ref().map(|dir| another(&app, dir));
    for film in &films[..2] {
        app.run_until_submitted(film);
    }

    let run = films[2].run();
    hear_wait(&app, run);

    assert_eq!(films[2].jobs().0, []);
    assert_eq!(cloud.submissions(), 2);
    // A higher limit is a slot at once.
    limit(&app, 3);
    app.hear(
        "submitted",
        |e| matches!(e, Event::JobSubmitted { run: r, .. } if *r == run),
    );
    cloud.now(Standing::Done);
    assert_eq!(app.outcome_of(run), RunOutcome::Succeeded);
    assert_eq!(cloud.submissions(), 3);
}

#[test]
fn a_job_that_waits_goes_as_another_ends_or_is_never_sent_if_its_run_is_cancelled() {
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let cloud = Cloud::new();
    let app = App::new(&cloud);
    limit(&app, 1);
    let [first, given_up, next] = dirs.each_ref().map(|dir| another(&app, dir));
    app.run_until_submitted(&first);
    let running = JobId("job-1".to_owned());
    cloud
        .own
        .lock()
        .unwrap()
        .insert(running.clone(), Standing::Running);
    let cancelled = given_up.run();
    hear_wait(&app, cancelled);
    let run = next.run();
    hear_wait(&app, run);

    let since = Instant::now();
    given_up.cancel(cancelled);
    assert_eq!(app.outcome_of(cancelled), RunOutcome::Cancelled);
    assert!(since.elapsed() < Duration::from_secs(5));

    assert_eq!(cloud.submissions(), 1);
    cloud.now(Standing::Done);
    cloud.own.lock().unwrap().insert(running, Standing::Done);
    assert_eq!(app.outcome_of(run), RunOutcome::Succeeded);
    assert_eq!(cloud.submissions(), 2);
    assert_eq!(given_up.jobs().0, []);
}

#[test]
fn jobs_waiting_for_one_provider_hold_up_no_other() {
    let dirs = [(); 4].map(|()| tempfile::tempdir().unwrap());
    let (cloud, annex) = (Cloud::new(), Arc::new(Cloud::named("annex", false, true)));
    annex.now(Standing::Done);
    let workers = Workers {
        cpu: 1,
        job_waits: 2,
    };
    let app = App::with_clouds(&[&cloud, &annex], workers, tempfile::tempdir().unwrap());
    limit(&app, 1);
    let films = dirs.each_ref().map(|dir| another(&app, dir));
    let [first, second, third, elsewhere] = &films;
    app.run_until_submitted(first);
    hear_wait(&app, second.run());
    third.run();
    let snapshot = app.send(Command::Snapshot {
        project: elsewhere.project,
    });
    let Reply::Snapshot { snapshot } = snapshot else {
        panic!("expected Snapshot, got {snapshot:?}");
    };
    app.send(Command::PinEndpoint {
        project: elsewhere.project,
        owner: elsewhere.shot.into(),
        node: snapshot.project.storyboard.unplaced[0].graph.nodes[0].id,
        endpoint: Some(EndpointId("annex/text-to-video".to_owned())),
    });

    let run = elsewhere.run();

    assert_eq!(app.outcome_of(run), RunOutcome::Succeeded);
    assert_eq!((cloud.submissions(), annex.submissions()), (1, 1));
}

#[test]
fn a_resumed_job_takes_up_a_slot() {
    let (dir, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cloud = Cloud::new();
    let bundle = leave_a_job(&cloud, dir.path());
    let app = App::new(&cloud);
    limit(&app, 1);
    let film = another(&app, &other);
    app.open(&bundle);

    let run = film.run();
    hear_wait(&app, run);

    assert_eq!(cloud.submissions(), 1);
    cloud.now(Standing::Done);
    assert_eq!(app.outcome_of(run), RunOutcome::Succeeded);
    assert_eq!(cloud.submissions(), 2);
}

/// Another project turns out to have a Job for the same result, which is paid
/// for already.
#[test]
fn a_job_that_waits_makes_way_for_a_resumed_one_that_makes_the_same() {
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let cloud = Cloud::new();
    let bundle = leave_a_job(&cloud, dirs[0].path());
    let app = App::new(&cloud);
    limit(&app, 1);
    app.run_until_submitted(&another(&app, &dirs[1]));
    let film = app.create(dirs[2].path(), "film");
    let run = film.run();
    hear_wait(&app, run);

    app.open(&bundle);
    app.hear("joined", |event| {
        matches!(event, Event::NodeProgress { run: r, phase, .. }
            if *r == run && *phase != Some(JobPhase::WaitingForSlot))
    });
    cloud.now(Standing::Done);

    assert_eq!(app.outcome_of(run), RunOutcome::Succeeded);
    assert_eq!(cloud.submissions(), 2);
    assert_eq!(film.takes().len(), 1);
    assert_eq!(film.jobs().0, []);
}

/// The Provider said no, so nothing was sent that anybody has to pay for,
/// however the engine ends while it waits to ask again.
#[test]
fn a_job_turned_away_waits_as_long_as_the_provider_asks_and_is_no_unknown_one() {
    let (dir, crashed) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cloud = Cloud::new();
    cloud.now(Standing::Done);
    let wait = Duration::from_secs(2);
    cloud.answer([Answer::Busy(wait)]);
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    let since = Instant::now();
    let run = film.run();
    hear_wait(&app, run);
    let waiting = film.job();
    let copy = crashed.path().join("Pilot.studio");
    copy_folder(&film.bundle, &copy);

    assert_eq!(app.outcome_of(run), RunOutcome::Succeeded);

    assert!(since.elapsed() >= wait);
    assert_eq!(cloud.submissions(), 2);
    assert_eq!(waiting.state, JobState::Submitting);
    let kind = waiting.error.and_then(|failure| failure.kind);
    assert_eq!(kind, Some(FailureKind::Overloaded));
    assert_eq!(
        (film.job().state, film.job().error),
        (JobState::Succeeded, None)
    );
    let after = App::new(&cloud);
    let reopened = after.open(&copy);
    assert_eq!(reopened.job().state, JobState::Failed);
    assert_eq!(reopened.jobs().1, Spend::default());
}

#[test]
fn a_submission_under_way_is_told_to_stop_as_its_project_closes() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new();
    let release = cloud.hold_a_submission();
    cloud.answer([Answer::NotSent]);
    let app = App::new(&cloud);
    let film = app.create(dir.path(), "film");
    let bundle = film.bundle.clone();
    film.run();
    until("sent", || cloud.submissions() == 1);

    std::thread::scope(|scope| {
        let (engine, project) = (&app.engine, film.project);
        let close = move || engine.request(Request::new(Command::CloseProject { project }));
        let closing = scope.spawn(close);
        until("told", || cloud.is_told_to_stop());
        release.send(()).unwrap();
        closing.join().unwrap().unwrap();
    });

    let job = app.open(&bundle).job();
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(cloud.cancelled(), Vec::<String>::new());
}

#[test]
fn a_job_limit_is_set_reported_and_refused_out_of_range() {
    let app = App::new(&Cloud::new());
    let provider = ProviderId("cloud".to_owned());
    let set = |provider: &str, max| {
        app.engine
            .request(Request::new(Command::SetProviderJobLimit {
                provider: ProviderId(provider.to_owned()),
                max,
            }))
    };
    let limit = || match app.send(Command::ListProviders) {
        Reply::Providers { providers } => {
            let mut found = providers.into_iter().filter(|p| p.provider == provider);
            found.next().unwrap().job_limit
        }
        other => panic!("expected Providers, got {other:?}"),
    };
    let default = JobLimit {
        max: 2,
        chosen: false,
    };
    assert_eq!(limit(), Some(default));
    let events = app.engine.subscribe_engine();

    let reply = set("cloud", Some(64)).unwrap();

    let chosen = JobLimit {
        max: 64,
        chosen: true,
    };
    assert_eq!(limit(), Some(chosen));
    let Reply::ProviderUpdated { status } = reply else {
        panic!("expected ProviderUpdated, got {reply:?}");
    };
    assert_eq!(status.job_limit, Some(chosen));
    let event = events.recv_timeout(Duration::from_secs(20)).unwrap();
    assert_eq!(event, EngineEvent::ProviderUpdated { status });
    for (provider, max) in [("cloud", 0), ("cloud", 65), ("nobody", 1)] {
        let refused = set(provider, Some(max));
        assert!(
            matches!(refused, Err(Error::InvalidArgument { .. })),
            "{refused:?}"
        );
    }
    assert_eq!(limit(), Some(chosen));
    set("cloud", None).unwrap();
    assert_eq!(limit(), Some(default));
}

/// Ticket #245: `fixtures/m4_project` is a project and the cache beside it, as
/// M4's engine left them: a Take of a first Run, and then, for a new seed, a
/// second Run's Job that its Provider still had.
#[test]
fn a_project_of_m4_opens_goes_on_with_its_job_and_pays_for_nothing_again() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/m4_project");
    let (dir, cache) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let bundle = dir.path().join("Pilot.studio");
    copy_folder(&fixture.join("Pilot.studio"), &bundle);
    copy_folder(&fixture.join("cache"), cache.path());
    let cloud = Cloud::new();
    cloud.now(Standing::Done);
    let app = App::with_cache(&cloud, cache);

    let film = app.open(&bundle);
    let resumed = app.hear_state(JobState::Succeeded);

    assert_eq!(resumed.job, Some(JobId("job-2".to_owned())));
    let (jobs, _) = film.jobs();
    let states: Vec<_> = jobs.iter().map(|job| (job.owner, job.state)).collect();
    let made = (Some(film.shot.into()), JobState::Succeeded);
    assert_eq!(states, [made, made]);
    assert_eq!(film.takes().len(), 1);

    let run = film.run();
    assert_eq!(app.outcome_of(run), RunOutcome::Succeeded);
    assert_eq!(film.takes().len(), 2, "what the Job made is a hit");

    // A new Shot's Node has the seed that the first Run was for.
    let again = Film {
        shot: app.create_shot(film.project, "film"),
        ..film
    };
    let run = again.run();
    assert_eq!(app.outcome_of(run), RunOutcome::Succeeded);
    assert_eq!(again.takes().len(), 1);
    assert_eq!(cloud.submissions(), 0);
}
