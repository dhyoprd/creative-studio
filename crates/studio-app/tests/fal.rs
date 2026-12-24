//! Ticket #119: stills made on fal. A Shot pinned to fal's Endpoint yields a
//! Take, which is free from then on, in process and over JSON-RPC against the
//! real `studio-app --headless`; and what the adapter promises beyond the
//! `Provider` contract about money, keys and files. A server on this machine
//! stands in for fal.

mod common;

use std::collections::BTreeMap;
use std::path::Path;

use common::TestRoot;
use common::fal::{ENDPOINT, PROMPT, SIDE, fal, fal_with, still};
use common::headless::Headless;
use common::jobs::{Workspace, outputs, submit_and_finish};
use common::secrecy::{KEY, leaks, set};
use common::studio::{InProcess, Studio};
use serde_json::json;
use studio_core::api::{Command, Event, Reply, Request, RunOutcome};
use studio_core::{
    BlobHash, CancelOutcome, CompileError, EditRate, EndpointDescriptor, EndpointId, Error,
    FailureKind, Format, JobHandle, JobId, JobPhase, JobRecord, JobState, JobStatus, MediaKind,
    NodeId, NodeTypeId, ParamValue, PortRef, ProjectId, Provider, ProviderError, ProviderId,
    RejectionReason, RunNeed, ShotId, Usd,
};
use studio_ml::loopback::Reply as Answer;
use studio_ml::loopback::{Asked, Body, Exchange, Fault, Loopback, Received, Recording, Source};

/// In the URL of a submission, and of no other request.
const SUBMISSION: &str = "/z-image/turbo";
/// In the URL of an output, and of no other request.
const FILES: &str = "fal.media";

fn made() -> Loopback {
    Loopback::replay([Recording::load("fal/still_made")])
}

/// The bytes of the still in `fal/still_made`.
fn the_still() -> Vec<u8> {
    let exchanges = Recording::load("fal/still_made").exchanges;
    let file = exchanges
        .iter()
        .find(|exchange| exchange.request.url.contains(FILES))
        .and_then(|exchange| exchange.response.body.as_ref());
    file.expect("the still was fetched").bytes()
}

/// What fal says it billed for the still of the recording `name`, in
/// megapixels, if it says so.
fn units_billed(name: &str) -> Option<f64> {
    let exchanges = Recording::load(name).exchanges;
    let mut headers = exchanges.iter().flat_map(|e| &e.response.headers);
    let units = headers.find(|(name, _)| name.eq_ignore_ascii_case("x-fal-billable-units"))?;
    Some(units.1.parse().unwrap())
}

fn submissions(vendor: &Loopback) -> usize {
    let posted = |request: &&Received| request.method == "POST";
    vendor.requests().iter().filter(posted).count()
}

/// A project whose one Shot has a prompt feeding a Text-to-image Output Node
/// pinned to fal, driven through the API.
struct Film<'a> {
    studio: &'a mut dyn Studio,
    project: ProjectId,
    shot: ShotId,
}

impl<'a> Film<'a> {
    fn new(studio: &'a mut dyn Studio, bundles: &Path) -> Film<'a> {
        let created = studio.request(Request::new(Command::CreateProject {
            path: bundles.to_owned(),
            name: "Lighthouse".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(SIDE, SIDE).unwrap(),
        }));
        let Ok(Reply::Opened { project, .. }) = created else {
            panic!("expected Opened, got {created:?}");
        };
        studio.watch(project);
        let mut film = Film {
            studio,
            project,
            shot: ShotId(0),
        };
        let created = film.send(Command::CreateShot {
            project,
            name: "Lighthouse".to_owned(),
            scene: None,
            index: None,
        });
        let Reply::ShotCreated { shot, .. } = created else {
            panic!("expected ShotCreated, got {created:?}");
        };
        film.shot = shot;
        let text = ParamValue::Text(PROMPT.to_owned());
        let prompt = film.add("prompt", BTreeMap::from([("text".to_owned(), text)]));
        let node = film.add("text_to_image", BTreeMap::new());
        for command in [
            Command::Connect {
                project,
                shot,
                from: PortRef::new(prompt, "text"),
                to: PortRef::new(node, "prompt"),
            },
            Command::PinEndpoint {
                project,
                shot,
                node,
                endpoint: Some(EndpointId(ENDPOINT.to_owned())),
            },
            Command::SetOutputNode {
                project,
                shot,
                node,
                output: true,
            },
        ] {
            film.send(command);
        }
        film
    }

    fn send(&mut self, command: Command) -> Reply {
        self.studio.request(Request::new(command)).unwrap()
    }

    fn add(&mut self, node_type: &str, params: BTreeMap<String, ParamValue>) -> NodeId {
        let added = self.send(Command::AddNode {
            project: self.project,
            shot: self.shot,
            node_type: NodeTypeId::new(node_type),
            params,
        });
        match added {
            Reply::NodeAdded { node, .. } => node,
            other => panic!("expected NodeAdded, got {other:?}"),
        }
    }

    /// Runs the Shot, and returns how that ended.
    fn run(&mut self) -> RunOutcome {
        self.send(Command::Run {
            project: self.project,
            shot: self.shot,
            targets: None,
            acceptance: None,
        });
        loop {
            if let Event::RunFinished { outcome, .. } = self.studio.next_event() {
                return outcome;
            }
        }
    }

    /// Runs the Shot, which must fail, and returns every word about it.
    fn run_in_vain(&mut self) -> String {
        match self.run() {
            outcome @ RunOutcome::Failed { .. } => format!("{outcome:?}"),
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    fn jobs(&mut self) -> Vec<JobRecord> {
        let project = self.project;
        match self.send(Command::ListJobs { project }) {
            Reply::Jobs { jobs, .. } => jobs,
            other => panic!("expected Jobs, got {other:?}"),
        }
    }

    /// The kind and content of every Asset.
    fn media(&mut self) -> Vec<(MediaKind, BlobHash)> {
        let project = self.project;
        match self.send(Command::Snapshot { project }) {
            Reply::Snapshot { snapshot } => {
                let assets = snapshot.project.assets.iter();
                assets.map(|asset| (asset.kind(), asset.blob)).collect()
            }
            other => panic!("expected Snapshot, got {other:?}"),
        }
    }

    fn takes(&mut self) -> usize {
        let (project, shot) = (self.project, self.shot);
        match self.send(Command::ListTakes { project, shot }) {
            Reply::Takes { takes, .. } => takes.len(),
            other => panic!("expected Takes, got {other:?}"),
        }
    }
}

type Check = fn(&mut dyn Studio, &Path, &Loopback);

/// Runs `check` on an engine in this process that takes `vendor` for fal.
fn in_process(vendor: Loopback, check: Check) {
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(vendor.port()));
    check(&mut InProcess::new(&root.engine), root.bundles(), &vendor);
}

/// The same with the real headless engine.
fn over_json_rpc(vendor: Loopback, check: Check) {
    let port = vendor.port().to_string();
    let flags = ["--test-loopback-port", &port];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles(), &vendor);
}

fn a_still_becomes_a_take_and_is_paid_for_once(
    studio: &mut dyn Studio,
    bundles: &Path,
    vendor: &Loopback,
) {
    studio.request(Request::new(set("fal", KEY))).unwrap();
    let mut film = Film::new(studio, bundles);

    assert_eq!(film.run(), RunOutcome::Succeeded);

    let still = (MediaKind::Image, BlobHash::of(&the_still()));
    assert_eq!(film.media(), [still], "byte for byte");
    let [job] = &film.jobs()[..] else {
        panic!("expected one Job");
    };
    assert_eq!(job.state, JobState::Succeeded);
    assert_eq!(job.ran_on.0, ENDPOINT);
    // 256 by 256 pixels, at $0.005 for a million, and what fal says it
    // billed, at the same price.
    assert_eq!(job.est_cost.usd, "0.00032768".parse::<Usd>().unwrap());
    let billed = units_billed("fal/still_made");
    let billed = billed.map(|units| Usd::from_nanos((units * 5e6).round() as u64));
    assert_eq!(job.actual_cost_usd, billed);
    let seen = vendor.requests();
    assert_eq!(submissions(vendor), 1);
    for request in &seen {
        let to_fal = request.url.host_str() == Some("queue.fal.run");
        let key = request.header("authorization");
        assert_eq!(key, to_fal.then_some(&*format!("Key {KEY}")), "{request:?}");
    }

    assert_eq!(film.run(), RunOutcome::Succeeded);

    assert_eq!(film.takes(), 1, "it is the same Take");
    assert_eq!(film.media(), [still]);
    assert_eq!(vendor.requests().len(), seen.len(), "fal heard nothing");
}

#[test]
fn a_still_becomes_a_take_and_is_paid_for_once_in_process() {
    in_process(made(), a_still_becomes_a_take_and_is_paid_for_once);
}

#[test]
fn a_still_becomes_a_take_and_is_paid_for_once_over_json_rpc() {
    over_json_rpc(made(), a_still_becomes_a_take_and_is_paid_for_once);
}

fn without_a_key_nothing_is_sent(studio: &mut dyn Studio, bundles: &Path, vendor: &Loopback) {
    let mut film = Film::new(studio, bundles);

    let refused = film.studio.request(Request::new(Command::Run {
        project: film.project,
        shot: film.shot,
        targets: None,
        acceptance: None,
    }));

    let Err(Error::GraphInvalid { errors, .. }) = refused else {
        panic!("expected to hear of the key, got {refused:?}");
    };
    let provider = ProviderId("fal".to_owned());
    assert!(
        matches!(&errors[..], [CompileError::PinRuledOut { endpoint, reason, .. }]
            if endpoint.0 == ENDPOINT && *reason == RejectionReason::KeyMissing { provider }),
        "{errors:?}"
    );
    assert!(vendor.requests().is_empty());
    assert_eq!(film.jobs(), []);
}

#[test]
fn without_a_key_nothing_is_sent_in_process() {
    in_process(made(), without_a_key_nothing_is_sent);
}

#[test]
fn without_a_key_nothing_is_sent_over_json_rpc() {
    over_json_rpc(made(), without_a_key_nothing_is_sent);
}

/// Whatever fal says or doesn't say to a submission that may have reached
/// its queue, there is no second one.
#[test]
fn a_dropped_answer_to_a_submission_never_causes_a_second() {
    for fault in [
        Fault::Drop,
        Fault::Truncate(20),
        Fault::status(500, []),
        Fault::status(503, []),
        Fault::status(504, []),
        Fault::status(200, []),
        Fault::redirect("https://queue.fal.run/elsewhere"),
    ] {
        let vendor = made();
        vendor.script(SUBMISSION, [fault.clone()]);
        in_process(vendor, |studio, bundles, vendor| {
            studio.request(Request::new(set("fal", KEY))).unwrap();
            let mut film = Film::new(studio, bundles);

            film.run_in_vain();

            let [job] = &film.jobs()[..] else {
                panic!("expected one Job");
            };
            assert_eq!(job.state, JobState::Unknown);
            let again = film.studio.request(Request::new(Command::Run {
                project: film.project,
                shot: film.shot,
                targets: None,
                acceptance: None,
            }));
            let Err(Error::AcceptanceRequired { needs, .. }) = again else {
                panic!("expected to be asked, got {again:?}");
            };
            assert!(
                matches!(needs[..], [RunNeed::RepeatUnknownJob { job: id, .. }] if id == job.id)
            );
            assert_eq!(vendor.requests().len(), 1);
        });
    }
}

/// fal has the Job for sure, or for sure doesn't.
#[test]
fn a_submission_fal_did_not_take_is_sent_again() {
    let vendor = made();
    vendor.script(SUBMISSION, vec![Fault::status(429, []); 4]);
    in_process(vendor, |studio, bundles, vendor| {
        studio.request(Request::new(set("fal", KEY))).unwrap();
        let mut film = Film::new(studio, bundles);

        assert_eq!(film.run(), RunOutcome::Succeeded);

        assert_eq!(submissions(vendor), 5);
        assert_eq!(film.jobs().len(), 1);
    });
}

#[test]
fn an_output_that_is_no_picture_fails_the_job() {
    let mut recording = Recording::load("fal/still_made");
    for exchange in &mut recording.exchanges {
        if exchange.request.url.contains(FILES) {
            exchange.response.body = Some(Body::Text("Not a picture.".to_owned()));
        }
    }
    let vendor = Loopback::replay([recording]);
    in_process(vendor, |studio, bundles, _| {
        studio.request(Request::new(set("fal", KEY))).unwrap();
        let mut film = Film::new(studio, bundles);

        let why = film.run_in_vain();

        assert!(why.contains("cannot ingest the Job's output"), "{why}");
        assert_eq!(film.jobs()[0].state, JobState::Failed);
        assert_eq!((film.takes(), film.media()), (0, Vec::new()));
    });
}

fn endpoint(provider: &dyn Provider) -> EndpointDescriptor {
    let mut endpoints = provider.endpoints().into_iter();
    endpoints
        .find(|endpoint| endpoint.id.0 == ENDPOINT)
        .unwrap()
}

/// Submits the still of `fal/still_made`, and polls it until it is over or a
/// poll fails.
async fn make(vendor: &Loopback, workspace: &Workspace) -> Result<JobStatus, ProviderError> {
    let provider = fal(vendor.port());
    let job = provider
        .submit(
            &endpoint(&*provider),
            &still(PROMPT, 0),
            &workspace.workspace,
        )
        .await
        .expect("submit");
    loop {
        let status = provider.poll(&job, &workspace.workspace).await?;
        if status.is_terminal() {
            return Ok(status);
        }
    }
}

#[tokio::test]
async fn an_output_is_kept_byte_for_byte_and_fetched_once() {
    let vendor = made();
    let provider = fal(vendor.port());
    let workspace = Workspace::new();

    let (job, statuses) = submit_and_finish(
        &*provider,
        &endpoint(&*provider),
        &still(PROMPT, 0),
        &workspace,
    )
    .await;
    let again = provider.poll(&job, &workspace.workspace).await.unwrap();

    assert_eq!(Some(&again), statuses.last());
    let files = outputs(&statuses);
    assert_eq!(files.len(), 1);
    assert_eq!(std::fs::read(&files[0]).unwrap(), the_still());
    let fetched = |request: &&Received| request.url.as_str().contains(FILES);
    assert_eq!(vendor.requests().iter().filter(fetched).count(), 1);
    let phases = workspace.reported.phases();
    assert_eq!(phases.last(), Some(&JobPhase::Saving), "{phases:?}");
}

/// A Job that is paid for isn't given up because its file was slow to come.
#[tokio::test]
async fn an_output_that_breaks_off_is_asked_for_again() {
    for fault in [Fault::Truncate(10), Fault::status(500, [])] {
        let vendor = made();
        vendor.script(FILES, [fault.clone()]);
        let workspace = Workspace::new();

        let broken = make(&vendor, &workspace).await.unwrap_err();

        assert_eq!(broken.kind(), Some(FailureKind::Unavailable), "{broken}");
        assert!(workspace.is_empty(), "nothing half-fetched is left");
    }
}

#[tokio::test]
async fn an_output_that_is_too_long_or_lies_elsewhere_fails_the_job() {
    let somewhere = "https://elsewhere.example/a.png";
    for (faults, kind) in [
        (vec![Fault::Endless], None),
        (vec![Fault::redirect("http://v3b.fal.media/a.png")], None),
        (vec![Fault::redirect(somewhere); 6], None),
        (vec![Fault::status(403, [])], None),
        (vec![Fault::status(404, [])], Some(FailureKind::Expired)),
    ] {
        let mut recording = Recording::load("fal/still_made");
        let file = recording
            .exchanges
            .iter()
            .find(|exchange| exchange.request.url.contains(FILES))
            .unwrap();
        let mut moved = file.clone();
        moved.request.url = somewhere.to_owned();
        if matches!(faults[0], Fault::Endless) {
            // So that it is soon too long.
            for exchange in &mut recording.exchanges {
                if exchange.request.url.contains(FILES) {
                    exchange.response.body = Some(Body::Text("x".repeat(1 << 20)));
                }
            }
        }
        recording.exchanges.push(moved);
        let vendor = Loopback::replay([recording]);
        for (at, fault) in faults.iter().enumerate() {
            let part = if at == 0 { FILES } else { "elsewhere" };
            vendor.script(part, [fault.clone()]);
        }
        let workspace = Workspace::new();

        let status = make(&vendor, &workspace).await.unwrap();

        let JobStatus::Failed(failure) = status else {
            panic!("expected a failure for {:?}, got {status:?}", faults[0]);
        };
        assert_eq!(failure.kind, kind, "{failure}");
        assert!(workspace.is_empty(), "nothing half-fetched is left");
    }
}

/// An exchange about the still's request, answered as fal documents it.
fn answered(method: &str, operation: &str, status: u16, body: serde_json::Value) -> Exchange {
    let id = "00000000-0000-4000-8000-000000000001";
    Exchange {
        request: Asked {
            method: method.to_owned(),
            url: format!("https://queue.fal.run/fal-ai/z-image/requests/{id}{operation}"),
            key_header: Some("authorization".to_owned()),
            headers: BTreeMap::new(),
            body: None,
        },
        response: Answer {
            status,
            headers: BTreeMap::new(),
            body: Some(Body::Json(body)),
        },
    }
}

/// fal with nothing but `exchanges`, and the handle they are about.
fn having(exchanges: Vec<Exchange>) -> (Loopback, JobHandle) {
    let vendor = Loopback::replay([Recording {
        source: Source::Documentation {
            pages: vec![
                "https://fal.ai/docs/api-reference/inference-api/queue/status".to_owned(),
                "https://fal.ai/docs/api-reference/inference-api/queue/cancel".to_owned(),
            ],
            read_on: "2026-12-23".to_owned(),
        },
        exchanges,
    }]);
    let id = JobId("00000000-0000-4000-8000-000000000001".to_owned());
    (vendor, JobHandle::new(id, json!({ "model": ENDPOINT })))
}

#[tokio::test]
async fn a_poll_says_how_the_request_stands() {
    let (vendor, job) = having(vec![
        answered("GET", "/status", 202, json!({ "status": "IN_QUEUE" })),
        answered("GET", "/status", 202, json!({ "status": "IN_PROGRESS" })),
    ]);
    let provider = fal(vendor.port());
    let workspace = Workspace::new();

    for _ in 0..2 {
        let status = provider.poll(&job, &workspace.workspace).await;
        assert_eq!(status, Ok(JobStatus::Running { progress: 0.0 }));
    }

    let phases = workspace.reported.phases();
    assert_eq!(phases, [JobPhase::Queued, JobPhase::Running]);
}

/// The adapter makes the URLs itself, so that a stored handle can't choose
/// them. They are the ones fal gives.
#[tokio::test]
async fn it_asks_where_fal_says_to_ask() {
    let recording = Recording::load("fal/still_made");
    let Some(Body::Json(submitted)) = recording.exchanges[0].response.body.clone() else {
        panic!("the submission comes first");
    };
    let vendor = Loopback::replay([recording]);
    let provider = fal(vendor.port());

    let (job, _) = submit_and_finish(
        &*provider,
        &endpoint(&*provider),
        &still(PROMPT, 0),
        &Workspace::new(),
    )
    .await;
    provider.cancel(&job).await.unwrap();

    let requests = vendor.requests();
    for (method, given) in [
        ("GET", "status_url"),
        ("GET", "response_url"),
        ("PUT", "cancel_url"),
    ] {
        let given = submitted[given].as_str().unwrap();
        let mut asked = requests.iter().filter(|request| request.method == method);
        assert!(
            asked.any(|request| request.url.as_str() == given),
            "{given}"
        );
    }
    // The Job is for this Model at its price, and no other.
    let no_fallback = requests[0].header("x-app-fal-disable-fallback");
    assert_eq!(no_fallback, Some("true"));
}

/// What fal billed for is reported however the Job ended, and by an instance
/// that never submitted it; what fal doesn't say isn't made up.
#[tokio::test]
async fn what_fal_billed_is_reported_and_nothing_else() {
    let over = || answered("GET", "/status", 200, json!({ "status": "COMPLETED" }));
    let refused = json!({ "detail": [{ "loc": ["body"], "msg": "No.", "type": "value_error" }] });
    let cancelled = json!({ "detail": "Stopped.", "error_type": "client_cancelled" });
    for (status, body) in [(422, refused), (499, cancelled)] {
        for (units, charges) in [
            (Some("2"), vec![0.01]),
            (Some("0"), vec![0.0]),
            (None, vec![]),
        ] {
            let mut result = answered("GET", "", status, body.clone());
            let header = units.map(|units| ("x-fal-billable-units".to_owned(), units.to_owned()));
            result.response.headers.extend(header);
            let (vendor, job) = having(vec![over(), result]);
            let workspace = Workspace::new();

            let ended = fal(vendor.port()).poll(&job, &workspace.workspace).await;

            assert!(ended.unwrap().is_terminal());
            assert_eq!(workspace.reported.charges(), charges, "{status}, {units:?}");
        }
    }
}

/// None of these says anything about the Job, which may still be running.
#[tokio::test]
async fn a_poll_that_fails_leaves_the_job_alone() {
    for (faults, kind) in [
        (vec![Fault::Drop; 3], Some(FailureKind::Unavailable)),
        (vec![Fault::status(500, [])], Some(FailureKind::Unavailable)),
        (vec![Fault::status(401, [])], Some(FailureKind::BadKey)),
        (vec![Fault::busy(60)], Some(FailureKind::Overloaded)),
        (vec![Fault::status(200, [])], None),
    ] {
        let waiting = json!({ "status": "IN_QUEUE" });
        let (vendor, job) = having(vec![answered("GET", "/status", 202, waiting)]);
        vendor.script("/status", faults);

        let polled = fal(vendor.port())
            .poll(&job, &Workspace::new().workspace)
            .await;

        let Err(ProviderError::Failed(failure)) = polled else {
            panic!("expected trouble, got {polled:?}");
        };
        assert_eq!(failure.kind, kind, "{failure}");
        assert_ne!(failure.kind, Some(FailureKind::Expired));
    }
}

/// A key that was revoked after the Job was made isn't the Job's failure.
#[tokio::test]
async fn a_finished_job_outlives_its_key() {
    let over = answered("GET", "/status", 200, json!({ "status": "COMPLETED" }));
    let rejected = json!({ "detail": "The key is revoked.", "type": "rejected_key" });
    for status in [401, 403] {
        let result = answered("GET", "", status, rejected.clone());
        let (vendor, job) = having(vec![over.clone(), result]);

        let polled = fal(vendor.port())
            .poll(&job, &Workspace::new().workspace)
            .await;

        let error = polled.expect_err("the poll fails, and the Job doesn't");
        assert_eq!(error.kind(), Some(FailureKind::BadKey), "{error}");
    }
}

/// fal answers so for another account's request too.
#[tokio::test]
async fn a_request_fal_does_not_know_is_an_unknown_job() {
    let not_found = json!({ "status": "NOT_FOUND" });
    let (vendor, job) = having(vec![
        answered("GET", "/status", 404, not_found.clone()),
        answered("PUT", "/cancel", 404, not_found),
    ]);
    let provider = fal(vendor.port());

    let polled = provider.poll(&job, &Workspace::new().workspace).await;
    let cancelled = provider.cancel(&job).await;

    assert!(matches!(polled, Err(ProviderError::UnknownJob { .. })));
    assert!(matches!(cancelled, Err(ProviderError::UnknownJob { .. })));
}

/// fal took note, which isn't to say that the Job stopped.
#[tokio::test]
async fn cancelling_a_running_job_is_not_honoured_until_polls_say_so() {
    let vendor = Loopback::replay([Recording::load("fal/still_cancelled_running")]);
    let provider = fal(vendor.port());
    let workspace = Workspace::new();
    let request = still("A lighthouse somebody gives up", 0);
    let job = provider
        .submit(&endpoint(&*provider), &request, &workspace.workspace)
        .await
        .unwrap();
    while !workspace.reported.phases().contains(&JobPhase::Running) {
        provider.poll(&job, &workspace.workspace).await.unwrap();
    }

    let cancelled = provider.cancel(&job).await;

    assert_eq!(cancelled, Ok(CancelOutcome::NotHonoured));
    loop {
        let status = provider.poll(&job, &workspace.workspace).await.unwrap();
        if status.is_terminal() {
            assert_eq!(status, JobStatus::Cancelled);
            break;
        }
    }
}

/// The key goes to fal's queue and nowhere else, whatever file the handle is
/// from.
#[tokio::test]
async fn a_stored_handle_cannot_send_the_key_elsewhere() {
    let vendor = Loopback::replay([]);
    let provider = fal(vendor.port());
    let workspace = Workspace::new();
    let evil = "https://evil.example/requests/1";
    for (id, state) in [
        ("1", json!({ "model": ENDPOINT, "status_url": evil })),
        ("1", json!({ "model": "@evil.example/x" })),
        ("../../1", json!({ "model": ENDPOINT })),
        (evil, json!({ "model": ENDPOINT })),
    ] {
        let job = JobHandle::new(JobId(id.to_owned()), state);

        let polled = provider.poll(&job, &workspace.workspace).await;
        let cancelled = provider.cancel(&job).await;

        assert!(matches!(polled, Err(ProviderError::UnknownJob { .. })));
        assert!(matches!(cancelled, Err(ProviderError::UnknownJob { .. })));
    }
    assert!(vendor.requests().is_empty());
}

#[tokio::test]
async fn a_handle_and_an_error_never_hold_the_key() {
    let vendor = made();
    let provider = fal(vendor.port());
    let workspace = Workspace::new();
    let submit = || async {
        let endpoint = endpoint(&*provider);
        let request = still(PROMPT, 0);
        provider
            .submit(&endpoint, &request, &workspace.workspace)
            .await
    };
    let quoting = Fault::Answer(Answer {
        status: 401,
        headers: BTreeMap::new(),
        body: Some(Body::Json(
            json!({ "detail": format!("no such key: {KEY}") }),
        )),
    });

    let handle = submit().await.unwrap();
    vendor.script(SUBMISSION, [quoting]);
    let refused = submit().await.unwrap_err();

    assert_eq!(refused.kind(), Some(FailureKind::BadKey));
    assert!(refused.to_string().contains("no such key"), "{refused}");
    for said in [
        serde_json::to_string(&handle).unwrap(),
        format!("{refused:?} {refused}"),
    ] {
        assert_eq!(leaks(said.as_bytes()), None, "{said}");
    }
}

/// A Job whose key is gone waits for one: fal still has it.
#[tokio::test]
async fn without_a_key_a_submitted_job_is_only_out_of_reach() {
    let (vendor, job) = having(Vec::new());
    let provider = fal_with(vendor.port(), None);

    let polled = provider.poll(&job, &Workspace::new().workspace).await;
    let cancelled = provider.cancel(&job).await;

    for error in [polled.unwrap_err(), cancelled.unwrap_err()] {
        assert_eq!(error.kind(), Some(FailureKind::BadKey), "{error}");
    }
    assert!(vendor.requests().is_empty());
}

#[test]
fn a_node_that_is_not_pinned_still_goes_to_the_test_provider() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    let shot = root.create_shot(project, None, "Lighthouse").unwrap();
    let text = ParamValue::Text(PROMPT.to_owned());
    let prompt = root.add_node(project, shot, "prompt", [("text", text)]);
    let image = root.add_node(project, shot, "text_to_image", []);
    root.connect(project, shot, (prompt, "text"), (image, "prompt"));

    let compiled: Result<Reply, Error> = root.send(Command::Compile { project, shot });

    let Ok(Reply::Compiled { dag, .. }) = compiled else {
        panic!("expected Compiled, got {compiled:?}");
    };
    let node = dag.nodes.iter().find(|node| node.id == image).unwrap();
    let chosen = node.endpoint.as_ref().unwrap();
    assert_eq!(chosen.provider.0, studio_ml::test_provider::PROVIDER);
}
