//! Ticket #109: a Job survives the engine that submitted it. The same checks
//! run in process and over JSON-RPC, where the engine that stops is the real
//! `studio-app --headless`, killed without warning. What a crash leaves at
//! each point of a submission is checked in `studio-core`'s own tests, with a
//! Provider that can stop there.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::TestRoot;
use common::headless::Headless;
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Event, NodeOutcome, Reply, Request, RunOutcome};
use studio_core::{
    Asset, EditRate, Estimate, Format, JobRecord, JobState, MediaKind, NodeId, NodeTypeId,
    ParamValue, PortRef, ProjectId, Rational, ShotId, Spend, Take, Usd,
};
use studio_ml::test_provider::{ENDPOINT, EST_COST_USD, LOSE_ANSWER_MARKER};

/// Longer than any test waits, so a Job is still queued when its engine
/// stops.
const FOREVER: Duration = Duration::from_secs(600);

/// What compile estimates each Job to cost.
fn est_cost() -> Estimate {
    Estimate::exactly(Usd::from_f32(EST_COST_USD))
}

fn send(studio: &mut dyn Studio, command: Command) -> Reply {
    studio.request(Request::new(command)).unwrap()
}

/// A project whose one Shot has a prompt feeding a generation Output Node.
struct Film {
    project: ProjectId,
    bundle: PathBuf,
    shot: ShotId,
    /// The Node with the Job.
    made: NodeId,
}

impl Film {
    /// A Film whose prompt feeds a half-second Text-to-video Node.
    fn new(studio: &mut dyn Studio, bundles: &Path, prompt: &str) -> Film {
        let half_second = ParamValue::Rational(Rational::new(1, 2).unwrap());
        let params = BTreeMap::from([("duration".to_owned(), half_second)]);
        Film::making("text_to_video", params, studio, bundles, prompt)
    }

    /// A Film whose prompt feeds a Node of `node_type`.
    fn making(
        node_type: &str,
        params: BTreeMap<String, ParamValue>,
        studio: &mut dyn Studio,
        bundles: &Path,
        prompt: &str,
    ) -> Film {
        let created = send(
            studio,
            Command::CreateProject {
                path: bundles.to_owned(),
                name: "Lighthouse".to_owned(),
                script: String::new(),
                edit_rate: EditRate::new(24, 1).unwrap(),
                primary_format: Format::new(128, 96).unwrap(),
            },
        );
        let Reply::Opened {
            project, bundle, ..
        } = created
        else {
            panic!("expected Opened, got {created:?}");
        };
        studio.watch(project);
        let created = send(
            studio,
            Command::CreateShot {
                project,
                name: "Lighthouse".to_owned(),
                scene: None,
                index: None,
            },
        );
        let Reply::ShotCreated { shot, .. } = created else {
            panic!("expected ShotCreated, got {created:?}");
        };
        let mut add = |node_type: &str, params| {
            let added = send(
                studio,
                Command::AddNode {
                    project,
                    shot,
                    node_type: NodeTypeId::new(node_type),
                    params,
                },
            );
            let Reply::NodeAdded { node, .. } = added else {
                panic!("expected NodeAdded, got {added:?}");
            };
            node
        };
        let text = ParamValue::Text(prompt.to_owned());
        let prompt = add("prompt", BTreeMap::from([("text".to_owned(), text)]));
        let made = add(node_type, params);
        send(
            studio,
            Command::Connect {
                project,
                shot,
                from: PortRef::new(prompt, "text"),
                to: PortRef::new(made, "prompt"),
            },
        );
        send(
            studio,
            Command::SetOutputNode {
                project,
                shot,
                node: made,
                output: true,
            },
        );
        Film {
            project,
            bundle,
            shot,
            made,
        }
    }

    /// The same project, opened by another engine.
    fn reopen(self, studio: &mut dyn Studio) -> Film {
        let opened = send(
            studio,
            Command::OpenProject {
                path: self.bundle.clone(),
            },
        );
        let Reply::Opened { project, .. } = opened else {
            panic!("expected Opened, got {opened:?}");
        };
        studio.watch(project);
        Film { project, ..self }
    }

    fn run(&self, studio: &mut dyn Studio) {
        send(
            studio,
            Command::Run {
                project: self.project,
                shot: self.shot,
                targets: None,
                acceptance: None,
            },
        );
    }

    fn jobs(&self, studio: &mut dyn Studio) -> (Vec<JobRecord>, Spend) {
        let project = self.project;
        match send(studio, Command::ListJobs { project }) {
            Reply::Jobs { jobs, spend } => (jobs, spend),
            other => panic!("expected Jobs, got {other:?}"),
        }
    }

    fn takes(&self, studio: &mut dyn Studio) -> Vec<Take> {
        let listed = send(
            studio,
            Command::ListTakes {
                project: self.project,
                shot: self.shot,
            },
        );
        match listed {
            Reply::Takes { takes, .. } => takes,
            other => panic!("expected Takes, got {other:?}"),
        }
    }
}

/// Every event up to the first that is `last`.
fn until(studio: &mut dyn Studio, last: fn(&Event) -> bool) -> Vec<Event> {
    let mut seen = Vec::new();
    while !seen.last().is_some_and(last) {
        seen.push(studio.next_event());
    }
    seen
}

fn is_finished(event: &Event) -> bool {
    matches!(event, Event::RunFinished { .. })
}

/// Starts a Run whose Job, for a video, stays queued.
fn queue_a_job(studio: &mut dyn Studio, bundles: &Path) -> Film {
    let film = Film::new(studio, bundles, "A lighthouse at dusk");
    queue_the_job_of(film, studio)
}

/// Starts a Run whose Job, for a still, stays queued.
fn queue_a_still(studio: &mut dyn Studio, bundles: &Path) -> Film {
    let prompt = "A lighthouse at dusk";
    let film = Film::making("text_to_image", BTreeMap::new(), studio, bundles, prompt);
    queue_the_job_of(film, studio)
}

fn queue_the_job_of(film: Film, studio: &mut dyn Studio) -> Film {
    film.run(studio);
    until(studio, |event| matches!(event, Event::JobSubmitted { .. }));
    assert_eq!(film.jobs(studio).0[0].state, JobState::Submitted);
    film
}

/// Opens the project of `film` with an engine that has just started.
/// The Job's media is of `kind`.
fn the_job_is_picked_up_and_paid_for_once(studio: &mut dyn Studio, film: Film, kind: MediaKind) {
    let film = film.reopen(studio);

    let deadline = Instant::now() + Duration::from_secs(60);
    let job = loop {
        let (jobs, spend) = film.jobs(studio);
        let [job] = &jobs[..] else {
            panic!("expected one Job, got {jobs:#?}");
        };
        assert_eq!(
            (spend.actual_usd, spend.estimated),
            (Usd::ZERO, est_cost()),
            "the test Provider reports no cost, so the estimate stands"
        );
        if job.state != JobState::Submitted {
            break job.clone();
        }
        assert!(Instant::now() < deadline, "never picked up: {job:#?}");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(job.state, JobState::Succeeded, "{job:#?}");
    assert_eq!(film.takes(studio), [], "no Run was there to yield a Take");

    film.run(studio);
    let events = until(studio, is_finished);

    let from_cache = |event: &Event| {
        matches!(event, Event::NodeFinished { node, outcome: NodeOutcome::DiskHit, .. }
            if *node == film.made)
    };
    assert!(events.iter().any(from_cache), "{events:#?}");
    assert_eq!(film.takes(studio).len(), 1);
    let project = film.project;
    let Reply::Snapshot { snapshot } = send(studio, Command::Snapshot { project }) else {
        panic!("expected Snapshot");
    };
    let kinds: Vec<_> = snapshot.project.assets.iter().map(Asset::kind).collect();
    assert_eq!(kinds, [kind], "the Take's media");
    assert_eq!(film.jobs(studio).0, [job], "one submission in total");
}

#[test]
fn a_queued_job_survives_a_restart_in_process() {
    let root = TestRoot::with_config(|config| config.providers.test_provider.latency = FOREVER);
    let film = queue_a_job(&mut InProcess::new(&root.engine), root.bundles());

    let root = root.restart();

    the_job_is_picked_up_and_paid_for_once(
        &mut InProcess::new(&root.engine),
        film,
        MediaKind::Video,
    );
}

#[test]
fn a_queued_still_survives_a_restart() {
    let root = TestRoot::with_config(|config| config.providers.test_provider.latency = FOREVER);
    let film = queue_a_still(&mut InProcess::new(&root.engine), root.bundles());

    let root = root.restart();

    let studio = &mut InProcess::new(&root.engine);
    the_job_is_picked_up_and_paid_for_once(studio, film, MediaKind::Image);
}

#[test]
fn a_queued_job_survives_the_engine_being_killed() {
    let latency = FOREVER.as_millis().to_string();
    let engine = Headless::start_with(
        tempfile::tempdir().unwrap(),
        &["--test-provider-latency-ms", &latency],
    );
    let film = queue_a_job(&mut engine.client(), &engine.bundles());

    let engine = Headless::start_in(engine.stop());

    the_job_is_picked_up_and_paid_for_once(&mut engine.client(), film, MediaKind::Video);
}

/// What the events said of the only Job, in order.
fn updates(events: &[Event]) -> Vec<&JobRecord> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::JobUpdated { job, .. } => Some(&**job),
            _ => None,
        })
        .collect()
}

fn the_ledger_follows_a_job(studio: &mut dyn Studio, bundles: &Path) {
    let film = Film::new(studio, bundles, "A lighthouse at dusk");

    film.run(studio);
    let events = until(studio, is_finished);

    let updates = updates(&events);
    let states: Vec<_> = updates.iter().map(|job| job.state).collect();
    assert_eq!(
        states,
        [
            JobState::Submitting,
            JobState::Submitted,
            JobState::Succeeded
        ]
    );
    let position = |wanted: &dyn Fn(&Event) -> bool| events.iter().position(wanted);
    let stored = position(
        &|event| matches!(event, Event::JobUpdated { job, .. } if job.state == JobState::Submitted),
    );
    let heard = position(&|event| matches!(event, Event::JobSubmitted { .. }));
    assert!(stored < heard, "{events:#?}");
    let (jobs, _) = film.jobs(studio);
    let job = updates[2];
    assert_eq!(jobs, std::slice::from_ref(job));
    assert_eq!((job.shot, job.node), (Some(film.shot), Some(film.made)));
    assert_eq!((&*job.endpoint.0, &*job.ran_on.0), (ENDPOINT, ENDPOINT));
    assert_eq!(job.est_cost, est_cost());
    assert_eq!(job.actual_cost_usd, None);
    assert!(job.job.is_some());
    assert!(Some(job.created_at) <= job.submitted_at && job.submitted_at <= job.finished_at);
}

fn a_lost_answer_leaves_an_unknown_job(studio: &mut dyn Studio, bundles: &Path) {
    let prompt = format!("A lighthouse {LOSE_ANSWER_MARKER}");
    let film = Film::new(studio, bundles, &prompt);

    film.run(studio);
    let events = until(studio, is_finished);

    let Some(Event::RunFinished { outcome, .. }) = events.last() else {
        unreachable!();
    };
    assert!(matches!(outcome, RunOutcome::Failed { .. }), "{outcome:?}");
    let states: Vec<_> = updates(&events).iter().map(|job| job.state).collect();
    assert_eq!(states, [JobState::Submitting, JobState::Unknown]);
    let (jobs, spend) = film.jobs(studio);
    assert_eq!(jobs.len(), 1, "it is not sent again by itself");
    let why = jobs[0].error.as_ref().expect("a reason");
    assert!(why.reason.contains(LOSE_ANSWER_MARKER), "{why}");
    assert_eq!(spend.estimated, est_cost(), "it may have been billed");
}

fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::new();
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let engine = Headless::start();
    check(&mut engine.client(), &engine.bundles());
}

#[test]
fn the_ledger_follows_a_job_in_process() {
    in_process(the_ledger_follows_a_job);
}

#[test]
fn the_ledger_follows_a_job_over_json_rpc() {
    over_json_rpc(the_ledger_follows_a_job);
}

#[test]
fn a_lost_answer_leaves_an_unknown_job_in_process() {
    in_process(a_lost_answer_leaves_an_unknown_job);
}

#[test]
fn a_lost_answer_leaves_an_unknown_job_over_json_rpc() {
    over_json_rpc(a_lost_answer_leaves_an_unknown_job);
}
