//! Ticket #116: Fallback. A Job whose Endpoint is down goes to the next best
//! one of the same Model that passes the same filters, the budget and what
//! its Run was accepted for, and its ledger, events and Take say so. The main
//! walks run in process and over JSON-RPC against the real `studio-app
//! --headless`. What needs an Endpoint to come back, or to hold a Job, is
//! checked in `studio-core`'s own tests.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::headless::Headless;
use common::shot::{outcomes, submitted, yielded};
use common::studio::{InProcess, Studio};
use common::{TestRoot, files_under};
use studio_core::api::{Command, Event, NodeOutcome, Reply, Request};
use studio_core::{
    ChangedParam, DURATION_PARAM, EditRate, EndpointId, Error, Estimate, FRAME_SIZE_PARAM,
    FailedTry, FailureKind, Fallback, Format, JobFailure, JobRecord, JobState, MadeWith,
    MissedFallback, ModelId, NodeId, NodeTypeId, OutputRights, ParamValue, PortRef, ProjectId,
    RESOLUTION_PARAM, Rational, Reach, RejectionReason, Resolution, ResolutionChoice,
    RoutingPolicy, RoutingPreset, RunAcceptance, RunNeed, ShotId, Spend, Take, UsageTerms, Usd,
    WhyMissed,
};
use studio_ml::TestProviderConfig;
use studio_ml::test_provider::{
    ENDPOINT, FAIL_MARKER, IMAGE_TO_VIDEO_ENDPOINT, LOSE_ANSWER_MARKER,
    METERED_IMAGE_TO_VIDEO_ENDPOINT, METERED_TEXT_TO_VIDEO_ENDPOINT, MODEL, OTHER_MODEL,
    OTHER_MODEL_ENDPOINT, charge_marker, fail_marker, only_on, refuse_marker,
};

/// What a second of video at 96p costs on the metered Endpoint, which makes
/// none that is shorter. On the first Endpoint any video is $0.01.
const METERED: u64 = 10;

/// A primary Format of 3:4, which the metered Endpoint makes as 1:1.
const SMALL: (u32, u32) = (96, 128);

fn cents(cents: u64) -> Estimate {
    Estimate::exactly(Usd::from_cents(cents))
}

fn id(endpoint: &str) -> EndpointId {
    EndpointId(endpoint.to_owned())
}

/// A prompt that takes the first Endpoint down once it has the Job, or as
/// `kind` says.
fn down(kind: FailureKind) -> String {
    let marker = only_on(ENDPOINT, &fail_marker(kind));
    format!("A lighthouse at dusk {marker}")
}

/// A prompt that takes `endpoints` down before they have the Job.
fn away(endpoints: &[&str]) -> String {
    let marker = refuse_marker(FailureKind::Unavailable);
    let markers = endpoints.iter().map(|endpoint| only_on(endpoint, &marker));
    format!("A lighthouse at dusk {}", markers.collect::<String>())
}

/// Prefers the cheapest Endpoint, so that the first is chosen.
fn economy() -> RoutingPolicy {
    RoutingPolicy {
        preset: RoutingPreset::Economy,
        ..RoutingPolicy::default()
    }
}

fn above(threshold: u64) -> RunNeed {
    RunNeed::Cost {
        above: Usd::from_cents(threshold),
    }
}

/// A Shot of a new project, driven through the API alone.
struct Bench<'a> {
    studio: &'a mut dyn Studio,
    project: ProjectId,
    shot: ShotId,
}

impl<'a> Bench<'a> {
    /// The project's primary Format is `size`.
    fn new(studio: &'a mut dyn Studio, bundles: &Path, size: (u32, u32)) -> Bench<'a> {
        let created = studio.request(Request::new(Command::CreateProject {
            path: bundles.to_owned(),
            name: "Lighthouse".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(size.0, size.1).unwrap(),
        }));
        let Ok(Reply::Opened { project, .. }) = created else {
            panic!("expected Opened, got {created:?}");
        };
        studio.watch(project);
        let mut bench = Bench {
            studio,
            project,
            shot: ShotId(0),
        };
        let created = bench.send(Command::CreateShot {
            project,
            name: "Lighthouse".to_owned(),
            scene: None,
            index: None,
        });
        let Reply::ShotCreated { shot, .. } = created else {
            panic!("expected ShotCreated, got {created:?}");
        };
        bench.shot = shot;
        bench.set_policy(economy());
        bench
    }

    fn send(&mut self, command: Command) -> Reply {
        self.studio.request(Request::new(command)).unwrap()
    }

    fn set_policy(&mut self, policy: RoutingPolicy) {
        let project = self.project;
        self.send(Command::SetRoutingPolicy { project, policy });
    }

    fn add<const N: usize>(&mut self, node_type: &str, params: [(&str, ParamValue); N]) -> NodeId {
        let added = self.send(Command::AddNode {
            project: self.project,
            owner: self.shot.into(),
            node_type: NodeTypeId::new(node_type),
            params: params.map(|(name, value)| (name.to_owned(), value)).into(),
        });
        match added {
            Reply::NodeAdded { node, .. } => node,
            other => panic!("expected NodeAdded, got {other:?}"),
        }
    }

    fn connect(&mut self, from: PortRef, to: PortRef) {
        self.send(Command::Connect {
            project: self.project,
            owner: self.shot.into(),
            from,
            to,
        });
    }

    /// A Node of `node_type` that makes half a second of video from `text`,
    /// as an Output Node.
    fn video(&mut self, node_type: &str, text: &str) -> NodeId {
        let prompt = self.add("prompt", [("text", ParamValue::Text(text.to_owned()))]);
        let half = ParamValue::Rational(Rational::new(1, 2).unwrap());
        let video = self.add(node_type, [("duration", half)]);
        self.connect(PortRef::new(prompt, "text"), PortRef::new(video, "prompt"));
        self.send(Command::SetOutputNode {
            project: self.project,
            owner: self.shot.into(),
            node: video,
            output: true,
        });
        video
    }

    fn film(&mut self, text: &str) -> NodeId {
        self.video("text_to_video", text)
    }

    /// Lets `node` go to other Models, pinned to `model` or not.
    fn allow_other_models(&mut self, node: NodeId, model: Option<&str>) {
        self.send(Command::SetNodeRouting {
            project: self.project,
            owner: self.shot.into(),
            node,
            model: model.map(|model| ModelId(model.to_owned())),
            allow_other_models: true,
        });
    }

    fn start(&mut self, acceptance: Option<RunAcceptance>) -> Result<(), Error> {
        let started = self.studio.request(Request::new(Command::Run {
            project: self.project,
            owner: self.shot.into(),
            targets: None,
            acceptance,
        }))?;
        assert!(matches!(started, Reply::RunStarted { .. }), "{started:?}");
        Ok(())
    }

    /// Runs the Shot, and returns every event of the Run.
    fn run(&mut self, acceptance: Option<RunAcceptance>) -> Vec<Event> {
        self.start(acceptance).unwrap();
        let mut seen = Vec::new();
        while !matches!(seen.last(), Some(Event::RunFinished { .. })) {
            seen.push(self.studio.next_event());
        }
        seen
    }

    fn ledger(&mut self) -> (Vec<JobRecord>, Spend) {
        let project = self.project;
        match self.send(Command::ListJobs { project }) {
            Reply::Jobs { jobs, spend, .. } => (jobs, spend),
            other => panic!("expected Jobs, got {other:?}"),
        }
    }

    /// Where each Job went, and how it ended.
    fn jobs(&mut self) -> Vec<(String, JobState)> {
        let jobs = self.ledger().0.into_iter();
        jobs.map(|job| (job.ran_on.0, job.state)).collect()
    }

    fn takes(&mut self) -> Vec<Take> {
        let (project, shot) = (self.project, self.shot);
        match self.send(Command::ListTakes {
            project,
            owner: shot.into(),
        }) {
            Reply::Takes { takes, .. } => takes,
            other => panic!("expected Takes, got {other:?}"),
        }
    }
}

/// The Endpoints a Run's Jobs went to, by its events.
fn went_to(events: &[Event]) -> Vec<&str> {
    let submitted = events.iter().filter_map(|event| match event {
        Event::JobSubmitted { endpoint, .. } => Some(&*endpoint.0),
        _ => None,
    });
    submitted.collect()
}

fn fallbacks(events: &[Event]) -> Vec<(&Fallback, Estimate)> {
    let used = events.iter().filter_map(|event| match event {
        Event::FallbackUsed { fallback, cost, .. } => Some((&**fallback, *cost)),
        _ => None,
    });
    used.collect()
}

/// How `node` failed: the reason, and where its Job was tried and could have
/// gone.
fn failure(events: &[Event], node: NodeId) -> (String, Vec<FailedTry>, Vec<MissedFallback>) {
    match outcomes(events).remove(&node) {
        Some(NodeOutcome::Failed {
            reason,
            tried,
            missed,
            ..
        }) => (reason, tried, missed),
        other => panic!("expected a failure, got {other:?}"),
    }
}

/// The only Endpoint that `events` say `node` could have gone to, and why it
/// didn't. The reason names both the one that failed and this.
fn missed(events: &[Event], node: NodeId) -> (String, WhyMissed) {
    let (reason, tried, mut missed) = failure(events, node);
    assert_eq!(tried.len(), 1, "{tried:?}");
    let only = missed.remove(0);
    assert_eq!(missed, []);
    assert!(reason.contains(&only.endpoint.0), "{reason}");
    assert!(reason.contains("the Endpoint is unavailable"), "{reason}");
    (only.endpoint.0, only.why)
}

fn metered(config: &mut TestProviderConfig) {
    config.metered = true;
}

fn all_three(config: &mut TestProviderConfig) {
    config.metered = true;
    config.other_model = true;
}

fn in_process_with(
    configure: fn(&mut TestProviderConfig),
    size: (u32, u32),
    check: impl FnOnce(Bench<'_>),
) {
    let root = TestRoot::with_config(|config| configure(&mut config.providers.test_provider));
    let mut studio = InProcess::new(&root.engine);
    check(Bench::new(&mut studio, root.bundles(), size));
}

/// With the metered Endpoints beside the usual ones, and small pictures.
fn in_process(check: impl FnOnce(Bench<'_>)) {
    in_process_with(metered, SMALL, check);
}

fn over_json_rpc(check: impl FnOnce(Bench<'_>)) {
    let dir = tempfile::tempdir().unwrap();
    let engine = Headless::start_with(dir, &["--test-provider-metered"]);
    let bundles = engine.bundles();
    check(Bench::new(&mut engine.client(), &bundles, SMALL));
}

fn a_job_goes_to_the_next_best_endpoint_and_everything_says_so(mut bench: Bench<'_>) {
    let video = bench.film(&down(FailureKind::Unavailable));

    let events = bench.run(None);

    let take = yielded(&events);
    assert_eq!(went_to(&events), [ENDPOINT, METERED_TEXT_TO_VIDEO_ENDPOINT]);
    let [(fallback, cost)] = fallbacks(&events)[..] else {
        panic!("expected one fallback, got {events:#?}");
    };
    let half = ParamValue::Rational(Rational::new(1, 2).unwrap());
    let size = |width, height| ParamValue::FrameSize(Format::new(width, height).unwrap());
    let at_96p = ResolutionChoice::Named(Resolution::new(96).unwrap());
    let marker = fail_marker(FailureKind::Unavailable);
    let changed = |param: &str, compiled, asked| ChangedParam {
        param: param.to_owned(),
        compiled,
        asked: Some(asked),
    };
    let expected = Fallback {
        voice_references: None,
        references: None,
        camera: None,
        chosen: id(ENDPOINT),
        ran_on: id(METERED_TEXT_TO_VIDEO_ENDPOINT),
        other_model: None,
        tried: vec![FailedTry {
            endpoint: id(ENDPOINT),
            error: JobFailure::new(
                FailureKind::Unavailable,
                format!("the prompt holds {marker}"),
            ),
        }],
        changed: vec![
            changed(
                DURATION_PARAM,
                Some(half),
                ParamValue::Rational(Rational::whole(1)),
            ),
            changed(FRAME_SIZE_PARAM, Some(size(96, 128)), size(96, 96)),
            changed(RESOLUTION_PARAM, None, ParamValue::Resolution(at_96p)),
        ],
    };
    assert_eq!((fallback, cost), (&expected, cents(METERED)));
    let at = |wanted: fn(&Event) -> bool| events.iter().position(wanted).unwrap();
    let used = at(|event| matches!(event, Event::FallbackUsed { .. }));
    assert!(
        matches!(&events[used + 1], Event::JobSubmitted { endpoint, .. }
            if endpoint.0 == METERED_TEXT_TO_VIDEO_ENDPOINT),
        "{events:#?}"
    );

    // Both Jobs were taken, so both may be billed.
    let (jobs, spend) = bench.ledger();
    assert_eq!(spend.total(), cents(1 + METERED));
    let [first, second] = &jobs[..] else {
        panic!("expected two Jobs, got {jobs:#?}");
    };
    assert_eq!((first.state, &first.fallback), (JobState::Failed, &None));
    assert_eq!(first.key, second.key, "the DAG is as it was compiled");
    assert_eq!(second.endpoint, id(ENDPOINT));
    assert_eq!(second.ran_on, id(METERED_TEXT_TO_VIDEO_ENDPOINT));
    assert_eq!(second.fallback.as_ref(), Some(&expected));
    assert_eq!(second.est_cost, cents(METERED));
    let takes = bench.takes();
    let [kept] = &takes[..] else {
        panic!("expected one Take, got {takes:#?}");
    };
    assert_eq!(kept.id, take);
    let [behind] = &kept.fallbacks[..] else {
        panic!("expected one fallback, got {kept:#?}");
    };
    assert_eq!((behind.node, &behind.fallback), (video, &expected));

    // Run again, it is free, and the same Take.
    let events = bench.run(None);
    assert_eq!(yielded(&events), take);
    assert_eq!(submitted(&events), []);
    assert_eq!(fallbacks(&events), []);
    assert_eq!(outcomes(&events)[&video], NodeOutcome::DiskHit);
    assert_eq!(bench.ledger().0.len(), 2);
    assert_eq!(bench.takes(), takes);
}

#[test]
fn a_job_goes_to_the_next_best_endpoint_and_everything_says_so_in_process() {
    in_process(a_job_goes_to_the_next_best_endpoint_and_everything_says_so);
}

#[test]
fn a_job_goes_to_the_next_best_endpoint_and_everything_says_so_over_json_rpc() {
    over_json_rpc(a_job_goes_to_the_next_best_endpoint_and_everything_says_so);
}

/// The refusal names what to agree to, and agreeing to just that is enough.
fn a_stand_in_nobody_agreed_to_is_named_and_used_once_somebody_does(mut bench: Bench<'_>) {
    let policy = RoutingPolicy {
        confirm_threshold: Usd::from_cents(5),
        ..economy()
    };
    bench.set_policy(policy);
    let video = bench.film(&down(FailureKind::Unavailable));

    let events = bench.run(None);

    assert_eq!(went_to(&events), [ENDPOINT]);
    let (endpoint, why) = missed(&events, video);
    assert_eq!(endpoint, METERED_TEXT_TO_VIDEO_ENDPOINT);
    let WhyMissed::NeedsAcceptance { new_cost, needs } = why else {
        panic!("expected an agreement to be missing, got {why:?}");
    };
    // The failed Job counts as well: it may be billed.
    assert_eq!(new_cost, cents(1 + METERED));
    assert_eq!(needs, [above(5)]);
    assert_eq!(bench.takes(), []);

    let events = bench.run(Some(RunAcceptance {
        max_cost_usd: Some(new_cost.usd),
        ..RunAcceptance::default()
    }));
    yielded(&events);
    assert_eq!(went_to(&events), [ENDPOINT, METERED_TEXT_TO_VIDEO_ENDPOINT]);
}

#[test]
fn a_stand_in_nobody_agreed_to_is_named_and_used_once_somebody_does_in_process() {
    in_process(a_stand_in_nobody_agreed_to_is_named_and_used_once_somebody_does);
}

#[test]
fn a_stand_in_nobody_agreed_to_is_named_and_used_once_somebody_does_over_json_rpc() {
    over_json_rpc(a_stand_in_nobody_agreed_to_is_named_and_used_once_somebody_does);
}

/// Alone the stand-in is no dearer than the threshold. The Run is, if the
/// first Job may be billed, and isn't if its Provider never took it.
#[test]
fn the_threshold_is_for_all_of_what_the_run_costs() {
    let run = |text: String| {
        let mut went = Vec::new();
        in_process(|mut bench| {
            bench.set_policy(RoutingPolicy {
                confirm_threshold: Usd::from_cents(METERED),
                ..economy()
            });
            bench.film(&text);
            bench.run(None);
            went = bench.jobs();
        });
        went
    };
    let (failed, made) = (JobState::Failed, JobState::Succeeded);
    let first = (ENDPOINT.to_owned(), failed);
    let second = (METERED_TEXT_TO_VIDEO_ENDPOINT.to_owned(), made);

    let billed = run(down(FailureKind::Unavailable));
    let never_taken = run(away(&[ENDPOINT]));
    let nothing = charge_marker(0.0);
    let reported_free = run(format!(
        "{} {}",
        down(FailureKind::Unavailable),
        only_on(ENDPOINT, &nothing)
    ));

    assert_eq!(billed, std::slice::from_ref(&first));
    assert_eq!(never_taken, [first.clone(), second.clone()]);
    assert_eq!(reported_free, [first, second]);
}

/// The best stand-in needs an agreement, and the next best one doesn't.
#[test]
fn a_stand_in_that_needs_no_agreement_is_used_before_the_node_fails() {
    in_process_with(all_three, SMALL, |mut bench| {
        bench.set_policy(RoutingPolicy {
            confirm_threshold: Usd::from_cents(5),
            ..economy()
        });
        let video = bench.film(&down(FailureKind::Unavailable));
        bench.allow_other_models(video, None);

        let events = bench.run(None);

        yielded(&events);
        assert_eq!(went_to(&events), [ENDPOINT, OTHER_MODEL_ENDPOINT]);
    });
}

#[test]
fn an_overloaded_endpoint_and_a_full_device_are_fallen_back_from_too() {
    in_process(|mut bench| {
        let refused = refuse_marker(FailureKind::Overloaded);
        bench.film(&only_on(ENDPOINT, &refused));
        bench.film(&down(FailureKind::OutOfMemory));

        let events = bench.run(None);

        yielded(&events);
        let kinds = fallbacks(&events).into_iter();
        let mut kinds: Vec<_> = kinds.map(|(f, _)| f.tried[0].error.kind).collect();
        kinds.sort_by_key(|kind| format!("{kind:?}"));
        let expected = [FailureKind::OutOfMemory, FailureKind::Overloaded];
        assert_eq!(kinds, expected.map(Some));
    });
}

/// Every other failure is for the user to see to, or may have cost money that
/// nobody can account for. None is tried elsewhere, before or after the
/// Provider took the Job.
#[test]
fn what_another_endpoint_would_not_help_with_is_never_retried_there() {
    let about_the_request = [
        FailureKind::RefusedContent,
        FailureKind::InvalidRequest,
        FailureKind::BadKey,
        FailureKind::NoCredit,
        FailureKind::Expired,
    ];
    let mut markers = vec![FAIL_MARKER.to_owned(), LOSE_ANSWER_MARKER.to_owned()];
    for kind in about_the_request {
        markers.extend([fail_marker(kind), refuse_marker(kind)]);
    }
    in_process(|mut bench| {
        let texts = markers.iter().map(|marker| only_on(ENDPOINT, marker));
        let videos: Vec<NodeId> = texts.map(|text| bench.film(&text)).collect();

        let events = bench.run(None);

        assert_eq!(fallbacks(&events), []);
        let jobs = bench.jobs();
        assert_eq!(jobs.len(), videos.len());
        assert!(jobs.iter().all(|(on, _)| on == ENDPOINT), "{jobs:?}");
        for video in videos {
            let (_, tried, missed) = failure(&events, video);
            assert_eq!((tried, missed), (Vec::new(), Vec::new()));
        }
    });
    // A cloud Endpoint's memory is its own affair.
    fn cloud(config: &mut TestProviderConfig) {
        metered(config);
        config.cloud = true;
    }
    in_process_with(cloud, SMALL, |mut bench| {
        bench.film(&down(FailureKind::OutOfMemory));
        bench.run(None);
        assert_eq!(bench.jobs(), [(ENDPOINT.to_owned(), JobState::Failed)]);
    });
}

#[test]
fn a_node_pinned_to_an_endpoint_never_falls_back() {
    in_process(|mut bench| {
        let video = bench.film(&down(FailureKind::Unavailable));
        let (project, shot) = (bench.project, bench.shot);
        bench.send(Command::PinEndpoint {
            project,
            owner: shot.into(),
            node: video,
            endpoint: Some(id(ENDPOINT)),
        });

        let events = bench.run(None);

        assert_eq!(went_to(&events), [ENDPOINT]);
        let (reason, tried, missed) = failure(&events, video);
        assert_eq!((tried.len(), missed), (1, Vec::new()));
        assert!(!reason.contains("could have gone"), "{reason}");
    });
}

#[test]
fn another_model_stands_in_only_for_a_node_that_allows_it() {
    fn other_model(config: &mut TestProviderConfig) {
        config.other_model = true;
    }
    let text = down(FailureKind::Unavailable);
    in_process_with(other_model, SMALL, |mut bench| {
        let video = bench.film(&text);
        let events = bench.run(None);
        assert_eq!(went_to(&events), [ENDPOINT]);
        let model = ModelId(OTHER_MODEL.to_owned());
        assert_eq!(
            missed(&events, video),
            (
                OTHER_MODEL_ENDPOINT.to_owned(),
                WhyMissed::OtherModel { model }
            )
        );

        for pinned in [None, Some(MODEL)] {
            let video = bench.film(&format!("{text} {pinned:?}"));
            bench.allow_other_models(video, pinned);
            bench.run(None);
        }
        let (jobs, _) = bench.ledger();
        let took_over: Vec<_> = jobs
            .iter()
            .filter_map(|job| job.fallback.as_ref())
            .collect();
        assert_eq!(took_over.len(), 2);
        for fallback in took_over {
            let model = fallback.other_model.as_ref();
            assert_eq!(model.map(|model| &*model.0), Some(OTHER_MODEL));
            assert_eq!(fallback.changed, []);
        }
    });
}

/// Another Model is cheaper here, and still comes last.
#[test]
fn every_endpoint_of_the_same_model_comes_before_another_model() {
    in_process_with(all_three, SMALL, |mut bench| {
        let video = bench.film(&away(&[ENDPOINT, METERED_TEXT_TO_VIDEO_ENDPOINT]));
        bench.allow_other_models(video, None);

        let events = bench.run(None);

        let take = yielded(&events);
        // Neither of the first two took the Job, so only the last is told of.
        let [(fallback, _)] = fallbacks(&events)[..] else {
            panic!("expected one fallback, got {events:#?}");
        };
        assert_eq!(fallback.ran_on, id(OTHER_MODEL_ENDPOINT));
        let tried: Vec<_> = fallback.tried.iter().map(|t| &*t.endpoint.0).collect();
        assert_eq!(tried, [ENDPOINT, METERED_TEXT_TO_VIDEO_ENDPOINT]);
        assert_eq!(
            bench.ledger().1.total(),
            cents(2),
            "the first two cost nothing"
        );
        let takes = bench.takes();
        assert_eq!(takes[0].id, take);
        assert_eq!(&takes[0].fallbacks[0].fallback, fallback);
    });
}

#[test]
fn a_stand_in_passes_the_filters_and_the_budget_or_is_named() {
    let cap = Usd::from_cents(5);
    let budget = Usd::from_cents(METERED);
    let expected = |bench: &mut Bench<'_>, policy: RoutingPolicy| {
        bench.set_policy(policy);
        let text = format!("{} {}", down(FailureKind::Unavailable), bench.jobs().len());
        let video = bench.film(&text);
        let events = bench.run(None);
        assert_eq!(went_to(&events), [ENDPOINT]);
        let (endpoint, why) = missed(&events, video);
        assert_eq!(endpoint, METERED_TEXT_TO_VIDEO_ENDPOINT);
        why
    };

    in_process(|mut bench| {
        let capped = RoutingPolicy {
            per_job_cap: Some(cap),
            ..economy()
        };
        let why = expected(&mut bench, capped);
        let WhyMissed::RuledOut { reason } = why else {
            panic!("expected a filter to rule it out, got {why:?}");
        };
        assert!(
            matches!(reason, RejectionReason::OverJobCap { .. }),
            "{reason:?}"
        );
    });
    // It would fit had the first Job not been billed.
    in_process(|mut bench| {
        let short = RoutingPolicy {
            budget: Some(budget),
            ..economy()
        };
        let why = expected(&mut bench, short);
        let spent = bench.ledger().1;
        assert_eq!(spent.total(), cents(1));
        let new_cost = cents(METERED);
        let over = WhyMissed::OverBudget {
            budget,
            spent,
            new_cost,
        };
        assert_eq!(why, over);
    });
}

/// More than was asked for is fine, as it is for compile. Less isn't, and a
/// cheaper Endpoint that makes all of it goes first.
#[test]
fn a_stand_in_that_makes_less_than_was_asked_for_is_named_and_not_used() {
    let large = (512, 384);
    in_process_with(all_three, large, |mut bench| {
        let text = down(FailureKind::Unavailable);
        let video = bench.film(&text);
        let events = bench.run(None);
        assert_eq!(went_to(&events), [ENDPOINT]);
        let (_, _, missed) = failure(&events, video);
        let size = |(width, height)| Format::new(width, height).unwrap();
        let less = WhyMissed::LessThanAsked {
            asked: size(large),
            made: size((341, 192)),
        };
        assert_eq!(missed[0].endpoint, id(METERED_TEXT_TO_VIDEO_ENDPOINT));
        assert_eq!(missed[0].why, less);

        bench.allow_other_models(video, None);
        assert_eq!(went_to(&bench.run(None)), [ENDPOINT, OTHER_MODEL_ENDPOINT]);
    });
}

/// Consent to one Endpoint is none to another.
#[test]
fn the_users_media_goes_only_to_a_stand_in_they_agreed_to() {
    fn cloud(config: &mut TestProviderConfig) {
        metered(config);
        config.cloud = true;
    }
    let consent = |endpoint: &str| RunNeed::MediaConsent {
        endpoint: id(endpoint),
        terms: None,
    };
    let agreeing_to = |items: &[RunNeed]| {
        let items = items.to_vec();
        Some(RunAcceptance {
            items,
            ..RunAcceptance::default()
        })
    };
    in_process_with(cloud, SMALL, |mut bench| {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures");
        let (project, path) = (bench.project, fixtures.join("quadrants.png"));
        let Reply::AssetImported { asset, .. } = bench.send(Command::ImportMedia { project, path })
        else {
            panic!("expected AssetImported");
        };
        let picture = bench.add("asset_source", [("asset", ParamValue::Asset(asset))]);
        let marker = fail_marker(FailureKind::Unavailable);
        let text = only_on(IMAGE_TO_VIDEO_ENDPOINT, &marker);
        let video = bench.video("image_to_video", &text);
        let first_image = PortRef::new(video, "first_image");
        bench.connect(PortRef::new(picture, "media"), first_image);
        let both = [IMAGE_TO_VIDEO_ENDPOINT, METERED_IMAGE_TO_VIDEO_ENDPOINT];
        let [own, stand_in] = both.map(consent);

        let events = bench.run(agreeing_to(std::slice::from_ref(&own)));

        assert_eq!(went_to(&events), [IMAGE_TO_VIDEO_ENDPOINT]);
        let (endpoint, why) = missed(&events, video);
        assert_eq!(endpoint, METERED_IMAGE_TO_VIDEO_ENDPOINT);
        let WhyMissed::NeedsAcceptance { needs, .. } = why else {
            panic!("expected consent to be missing, got {why:?}");
        };
        assert_eq!(needs, std::slice::from_ref(&stand_in));

        // The Endpoint compiled has consent by now, and needs no more.
        let events = bench.run(agreeing_to(&needs));
        yielded(&events);
        assert_eq!(went_to(&events), both);
        // It is remembered as any consent is.
        let (project, shot) = (bench.project, bench.shot);
        bench.send(Command::Reroll {
            project,
            owner: shot.into(),
            node: video,
        });
        let events = bench.run(None);
        yielded(&events);
        assert_eq!(went_to(&events), both);
    });
}

/// A pin to a Model carried the first Endpoint past the policy, and the user
/// was warned of that one. Nobody was of another.
#[test]
fn a_model_pin_carries_no_stand_in_past_the_policy() {
    fn cloud(config: &mut TestProviderConfig) {
        metered(config);
        config.cloud = true;
    }
    in_process_with(cloud, SMALL, |mut bench| {
        bench.set_policy(RoutingPolicy {
            reach: Reach::LocalOnly,
            ..economy()
        });
        let video = bench.film(&down(FailureKind::Unavailable));
        let (project, shot) = (bench.project, bench.shot);
        bench.send(Command::SetNodeRouting {
            project,
            owner: shot.into(),
            node: video,
            model: Some(ModelId(MODEL.to_owned())),
            allow_other_models: false,
        });

        let events = bench.run(None);

        assert_eq!(went_to(&events), [ENDPOINT]);
        let (_, why) = missed(&events, video);
        let reach = Reach::LocalOnly;
        let reason = RejectionReason::OutOfReach { reach };
        assert_eq!(why, WhyMissed::RuledOut { reason });
    });
}

/// Jobs that queue for their turn have not failed.
#[test]
fn a_queued_job_is_no_failure() {
    fn slow(config: &mut TestProviderConfig) {
        metered(config);
        config.progress_steps = 3;
        config.latency = Duration::from_millis(400);
    }
    in_process_with(slow, SMALL, |mut bench| {
        bench.film("A lighthouse at dusk");
        let events = bench.run(None);
        let queued = |event: &Event| {
            matches!(event, Event::NodeProgress { phase, .. }
                if *phase == Some(studio_core::JobPhase::Queued))
        };
        assert!(events.iter().any(queued), "{events:#?}");
        assert_eq!(went_to(&events), [ENDPOINT]);
        assert_eq!(fallbacks(&events), []);
    });
}

/// A Take is made by all of its Nodes, and says so of each, also once the
/// project was closed.
#[test]
fn a_take_names_a_fallback_of_any_node_behind_it_and_keeps_it() {
    let root = TestRoot::with_config(|config| all_three(&mut config.providers.test_provider));
    let created = root.send(Command::CreateProject {
        path: root.bundles().to_owned(),
        name: "Pilot".to_owned(),
        script: String::new(),
        edit_rate: EditRate::new(24, 1).unwrap(),
        primary_format: Format::new(SMALL.0, SMALL.1).unwrap(),
    });
    let Ok(Reply::Opened {
        project, bundle, ..
    }) = created
    else {
        panic!("expected Opened, got {created:?}");
    };
    let shot = root.create_shot(project, None, "Lighthouse").unwrap();
    let policy = economy();
    root.apply(Command::SetRoutingPolicy { project, policy })
        .unwrap();
    let still = studio_ml::test_provider::TEXT_TO_IMAGE_ENDPOINT;
    let marker = only_on(still, &fail_marker(FailureKind::Unavailable));
    let text = |text: String| [("text", ParamValue::Text(text))];
    let of_image = root.add_node(project, shot, "prompt", text(marker));
    let of_video = root.add_node(project, shot, "prompt", text("The lamp turns".to_owned()));
    let image = root.add_node(project, shot, "text_to_image", []);
    let half = ParamValue::Rational(Rational::new(1, 2).unwrap());
    let video = root.add_node(project, shot, "image_to_video", [("duration", half)]);
    for (from, to) in [
        ((of_image, "text"), (image, "prompt")),
        ((image, "image"), (video, "first_image")),
        ((of_video, "text"), (video, "prompt")),
    ] {
        root.connect(project, shot, from, to);
    }
    root.set_output(project, shot, video);
    let events = root.engine.subscribe();
    let run = root.run(project, shot, None).unwrap();
    let events = common::shot::until_finished(&events, run);
    let take = yielded(&events);

    let kept = |root: &TestRoot, project| {
        let storyboard = root.storyboard(project);
        storyboard.unplaced[0].takes[0].clone()
    };
    let before = kept(&root, project);
    assert_eq!(before.id, take);
    let made_with = |root: &TestRoot, project| {
        let assets = root.snapshot(project).project.assets;
        assets[0].made_with.clone()
    };
    let with_before = made_with(&root, project);
    let behind = before.fallbacks.iter();
    let behind: BTreeMap<_, _> = behind.map(|b| (b.node, &*b.fallback.chosen.0)).collect();
    assert_eq!(behind, [(image, still)].into());
    let stand_in = before.fallbacks[0].fallback.ran_on.clone();
    let under = |endpoint| MadeWith::Endpoint {
        endpoint,
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
    };
    let ran_on = [stand_in, id(IMAGE_TO_VIDEO_ENDPOINT)];
    assert_eq!(with_before, ran_on.map(under), "every Endpoint behind it");

    // What is kept as an Asset is the very one that the Take has, also when the
    // cache has lost the still.
    let entry = |file: &PathBuf| std::fs::read_to_string(file).unwrap_or_default();
    let entries = files_under(&root.cache_dir().join("nodes"));
    let lost = entries
        .iter()
        .filter(|file| entry(file).contains("\"image\":"));
    let lost = Vec::from_iter(lost);
    assert_eq!(lost.len(), 1, "{entries:?}");
    std::fs::remove_file(lost[0]).unwrap();
    let again = root.send(Command::KeepAsAsset {
        project,
        owner: shot.into(),
        output: PortRef::new(video, "video"),
        name: None,
    });
    let asset = before.outputs[0].asset;
    assert!(
        matches!(&again, Ok(Reply::AssetKept { asset: kept, already: true, .. }) if *kept == asset),
        "{again:?}"
    );

    let root = root.restart();
    let (project, _) = root.open(&bundle).unwrap();
    assert_eq!(kept(&root, project), before);
    assert_eq!(made_with(&root, project), with_before);
}
