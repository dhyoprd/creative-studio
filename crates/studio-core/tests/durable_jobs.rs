//! Ticket #109: Jobs outlive the engine that submitted them. A fake cloud
//! Provider keeps its Jobs on the test's side, as a real one keeps them on
//! its servers, while engines over one project come and go. A crash is a copy
//! of the project's folder taken at that moment, opened by another engine.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use studio_core::api::{Command, Event, NodeOutcome, Reply, Request, RunOutcome};
use studio_core::{
    CancelOutcome, Capability, CostClass, EditRate, EndpointDescriptor, EndpointId, Engine,
    ExecCtx, FailureKind, Format, FrameRequest, FrameStream, JobFailure, JobHandle, JobId, JobNode,
    JobOutput, JobRecord, JobRequest, JobState, JobStatus, JobWorkspace, MediaError, MediaReader,
    MediaSpec, ModelId, NodeRegistry, NodeTypeDescriptor, NodeTypeId, NodeVersion, PortDecl,
    PortType, ProjectId, Provider, ProviderError, ProviderFuture, ProviderId, ProviderRegistry,
    Rational, Revision, RunId, Services, ShotId, Spend, Take, Values, VideoSpec,
};
use tempfile::TempDir;

const ENDPOINT: &str = "cloud/text-to-video";
const EST_COST_USD: f32 = 0.5;

/// How the cloud answers a submission.
enum Answer {
    Fails(FailureKind),
    /// The request went out and nothing came back.
    Lost,
    /// No answer comes for as long as the test runs.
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
    /// The cloud has never heard of the Job.
    Forgotten,
}

type Hook = Box<dyn FnOnce() + Send>;

/// The Provider's side, which no engine's end touches.
struct Cloud {
    local: bool,
    can_resume: bool,
    submissions: AtomicUsize,
    polls: AtomicUsize,
    cancels: AtomicUsize,
    /// How the next submissions are answered. The rest are taken.
    answers: Mutex<VecDeque<Answer>>,
    standing: Mutex<Standing>,
    /// Called once a request has arrived and before it is answered.
    received: Mutex<Option<Hook>>,
}

impl Cloud {
    fn new() -> Arc<Cloud> {
        Cloud::of_kind(false, true)
    }

    fn of_kind(local: bool, can_resume: bool) -> Arc<Cloud> {
        Arc::new(Cloud {
            local,
            can_resume,
            submissions: AtomicUsize::new(0),
            polls: AtomicUsize::new(0),
            cancels: AtomicUsize::new(0),
            answers: Mutex::default(),
            standing: Mutex::new(Standing::Running),
            received: Mutex::default(),
        })
    }

    fn now(&self, standing: Standing) {
        *self.standing.lock().unwrap() = standing;
    }

    fn answer(&self, answers: impl IntoIterator<Item = Answer>) {
        self.answers.lock().unwrap().extend(answers);
    }

    fn submissions(&self) -> usize {
        self.submissions.load(Ordering::SeqCst)
    }
}

struct Adapter(Arc<Cloud>);

impl Provider for Adapter {
    fn id(&self) -> ProviderId {
        ProviderId("cloud".to_owned())
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        vec![EndpointDescriptor {
            id: EndpointId(ENDPOINT.to_owned()),
            provider: self.id(),
            model: ModelId("cloud".to_owned()),
            model_hash: "cloud-1".to_owned(),
            capabilities: vec![Capability::TextToVideo],
            local: self.0.local,
            est_cost_usd: EST_COST_USD,
            quality: 0.5,
        }]
    }

    fn can_resume(&self) -> bool {
        self.0.can_resume
    }

    fn submit<'a>(
        &'a self,
        _: &'a EndpointDescriptor,
        _: &'a JobRequest,
        _: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobHandle, ProviderError>> {
        Box::pin(async move {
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
                Some(Answer::Lost) => Err(ProviderError::Unanswered {
                    reason: "the connection broke".to_owned(),
                }),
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
            let standing = self.0.standing.lock().unwrap().clone();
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
                Standing::Forgotten => Err(ProviderError::UnknownJob {
                    job: job.id.clone(),
                }),
            }
        })
    }

    fn cancel<'a>(
        &'a self,
        _: &'a JobHandle,
    ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>> {
        self.0.cancels.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(CancelOutcome::NotHonoured) })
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
            prompt: "a lighthouse".to_owned(),
            duration: Rational::whole(1),
            frame_size: Format::new(2, 2).unwrap(),
            rate: EditRate::new(24, 1).unwrap(),
            seed: ctx.node.seed,
        })
    };
    let mut registry = NodeRegistry::default();
    for (id, ty) in [("film", PortType::Video), ("still", PortType::Image)] {
        let descriptor = NodeTypeDescriptor {
            id: NodeTypeId::new(id),
            version: NodeVersion::Native(1),
            inputs: Vec::new(),
            outputs: vec![PortDecl::new("made", ty)],
            params: BTreeMap::new(),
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
        let engine = Engine::new(Services {
            node_types: Arc::new(node_types()),
            providers: Arc::new(ProviderRegistry::new(vec![Arc::new(Adapter(
                cloud.clone(),
            ))])),
            media_reader: Arc::new(AnyVideo),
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
            shot,
            node_type: NodeTypeId::new(node_type),
            params: BTreeMap::new(),
        });
        let Reply::NodeAdded { node, .. } = added else {
            panic!("expected NodeAdded, got {added:?}");
        };
        self.send(Command::SetOutputNode {
            project,
            shot,
            node,
            output: true,
        });
        // Unpinned, Routing chooses local Endpoints only.
        self.send(Command::PinEndpoint {
            project,
            shot,
            node,
            endpoint: Some(EndpointId(ENDPOINT.to_owned())),
        });
        Film {
            app: self,
            project,
            shot,
            bundle,
        }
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
        let mut seen = Vec::new();
        while !seen.last().is_some_and(&wanted) {
            let event = self.events.recv_timeout(Duration::from_secs(20));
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
            shot: self.shot,
            targets: None,
        });
        match started {
            Reply::RunStarted { run } => run,
            other => panic!("expected RunStarted, got {other:?}"),
        }
    }

    fn close(&self) {
        self.app.send(Command::CloseProject {
            project: self.project,
        });
    }

    fn jobs(&self) -> (Vec<JobRecord>, Spend) {
        let project = self.project;
        match self.app.send(Command::ListJobs { project }) {
            Reply::Jobs { jobs, spend } => (jobs, spend),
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
            shot: self.shot,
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
    assert_eq!((spend.actual_usd, spend.estimated_usd), (0.0, EST_COST_USD));
    assert_eq!(cloud.submissions(), 1, "nothing is sent again by itself");
    // Only the user's own Run pays again, and the old Job stays unknown.
    cloud.now(Standing::Done);
    reopened.run();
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
    assert_eq!(job.shot, Some(film.shot), "though the Shot is gone");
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
