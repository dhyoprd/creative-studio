//! Ticket #114: Run acceptance. A Run that would spend above the threshold,
//! send the user's media to a cloud Endpoint for the first time or repeat a
//! Job of unknown fate is refused once, with everything it needs, and starts
//! when it is sent again with what was agreed. The main walks run in process
//! and over JSON-RPC against the real `studio-app --headless`, with the test
//! Provider passing for a cloud one.
//!
//! Ticket #115: a Run that would pass the project's budget is refused
//! outright, whatever was agreed, and `list_jobs` says what is spent.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::headless::Headless;
use common::shot::{outcomes, submitted, yielded};
use common::studio::{InProcess, Studio};
use common::{TestRoot, files_under};
use studio_app::AppConfig;
use studio_core::api::{Command, Event, NodeOutcome, Reply, Request, RunOutcome};
use studio_core::{
    Asset, AssetId, Capability, CompileWarning, CostClass, EditRate, EndpointId, Error, Estimate,
    ExecCtx, ExecError, Executor, Format, JobRecord, JobRecordId, JobState, ModelId, NodeId,
    NodeRegistry, NodeTypeDescriptor, NodeTypeId, NodeVersion, ParamValue, PortDecl, PortRef,
    PortType, ProjectId, Rational, Reach, RejectionReason, RoutingPolicy, RunAcceptance, RunNeed,
    ShotId, Spend, TakeId, Usd, Value, Values,
};
use studio_ml::local::Z_IMAGE_TURBO;
use studio_ml::test_provider::{
    EST_COST_USD, IMAGE_TO_VIDEO_ENDPOINT, LOSE_ANSWER_MARKER, METERED_IMAGE_TO_VIDEO_ENDPOINT,
    METERED_TEXT_TO_VIDEO_ENDPOINT, MODEL, charge_marker,
};

/// What each Job of the test Provider is estimated to cost.
fn one_job() -> Estimate {
    Estimate::exactly(Usd::from_f32(EST_COST_USD))
}

/// A threshold that one Job passes.
fn half_a_cent() -> Usd {
    "0.005".parse().unwrap()
}

fn media_consent() -> RunNeed {
    RunNeed::MediaConsent {
        endpoint: EndpointId(IMAGE_TO_VIDEO_ENDPOINT.to_owned()),
        terms: None,
    }
}

fn at_most(usd: Usd) -> RunAcceptance {
    RunAcceptance {
        max_cost_usd: Some(usd),
        ..RunAcceptance::default()
    }
}

fn agreeing_to(items: &[RunNeed]) -> RunAcceptance {
    RunAcceptance {
        items: items.to_vec(),
        ..RunAcceptance::default()
    }
}

/// A Shot of a new project, driven through the API alone.
struct Bench<'a> {
    studio: &'a mut dyn Studio,
    project: ProjectId,
    shot: ShotId,
}

impl<'a> Bench<'a> {
    fn new(studio: &'a mut dyn Studio, bundles: &Path, name: &str) -> Bench<'a> {
        Bench::sized(studio, bundles, name, (128, 96))
    }

    fn sized(
        studio: &'a mut dyn Studio,
        bundles: &Path,
        name: &str,
        (width, height): (u32, u32),
    ) -> Bench<'a> {
        let created = studio.request(Request::new(Command::CreateProject {
            path: bundles.to_owned(),
            name: name.to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(width, height).unwrap(),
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
        bench.new_shot();
        bench
    }

    fn send(&mut self, command: Command) -> Reply {
        self.studio.request(Request::new(command)).unwrap()
    }

    /// Goes on with a new, empty Shot of the project.
    fn new_shot(&mut self) {
        let created = self.send(Command::CreateShot {
            project: self.project,
            name: "Lighthouse".to_owned(),
            scene: None,
            index: None,
        });
        let Reply::ShotCreated { shot, .. } = created else {
            panic!("expected ShotCreated, got {created:?}");
        };
        self.shot = shot;
    }

    fn set_policy(&mut self, policy: RoutingPolicy) {
        self.send(Command::SetRoutingPolicy {
            project: self.project,
            policy,
        });
    }

    fn ask_above(&mut self, confirm_threshold: Usd) {
        self.set_policy(RoutingPolicy {
            confirm_threshold,
            ..RoutingPolicy::default()
        });
    }

    fn set_budget(&mut self, budget: Usd) {
        self.set_policy(RoutingPolicy {
            budget: Some(budget),
            ..RoutingPolicy::default()
        });
    }

    fn import_a_picture(&mut self) -> AssetId {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures");
        let project = self.project;
        let path = fixtures.join("quadrants.png");
        match self.send(Command::ImportMedia { project, path }) {
            Reply::AssetImported { asset, .. } => asset,
            other => panic!("expected AssetImported, got {other:?}"),
        }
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

    fn set_text(&mut self, prompt: NodeId, text: &str) {
        self.send(Command::SetParam {
            project: self.project,
            owner: self.shot.into(),
            node: prompt,
            name: "text".to_owned(),
            value: Some(ParamValue::Text(text.to_owned())),
        });
    }

    fn set_output(&mut self, node: NodeId, output: bool) {
        self.send(Command::SetOutputNode {
            project: self.project,
            owner: self.shot.into(),
            node,
            output,
        });
    }

    fn reroll(&mut self, node: NodeId) {
        self.send(Command::Reroll {
            project: self.project,
            owner: self.shot.into(),
            node,
        });
    }

    fn prompt(&mut self, text: &str) -> NodeId {
        self.add("prompt", [("text", ParamValue::Text(text.to_owned()))])
    }

    fn source(&mut self, asset: AssetId) -> PortRef {
        let source = self.add("asset_source", [("asset", ParamValue::Asset(asset))]);
        PortRef::new(source, "media")
    }

    /// Half a second of video from `text`, as an Output Node.
    fn film(&mut self, text: &str) -> (NodeId, NodeId) {
        let prompt = self.prompt(text);
        let half = ParamValue::Rational(Rational::new(1, 2).unwrap());
        let video = self.add("text_to_video", [("duration", half)]);
        self.connect(PortRef::new(prompt, "text"), PortRef::new(video, "prompt"));
        self.set_output(video, true);
        (prompt, video)
    }

    /// Half a second of video that starts on `image`, as an Output Node.
    fn animate(&mut self, image: PortRef) -> NodeId {
        let prompt = self.prompt("The lamp turns");
        let half = ParamValue::Rational(Rational::new(1, 2).unwrap());
        let video = self.add("image_to_video", [("duration", half)]);
        self.connect(image, PortRef::new(video, "first_image"));
        self.connect(PortRef::new(prompt, "text"), PortRef::new(video, "prompt"));
        self.set_output(video, true);
        video
    }

    /// Starts a Run, which may be refused.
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

    /// What a Run needs that is refused, its new cost first.
    fn refused(&mut self, acceptance: Option<RunAcceptance>) -> (Estimate, Vec<RunNeed>) {
        match self.start(acceptance) {
            Err(Error::AcceptanceRequired { new_cost, needs }) => (new_cost, needs),
            other => panic!("expected AcceptanceRequired, got {other:?}"),
        }
    }

    /// Runs the Shot, and returns every event of the Run.
    fn run(&mut self, acceptance: Option<RunAcceptance>) -> Vec<Event> {
        self.start(acceptance).unwrap();
        self.finish()
    }

    /// Every event until a Run is over.
    fn finish(&mut self) -> Vec<Event> {
        let mut seen = Vec::new();
        while !matches!(seen.last(), Some(Event::RunFinished { .. })) {
            seen.push(self.studio.next_event());
        }
        seen
    }

    /// What compile says of `node` that its author should know.
    fn warnings(&mut self, node: NodeId) -> Vec<CompileWarning> {
        let (project, shot) = (self.project, self.shot);
        match self.send(Command::Compile {
            project,
            owner: shot.into(),
        }) {
            Reply::Compiled { dag, .. } => {
                let node = dag.nodes.into_iter().find(|n| n.id == node);
                node.expect("the Node is compiled").warnings
            }
            other => panic!("expected Compiled, got {other:?}"),
        }
    }

    fn jobs(&mut self) -> Vec<JobRecord> {
        let project = self.project;
        match self.send(Command::ListJobs { project }) {
            Reply::Jobs { jobs, .. } => jobs,
            other => panic!("expected Jobs, got {other:?}"),
        }
    }

    /// What is spent, and the budget.
    fn spend(&mut self) -> (Spend, Option<Usd>) {
        let project = self.project;
        match self.send(Command::ListJobs { project }) {
            Reply::Jobs { spend, budget, .. } => (spend, budget),
            other => panic!("expected Jobs, got {other:?}"),
        }
    }

    fn assets(&mut self) -> Vec<Asset> {
        let project = self.project;
        match self.send(Command::Snapshot { project }) {
            Reply::Snapshot { snapshot } => snapshot.project.assets,
            other => panic!("expected Snapshot, got {other:?}"),
        }
    }

    /// The Asset of the only Output Node of the Shot's Take `take`.
    fn asset_of(&mut self, take: TakeId) -> AssetId {
        let listed = self.send(Command::ListTakes {
            project: self.project,
            owner: self.shot.into(),
        });
        let Reply::Takes { takes, .. } = listed else {
            panic!("expected Takes, got {listed:?}");
        };
        let take = takes.iter().find(|t| t.id == take).expect("the Take");
        let [output] = &take.outputs[..] else {
            panic!("expected one output, got {take:?}");
        };
        output.asset
    }
}

fn cloud(config: &mut AppConfig) {
    config.providers.test_provider.cloud = true;
}

fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::with_config(cloud);
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let dir = tempfile::tempdir().unwrap();
    let engine = Headless::start_with(dir, &["--test-provider-cloud"]);
    check(&mut engine.client(), &engine.bundles());
}

fn one_refusal_lists_everything(studio: &mut dyn Studio, bundles: &Path) {
    let mut bench = Bench::new(studio, bundles, "Lighthouse");
    bench.ask_above(half_a_cent());
    let picture = bench.import_a_picture();
    let image = bench.source(picture);
    let video = bench.animate(image);
    let needs = vec![
        RunNeed::Cost {
            above: half_a_cent(),
        },
        media_consent(),
    ];

    assert_eq!(bench.refused(None), (one_job(), needs.clone()));
    // Agreeing to one of them brings back the whole list.
    let (cost, consent) = (at_most(one_job().usd), agreeing_to(&[media_consent()]));
    assert_eq!(
        bench.refused(Some(cost.clone())),
        (one_job(), needs.clone())
    );
    assert_eq!(bench.refused(Some(consent)), (one_job(), needs));
    assert_eq!(bench.jobs(), [], "a refused Run submits nothing");

    let accepted = RunAcceptance {
        items: vec![media_consent()],
        ..cost.clone()
    };
    let events = bench.run(Some(accepted));

    yielded(&events);
    assert_eq!(submitted(&events), [video]);
    // The Endpoint has consent for good, and the cost had it for one Run.
    bench.reroll(video);
    let above = half_a_cent();
    assert_eq!(
        bench.refused(None),
        (one_job(), vec![RunNeed::Cost { above }])
    );
    yielded(&bench.run(Some(cost)));
    // Consent is the user's, not the project's.
    let mut other = Bench::new(studio, bundles, "Harbour");
    let picture = other.import_a_picture();
    let image = other.source(picture);
    other.animate(image);
    yielded(&other.run(None));
}

#[test]
fn one_refusal_lists_everything_in_process() {
    in_process(one_refusal_lists_everything);
}

#[test]
fn one_refusal_lists_everything_over_json_rpc() {
    over_json_rpc(one_refusal_lists_everything);
}

/// A pin wins over what the project prefers, but it agrees to nothing.
fn a_pin_past_the_policy_still_needs_acceptance(studio: &mut dyn Studio, bundles: &Path) {
    let mut bench = Bench::new(studio, bundles, "Lighthouse");
    let (project, shot) = (bench.project, bench.shot);
    let reach = Reach::LocalOnly;
    bench.send(Command::SetRoutingPolicy {
        project,
        policy: RoutingPolicy {
            reach,
            confirm_threshold: half_a_cent(),
            ..RoutingPolicy::default()
        },
    });
    let picture = bench.import_a_picture();
    let image = bench.source(picture);
    let video = bench.animate(image);
    let unpinned = bench.start(None).unwrap_err();
    assert!(
        matches!(unpinned, Error::GraphInvalid { .. }),
        "no Endpoint is local: {unpinned:?}"
    );

    bench.send(Command::SetNodeRouting {
        project,
        owner: shot.into(),
        node: video,
        model: Some(ModelId(MODEL.to_owned())),
        allow_other_models: false,
    });

    let rule = RejectionReason::OutOfReach { reach };
    let against = CompileWarning::PinAgainstPolicy { rule };
    let warnings = bench.warnings(video);
    assert!(warnings.contains(&against), "{warnings:?}");
    let above = half_a_cent();
    let needs = vec![RunNeed::Cost { above }, media_consent()];
    assert_eq!(bench.refused(None), (one_job(), needs));
    assert_eq!(bench.jobs(), [], "a refused Run submits nothing");

    let events = bench.run(Some(RunAcceptance {
        items: vec![media_consent()],
        ..at_most(one_job().usd)
    }));

    yielded(&events);
    assert_eq!(submitted(&events), [video]);
    let [job] = &bench.jobs()[..] else {
        panic!("expected one Job");
    };
    assert_eq!(job.ran_on.0, IMAGE_TO_VIDEO_ENDPOINT);
}

#[test]
fn a_pin_past_the_policy_still_needs_acceptance_in_process() {
    in_process(a_pin_past_the_policy_still_needs_acceptance);
}

#[test]
fn a_pin_past_the_policy_still_needs_acceptance_over_json_rpc() {
    over_json_rpc(a_pin_past_the_policy_still_needs_acceptance);
}

/// A changed pin does it here; a key that was set meanwhile does the same.
#[test]
fn what_was_agreed_for_one_endpoint_does_not_cover_the_one_a_later_run_goes_to() {
    let root = TestRoot::with_config(|config| {
        cloud(config);
        config.providers.test_provider.metered = true;
    });
    let mut studio = InProcess::new(&root.engine);
    let mut bench = Bench::sized(&mut studio, root.bundles(), "Lighthouse", (96, 96));
    let picture = bench.import_a_picture();
    let image = bench.source(picture);
    let video = bench.animate(image);
    let mut pin = |endpoint: &str| {
        bench.send(Command::PinEndpoint {
            project: bench.project,
            owner: bench.shot.into(),
            node: video,
            endpoint: Some(EndpointId(endpoint.to_owned())),
        });
        let agreed = Some(agreeing_to(&[media_consent()]));
        let (none, agreed) = (bench.refused(None).1, bench.start(agreed));
        (none, agreed)
    };

    let (needs, agreed) = pin(METERED_IMAGE_TO_VIDEO_ENDPOINT);
    let endpoint = EndpointId(METERED_IMAGE_TO_VIDEO_ENDPOINT.to_owned());
    let other = vec![RunNeed::MediaConsent {
        endpoint,
        terms: None,
    }];
    assert_eq!(needs, other);
    assert!(
        matches!(&agreed, Err(Error::AcceptanceRequired { needs, .. }) if *needs == other),
        "{agreed:?}"
    );

    let (needs, agreed) = pin(IMAGE_TO_VIDEO_ENDPOINT);
    assert_eq!(needs, [media_consent()]);
    assert_eq!(agreed, Ok(()));
}

fn a_job_of_unknown_fate_asks(studio: &mut dyn Studio, bundles: &Path) {
    let lost = format!("A lighthouse {LOSE_ANSWER_MARKER}");
    let mut bench = Bench::new(studio, bundles, "Lighthouse");
    let (prompt, video) = bench.film(&lost);
    let repeat = |job| RunNeed::RepeatUnknownJob {
        node: video,
        job: JobRecordId(job),
    };
    bench.run(None);
    assert_eq!(bench.jobs()[0].state, JobState::Unknown);

    assert_eq!(bench.refused(None), (one_job(), vec![repeat(1)]));
    assert_eq!(bench.jobs().len(), 1);

    // The user risks it, and the answer is lost again. What they agreed to
    // was the first Job and not this one.
    let first = agreeing_to(&[repeat(1)]);
    bench.run(Some(first.clone()));
    let both = vec![repeat(1), repeat(2)];
    assert_eq!(bench.refused(Some(first)), (one_job(), both.clone()));
    assert_eq!(bench.jobs().len(), 2);

    // Asking the Node for something else doesn't settle what it cost before.
    bench.set_text(prompt, "A lighthouse at dawn");
    assert_eq!(bench.refused(None), (one_job(), both.clone()));
    yielded(&bench.run(Some(agreeing_to(&both))));
    // Now that it has a result, only that very request asks.
    bench.set_text(prompt, "A lighthouse at noon");
    yielded(&bench.run(None));
    bench.set_text(prompt, &lost);
    assert_eq!(bench.refused(None), (one_job(), both));

    // A Job the user dismissed asks nothing more.
    let project = bench.project;
    let dismiss = |bench: &mut Bench, job| {
        let job = JobRecordId(job);
        let dismissed = bench.send(Command::DismissJob { project, job });
        assert_eq!(dismissed, Reply::JobDismissed { job });
    };
    dismiss(&mut bench, 1);
    assert_eq!(bench.refused(None), (one_job(), vec![repeat(2)]));
    dismiss(&mut bench, 2);
    bench.run(None);
}

#[test]
fn a_job_of_unknown_fate_asks_in_process() {
    in_process(a_job_of_unknown_fate_asks);
}

#[test]
fn a_job_of_unknown_fate_asks_over_json_rpc() {
    over_json_rpc(a_job_of_unknown_fate_asks);
}

#[test]
fn a_run_whose_cost_moved_above_the_accepted_maximum_is_refused_again() {
    let root = TestRoot::with_config(|config| config.providers.test_provider.metered = true);
    let mut studio = InProcess::new(&root.engine);
    // Square, which the metered Endpoint makes as it is.
    let mut bench = Bench::sized(&mut studio, root.bundles(), "Lighthouse", (96, 96));
    let (_, video) = bench.film("A lighthouse at dusk");
    bench.send(Command::PinEndpoint {
        project: bench.project,
        owner: bench.shot.into(),
        node: video,
        endpoint: Some(EndpointId(METERED_TEXT_TO_VIDEO_ENDPOINT.to_owned())),
    });
    let usd = |written: &str| written.parse::<Usd>().unwrap();
    // A script says what it will pay, below the threshold of $1.00.
    let ten_cents = at_most(usd("0.10"));
    let (new_cost, needs) = bench.refused(Some(at_most(usd("0.09"))));
    assert_eq!(new_cost, Estimate::exactly(usd("0.10")));
    let above = usd("0.09");
    assert_eq!(needs, [RunNeed::Cost { above }]);

    let two_seconds = Some(ParamValue::Rational(Rational::whole(2)));
    bench.send(Command::SetParam {
        project: bench.project,
        owner: bench.shot.into(),
        node: video,
        name: "duration".to_owned(),
        value: two_seconds,
    });
    let (new_cost, needs) = bench.refused(Some(ten_cents));
    assert_eq!(new_cost, Estimate::exactly(usd("0.20")));
    let above = usd("0.10");
    assert_eq!(needs, [RunNeed::Cost { above }]);
    assert_eq!(bench.jobs(), []);

    // It may also be more than the threshold, without being asked first.
    bench.ask_above(half_a_cent());
    yielded(&bench.run(Some(at_most(usd("0.20")))));
}

#[test]
fn what_is_cached_or_being_made_needs_no_acceptance() {
    let latency = Duration::from_millis(500);
    let root = TestRoot::with_config(|config| {
        cloud(config);
        config.providers.test_provider.latency = latency;
    });
    let mut studio = InProcess::new(&root.engine);
    let mut bench = Bench::new(&mut studio, root.bundles(), "Lighthouse");
    bench.ask_above(half_a_cent());
    let picture = bench.import_a_picture();
    let image = bench.source(picture);
    bench.animate(image);
    let accepted = RunAcceptance {
        items: vec![media_consent()],
        ..at_most(one_job().usd)
    };
    bench.start(Some(accepted)).unwrap();
    while !matches!(bench.studio.next_event(), Event::JobSubmitted { .. }) {}

    bench.start(None).expect("it joins the Job in flight");
    bench.finish();
    yielded(&bench.finish());
    let events = bench.run(None);

    yielded(&events);
    assert_eq!(submitted(&events), []);
    assert_eq!(bench.jobs().len(), 1);
}

/// `touch_up` hands on the image it is given, and `describe` says something
/// of it in text: Nodes between an import and an Endpoint.
struct HandOn;

impl Executor for HandOn {
    fn execute(&self, _: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        Ok(Values::from([(
            "image".to_owned(),
            inputs["image"].clone(),
        )]))
    }
}

struct Describe;

impl Executor for Describe {
    fn execute(&self, _: &ExecCtx<'_>, _: &Values) -> Result<Values, ExecError> {
        let text = Value::Text("Four quadrants".to_owned());
        Ok(Values::from([("text".to_owned(), text)]))
    }
}

/// The studio's own Node types and those two.
fn with_touch_up_and_describe() -> NodeRegistry {
    let mut node_types = studio_app::nodes::node_types();
    let mut add = |id, output, executor: Arc<dyn Executor>| {
        let descriptor = NodeTypeDescriptor {
            ordered_params: Vec::new(),
            ranges: BTreeMap::new(),
            id: NodeTypeId::new(id),
            version: NodeVersion::Native(1),
            inputs: vec![PortDecl::new("image", PortType::Image)],
            outputs: vec![output],
            params: BTreeMap::new(),
            added_params: BTreeSet::new(),
            reads_set: false,
            cost: CostClass::Cheap,
            capability: None,
        };
        node_types.register(descriptor, executor).unwrap();
    };
    add(
        "touch_up",
        PortDecl::new("image", PortType::Image),
        Arc::new(HandOn),
    );
    add(
        "describe",
        PortDecl::new("text", PortType::Text),
        Arc::new(Describe),
    );
    node_types
}

/// Prompts and what comes of them alone never ask, over a Node, a Take and
/// another Shot. What an import went into always does.
#[test]
fn media_derived_from_an_import_asks_however_indirectly_and_no_other() {
    let root = TestRoot::with_services(|services| {
        let mut config = common::config(services.cache_dir.clone());
        cloud(&mut config);
        let in_the_cloud = studio_app::build_services(&config).unwrap();
        services.providers = in_the_cloud.providers;
        services.node_types = Arc::new(with_touch_up_and_describe());
    });
    let mut studio = InProcess::new(&root.engine);
    let mut bench = Bench::new(&mut studio, root.bundles(), "Lighthouse");
    let endpoints = root.engine.services().providers.endpoints();
    for capability in [Capability::TextToImage, Capability::ImageToVideo] {
        // Nothing goes to the local ones, for want of a GPU.
        let offering = endpoints.iter().filter(|e| e.offers(capability));
        let mut offering = offering.filter(|e| !Z_IMAGE_TURBO.contains(&&*e.id.0));
        assert!(offering.clone().next().is_some());
        assert!(offering.all(|e| !e.local), "{capability} is in the cloud");
    }
    let touch_up = |bench: &mut Bench, image: PortRef| {
        let node = bench.add("touch_up", []);
        bench.connect(image, PortRef::new(node, "image"));
        PortRef::new(node, "image")
    };
    // The Shot's one Output Node is `image`: its Take, as an Asset.
    let kept = |bench: &mut Bench, image: &PortRef| {
        bench.set_output(image.node, true);
        let take = yielded(&bench.run(None));
        bench.set_output(image.node, false);
        bench.asset_of(take)
    };
    let picture = bench.import_a_picture();
    // Beside the graph, an import asks nothing.
    bench.source(picture);

    let prompt = bench.prompt("A lighthouse at dusk");
    let still = bench.add("text_to_image", []);
    bench.connect(PortRef::new(prompt, "text"), PortRef::new(still, "prompt"));
    let still = touch_up(&mut bench, PortRef::new(still, "image"));
    let generated = kept(&mut bench, &still);
    bench.animate(still);
    yielded(&bench.run(None));

    bench.new_shot();
    let again = bench.source(generated);
    bench.animate(again);
    yielded(&bench.run(None));

    // Now from the import: edited by a Node, and what a Take kept of that.
    bench.new_shot();
    let image = bench.source(picture);
    let edited = touch_up(&mut bench, image.clone());
    let derived = kept(&mut bench, &edited);
    bench.animate(edited);
    assert_eq!(bench.refused(None).1, [media_consent()]);

    bench.new_shot();
    let take = bench.source(derived);
    let edited_again = touch_up(&mut bench, take);
    let derived_again = kept(&mut bench, &edited_again);
    bench.new_shot();
    let take = bench.source(derived_again);
    bench.animate(take);
    assert_eq!(bench.refused(None).1, [media_consent()]);

    // A text about the import isn't media, but a still made from it derives
    // from the import.
    bench.new_shot();
    let image = bench.source(picture);
    let text = bench.add("describe", []);
    bench.connect(image, PortRef::new(text, "image"));
    let still = bench.add("text_to_image", []);
    bench.connect(PortRef::new(text, "text"), PortRef::new(still, "prompt"));
    let still = PortRef::new(still, "image");
    let described = kept(&mut bench, &still);
    bench.animate(still);
    assert_eq!(bench.refused(None).1, [media_consent()]);

    let assets = bench.assets();
    let users: Vec<_> = assets
        .iter()
        .filter(|a| a.user_media)
        .map(|a| a.id)
        .collect();
    assert_eq!(users, [picture, derived, derived_again, described]);
}

/// A Run in a new project that needs only consent to its Endpoint. Says
/// whether it asked.
fn asks_for_consent(root: &TestRoot, name: &str, acceptance: Option<RunAcceptance>) -> bool {
    let mut studio = InProcess::new(&root.engine);
    let mut bench = Bench::new(&mut studio, root.bundles(), name);
    let picture = bench.import_a_picture();
    let image = bench.source(picture);
    bench.animate(image);
    match bench.start(acceptance) {
        Ok(()) => {
            yielded(&bench.finish());
            false
        }
        Err(Error::AcceptanceRequired { needs, .. }) => {
            assert_eq!(needs, [media_consent()]);
            true
        }
        Err(other) => panic!("{other}"),
    }
}

/// So that every Run of [`asks_for_consent`] submits a Job of its own.
fn forget_results(root: &TestRoot) {
    for folder in ["nodes", "blobs"] {
        std::fs::remove_dir_all(root.cache_dir().join(folder)).unwrap();
    }
}

#[test]
fn consent_is_remembered_after_a_restart_and_only_from_a_run_that_started() {
    let root = TestRoot::with_config(cloud);
    let consent = agreeing_to(&[media_consent()]);
    let too_little = RunAcceptance {
        max_cost_usd: Some(half_a_cent()),
        ..consent.clone()
    };
    {
        let mut studio = InProcess::new(&root.engine);
        let mut bench = Bench::new(&mut studio, root.bundles(), "Refused");
        let picture = bench.import_a_picture();
        let image = bench.source(picture);
        bench.animate(image);
        assert_eq!(bench.refused(Some(too_little)).1.len(), 2);
    }
    assert!(asks_for_consent(&root, "One", None), "that Run never ran");

    assert!(!asks_for_consent(&root, "Two", Some(consent)));
    let root = root.restart_with(cloud);
    forget_results(&root);

    assert!(!asks_for_consent(&root, "Three", None));
}

#[test]
fn a_consent_file_that_cannot_be_used_asks_again_and_stops_no_run() {
    let root = TestRoot::with_config(cloud);
    let file = root.engine.services().consents_file.clone();
    let consent = agreeing_to(&[media_consent()]);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "{ damaged").unwrap();
    assert!(asks_for_consent(&root, "One", None));
    assert!(!asks_for_consent(&root, "Two", Some(consent.clone())));
    forget_results(&root);
    assert!(!asks_for_consent(&root, "Three", None), "it was repaired");

    // Where nothing can be written, the Run goes on and the next one asks.
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    forget_results(&root);
    assert!(!asks_for_consent(&root, "Four", Some(consent)));
    forget_results(&root);
    assert!(asks_for_consent(&root, "Five", None));
}

/// A cached result needs no acceptance. Should it turn out to be damaged,
/// the Run that relied on it must not pay for another unasked.
#[test]
fn a_run_never_submits_what_it_would_have_had_to_ask_for() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    Bench::new(&mut studio, root.bundles(), "Pilot").film_and_run();
    let blobs = files_under(&root.cache_dir().join("blobs"));
    assert_eq!(blobs.len(), 1, "{blobs:?}");
    std::fs::write(&blobs[0], b"not the bytes its name hashes").unwrap();
    let mut sequel = Bench::new(&mut studio, root.bundles(), "Sequel");
    sequel.ask_above(half_a_cent());
    let (_, video) = sequel.film("A lighthouse at dusk");

    let events = sequel.run(None);

    let NodeOutcome::Failed { reason, .. } = &outcomes(&events)[&video] else {
        panic!("expected a failure, got {events:#?}");
    };
    assert!(reason.contains("$0.01, above $0.005"), "{reason}");
    assert_eq!(sequel.jobs(), []);
    let above = half_a_cent();
    assert_eq!(sequel.refused(None).1, [RunNeed::Cost { above }]);
    yielded(&sequel.run(Some(at_most(one_job().usd))));
}

impl Bench<'_> {
    fn film_and_run(&mut self) {
        self.film("A lighthouse at dusk");
        let events = self.run(None);
        let Some(Event::RunFinished { outcome, .. }) = events.last() else {
            unreachable!();
        };
        assert_eq!(*outcome, RunOutcome::Succeeded);
    }
}

/// What is spent once `jobs` Jobs count as their estimate, and the others
/// cost `actual_usd`.
fn spent(jobs: u64, actual_usd: Usd) -> Spend {
    Spend {
        actual_usd,
        estimated: Estimate::exactly(Usd::from_cents(jobs)),
    }
}

fn nothing_passes_the_budget(studio: &mut dyn Studio, bundles: &Path) {
    let mut bench = Bench::new(studio, bundles, "Lighthouse");
    let (prompt, video) = bench.film("A lighthouse at dusk");
    assert_eq!(bench.spend(), (Spend::default(), None));

    // Whatever is agreed, and before anything is asked.
    bench.set_policy(RoutingPolicy {
        budget: Some(half_a_cent()),
        confirm_threshold: Usd::ZERO,
        ..RoutingPolicy::default()
    });
    for acceptance in [None, Some(at_most(Usd::from_cents(100_000)))] {
        let refused = Error::OverBudget {
            budget: half_a_cent(),
            spent: Spend::default(),
            new_cost: one_job(),
        };
        assert_eq!(bench.start(acceptance), Err(refused));
    }
    assert_eq!(bench.jobs(), []);

    // A higher budget is the only way past it.
    let cent = Usd::from_cents(1);
    bench.set_budget(cent);
    assert_eq!(submitted(&bench.run(None)), [video]);
    assert_eq!(bench.spend(), (spent(1, Usd::ZERO), Some(cent)));
    bench.run(None);
    bench.set_text(prompt, &format!("A storm {}", charge_marker(0.004)));
    let refused = Error::OverBudget {
        budget: cent,
        spent: spent(1, Usd::ZERO),
        new_cost: one_job(),
    };
    assert_eq!(bench.start(None), Err(refused));

    // What a Provider reported counts apart from the estimates.
    let two = Usd::from_cents(2);
    bench.set_budget(two);
    yielded(&bench.run(None));
    let both = spent(1, "0.004".parse().unwrap());
    assert_eq!(bench.spend(), (both, Some(two)));

    // Undo takes the budget back, and no money.
    let project = bench.project;
    let mut undone = 0;
    while bench
        .studio
        .request(Request::new(Command::Undo { project }))
        .is_ok()
    {
        undone += 1;
        assert_eq!(bench.spend().0, both);
    }
    assert!(undone > 5, "all there was to undo");
    assert_eq!(bench.spend(), (both, None));
    assert_eq!(bench.jobs().len(), 2);
}

#[test]
fn nothing_passes_the_budget_in_process() {
    in_process(nothing_passes_the_budget);
}

#[test]
fn nothing_passes_the_budget_over_json_rpc() {
    over_json_rpc(nothing_passes_the_budget);
}

/// A pin passes the policy's reach and its cap on one Job, but not the budget.
#[test]
fn a_pinned_node_over_the_budget_is_refused() {
    let root = TestRoot::with_config(cloud);
    let mut studio = InProcess::new(&root.engine);
    let mut bench = Bench::new(&mut studio, root.bundles(), "Lighthouse");
    let (_, video) = bench.film("A lighthouse at dusk");
    bench.send(Command::SetNodeRouting {
        project: bench.project,
        owner: bench.shot.into(),
        node: video,
        model: Some(ModelId(MODEL.to_owned())),
        allow_other_models: false,
    });
    let within = |budget| RoutingPolicy {
        reach: Reach::LocalOnly,
        per_job_cap: Some(half_a_cent()),
        budget: Some(budget),
        ..RoutingPolicy::default()
    };

    bench.set_policy(within(half_a_cent()));
    let refused = Error::OverBudget {
        budget: half_a_cent(),
        spent: Spend::default(),
        new_cost: one_job(),
    };
    assert_eq!(bench.start(Some(at_most(one_job().usd))), Err(refused));
    assert_eq!(bench.jobs(), []);

    bench.set_policy(within(one_job().usd));
    assert_eq!(submitted(&bench.run(None)), [video]);
}

#[test]
fn a_run_refused_by_the_budget_records_no_consent() {
    let root = TestRoot::with_config(cloud);
    {
        let mut studio = InProcess::new(&root.engine);
        let mut bench = Bench::new(&mut studio, root.bundles(), "Refused");
        let picture = bench.import_a_picture();
        let image = bench.source(picture);
        bench.animate(image);
        bench.set_budget(Usd::ZERO);
        let refused = bench.start(Some(agreeing_to(&[media_consent()])));
        assert!(
            matches!(refused, Err(Error::OverBudget { .. })),
            "{refused:?}"
        );
    }

    assert!(asks_for_consent(&root, "One", None));
}

/// Two Shots of a project, each a still and then a video that starts on it.
/// Each fits the budget as it starts, and both together don't.
#[test]
fn runs_at_the_same_time_stop_at_the_budget_they_share() {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.latency = Duration::from_secs(1);
    });
    let mut studio = InProcess::new(&root.engine);
    let mut bench = Bench::new(&mut studio, root.bundles(), "Lighthouse");
    let budget = Usd::from_cents(3);
    bench.set_budget(budget);
    let shots = ["A lighthouse", "A storm"].map(|text| {
        bench.new_shot();
        let prompt = bench.prompt(text);
        let still = bench.add("text_to_image", []);
        bench.connect(PortRef::new(prompt, "text"), PortRef::new(still, "prompt"));
        bench.animate(PortRef::new(still, "image"));
        bench.shot
    });

    for shot in shots {
        bench.shot = shot;
        bench.start(None).unwrap();
    }
    let events = [bench.finish(), bench.finish()].concat();

    let ended: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::RunFinished { outcome, .. } => Some(outcome),
            _ => None,
        })
        .collect();
    let stopped = ended.iter().filter(|outcome| {
        matches!(outcome, RunOutcome::Failed { reason, .. }
            if reason.contains("its Job was not submitted")
                && reason.contains("$0.03 of the project's budget of $0.03"))
    });
    assert_eq!(stopped.count(), 1, "{ended:?}");
    assert!(ended.contains(&&RunOutcome::Succeeded), "{ended:?}");
    assert_eq!(bench.spend(), (spent(3, Usd::ZERO), Some(budget)));
}
