//! Ticket #113: a Node pinned to a Model or to one Endpoint keeps to it,
//! whatever the Routing Policy prefers, and compile says what that goes
//! against, and when the Node's last result came from another Endpoint. In
//! process and over JSON-RPC against the real `studio-app --headless`.

mod common;

use std::path::Path;

use common::TestRoot;
use common::headless::Headless;
use common::shot::Shot;
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Event, Mutation, Reply, Request};
use studio_core::{
    Capability, CompileError, CompileWarning, DagNode, EditRate, EndpointId, Error, Estimate,
    Format, ModelId, NodeId, NodePin, NodeTypeId, PortRef, ProjectId, ProviderId, RejectionReason,
    RoutingPolicy, RoutingPreset, ShotId, Usd,
};
use studio_ml::test_provider;

fn model(id: &str) -> ModelId {
    ModelId(id.to_owned())
}

fn endpoint(id: &str) -> EndpointId {
    EndpointId(id.to_owned())
}

/// A prompt feeding a still in a new project, as `studio` sees it.
struct Bench<'a> {
    studio: &'a mut dyn Studio,
    project: ProjectId,
    shot: ShotId,
    still: NodeId,
}

impl<'a> Bench<'a> {
    fn new(studio: &'a mut dyn Studio, bundles: &Path) -> Bench<'a> {
        let created = studio.request(Request::new(Command::CreateProject {
            path: bundles.to_owned(),
            name: "Lighthouse".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(128, 96).unwrap(),
        }));
        let Ok(Reply::Opened { project, .. }) = created else {
            panic!("expected Opened, got {created:?}");
        };
        studio.watch(project);
        let mut send = |command| {
            let reply = studio.request(Request::new(command)).unwrap();
            studio.next_event();
            reply
        };
        let created = send(Command::CreateShot {
            project,
            name: "Lighthouse".to_owned(),
            scene: None,
            index: None,
        });
        let Reply::ShotCreated { shot, .. } = created else {
            panic!("expected ShotCreated, got {created:?}");
        };
        let [prompt, still] = ["prompt", "text_to_image"].map(|node_type| {
            let added = send(Command::AddNode {
                project,
                owner: shot.into(),
                node_type: NodeTypeId::new(node_type),
                params: Default::default(),
            });
            match added {
                Reply::NodeAdded { node, .. } => node,
                other => panic!("expected NodeAdded, got {other:?}"),
            }
        });
        send(Command::Connect {
            project,
            owner: shot.into(),
            from: PortRef::new(prompt, "text"),
            to: PortRef::new(still, "prompt"),
        });
        Bench {
            studio,
            project,
            shot,
            still,
        }
    }

    /// Makes a change, and returns what the engine announces it as.
    fn change(&mut self, command: Command) -> Mutation {
        self.studio.request(Request::new(command)).unwrap();
        match self.studio.next_event() {
            Event::Changed { what, .. } => what,
            other => panic!("expected Changed, got {other:?}"),
        }
    }

    fn pin_model(&mut self, id: Option<&str>, allow_other_models: bool) -> Mutation {
        self.change(Command::SetNodeRouting {
            project: self.project,
            owner: self.shot.into(),
            node: self.still,
            model: id.map(model),
            allow_other_models,
        })
    }

    fn pin_endpoint(&mut self, id: Option<&str>) -> Mutation {
        self.change(Command::PinEndpoint {
            project: self.project,
            owner: self.shot.into(),
            node: self.still,
            endpoint: id.map(endpoint),
        })
    }

    fn undo(&mut self) {
        let project = self.project;
        self.change(Command::Undo { project });
    }

    fn redo(&mut self) {
        let project = self.project;
        self.change(Command::Redo { project });
    }

    /// The still's pin, and whether it allows other Models.
    fn routing(&mut self) -> (Option<NodePin>, bool) {
        let project = self.project;
        let snapshot = Request::new(Command::Snapshot { project });
        let snapshot = match self.studio.request(snapshot) {
            Ok(Reply::Snapshot { snapshot }) => snapshot,
            other => panic!("expected Snapshot, got {other:?}"),
        };
        let shot = snapshot.project.storyboard.shot(self.shot).unwrap();
        let still = shot.graph.node(self.still).unwrap();
        (still.pin.clone(), still.allow_other_models)
    }

    /// The still as compiled, or what is wrong with the graph.
    fn compile(&mut self) -> Result<DagNode, Vec<CompileError>> {
        let compile = Request::new(Command::Compile {
            project: self.project,
            owner: self.shot.into(),
        });
        match self.studio.request(compile) {
            Ok(Reply::Compiled { dag, .. }) => {
                let still = dag.nodes.into_iter().find(|node| node.id == self.still);
                Ok(still.unwrap())
            }
            Err(Error::GraphInvalid { errors, .. }) => Err(errors),
            other => panic!("expected Compiled, got {other:?}"),
        }
    }
}

fn a_node_has_one_pin_that_either_command_sets_and_undo_restores(
    studio: &mut dyn Studio,
    bundles: &Path,
) {
    const STILLS: &str = test_provider::TEXT_TO_IMAGE_ENDPOINT;
    let mut bench = Bench::new(studio, bundles);
    let to_model = |id| Some(NodePin::Model { model: model(id) });
    let to_endpoint = |id| Some(NodePin::Endpoint(endpoint(id)));
    assert_eq!(bench.routing(), (None, false), "other Models are off");

    let set = bench.pin_model(Some(test_provider::MODEL), true);
    assert_eq!(set, Mutation::SetNodeRouting);
    let by_model = (to_model(test_provider::MODEL), true);
    assert_eq!(bench.routing(), by_model);

    assert_eq!(bench.pin_endpoint(Some(STILLS)), Mutation::PinEndpoint);
    let by_endpoint = (to_endpoint(STILLS), true);
    assert_eq!(bench.routing(), by_endpoint, "it replaces the Model");

    bench.undo();
    assert_eq!(bench.routing(), by_model, "the Model is back");
    bench.undo();
    assert_eq!(bench.routing(), (None, false));
    bench.redo();
    bench.redo();
    assert_eq!(bench.routing(), by_endpoint);

    bench.pin_model(Some(test_provider::MODEL), false);
    assert_eq!(bench.routing(), (by_model.0.clone(), false));
    bench.undo();
    assert_eq!(bench.routing(), by_endpoint, "the Endpoint is back");
    bench.pin_endpoint(None);
    assert_eq!(bench.routing(), (None, true));
    bench.undo();
    bench.pin_model(None, false);
    assert_eq!(bench.routing(), (None, false), "it unpins it too");
}

#[test]
fn a_node_has_one_pin_that_either_command_sets_and_undo_restores_in_process() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);

    a_node_has_one_pin_that_either_command_sets_and_undo_restores(&mut studio, root.bundles());
}

#[test]
fn a_node_has_one_pin_that_either_command_sets_and_undo_restores_over_json_rpc() {
    let engine = Headless::start();

    a_node_has_one_pin_that_either_command_sets_and_undo_restores(
        &mut engine.client(),
        &engine.bundles(),
    );
}

fn a_pin_wins_over_the_policy_and_says_so(studio: &mut dyn Studio, bundles: &Path) {
    let mut bench = Bench::new(studio, bundles);
    let project = bench.project;
    let cap: Usd = "0.005".parse().unwrap();
    bench.change(Command::SetRoutingPolicy {
        project,
        policy: RoutingPolicy {
            per_job_cap: Some(cap),
            commercial_only: true,
            ..RoutingPolicy::default()
        },
    });
    let unpinned = bench.compile().unwrap_err();
    assert!(
        matches!(unpinned[..], [CompileError::NoEligibleEndpoint { .. }]),
        "{unpinned:?}"
    );

    bench.pin_model(Some(test_provider::MODEL), false);
    let pinned = bench.compile().unwrap();

    let estimate = Estimate::exactly("0.01".parse().unwrap());
    let against = |rule| CompileWarning::PinAgainstPolicy { rule };
    assert!(
        pinned
            .warnings
            .contains(&against(RejectionReason::OverJobCap { estimate, cap })),
        "{:?}",
        pinned.warnings
    );
    assert_eq!(pinned.cost, Some(estimate));

    bench.pin_model(Some("another-model"), false);
    assert_eq!(
        bench.compile().unwrap_err(),
        [CompileError::PinnedModelRuledOut {
            node: bench.still,
            model: model("another-model"),
            capability: Capability::TextToImage,
            rejected: Vec::new(),
        }]
    );

    let no_policy = RoutingPolicy::default();
    bench.change(Command::SetRoutingPolicy {
        project,
        policy: no_policy,
    });
    bench.pin_model(Some("another-model"), true);
    let pinned = model("another-model");
    assert_eq!(
        bench.compile().unwrap().warnings,
        [CompileWarning::OtherModel { pinned }]
    );
}

#[test]
fn a_pin_wins_over_the_policy_and_says_so_in_process() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);

    a_pin_wins_over_the_policy_and_says_so(&mut studio, root.bundles());
}

#[test]
fn a_pin_wins_over_the_policy_and_says_so_over_json_rpc() {
    let engine = Headless::start();

    a_pin_wins_over_the_policy_and_says_so(&mut engine.client(), &engine.bundles());
}

fn what_a_node_may_be_pinned_to_is_listed(studio: &mut dyn Studio, bundles: &Path) {
    const STILLS: &str = test_provider::TEXT_TO_IMAGE_ENDPOINT;
    let mut bench = Bench::new(studio, bundles);
    let (project, cap) = (bench.project, "0.005".parse().unwrap());
    bench.change(Command::SetRoutingPolicy {
        project,
        policy: RoutingPolicy {
            per_job_cap: Some(cap),
            ..RoutingPolicy::default()
        },
    });
    let list = |bench: &mut Bench<'_>, node| {
        let list = Command::ListNodeEndpoints {
            project: bench.project,
            owner: bench.shot.into(),
            node,
        };
        bench.studio.request(Request::new(list))
    };
    // The cap leaves the Node no Endpoint, so its Shot doesn't compile.
    let still = bench.still;
    let Ok(Reply::NodeEndpoints { endpoints, models }) = list(&mut bench, still) else {
        panic!("expected NodeEndpoints");
    };

    let of_test = endpoints
        .iter()
        .find(|c| c.endpoint.id.0 == STILLS)
        .unwrap();
    let estimate = Estimate::exactly("0.01".parse().unwrap());
    assert_eq!(of_test.cost, Some(estimate));
    assert_eq!(
        of_test.against,
        [RejectionReason::OverJobCap { estimate, cap }]
    );
    assert_eq!(of_test.ruled_out, []);
    // fal has no key here, which no pin wins over.
    let of_fal = endpoints
        .iter()
        .find(|c| c.endpoint.id.0 == "fal-ai/z-image/turbo");
    let provider = ProviderId("fal".to_owned());
    assert_eq!(
        of_fal.unwrap().ruled_out,
        [RejectionReason::KeyMissing { provider }]
    );
    for choice in &models {
        let means = (choice.model.0 == test_provider::MODEL).then(|| endpoint(STILLS));
        assert_eq!(choice.endpoint, means, "{:?}", choice.model);
    }

    bench.pin_model(Some(test_provider::MODEL), false);
    let pinned = bench.compile().unwrap();
    assert_eq!(pinned.endpoint.map(|e| e.id), Some(endpoint(STILLS)));
    let listed = list(&mut bench, still);
    assert_eq!(listed, Ok(Reply::NodeEndpoints { endpoints, models }));
    let node = NodeId(99);
    assert_eq!(list(&mut bench, node), Err(Error::NodeNotFound { node }));
}

#[test]
fn what_a_node_may_be_pinned_to_is_listed_in_process() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);

    what_a_node_may_be_pinned_to_is_listed(&mut studio, root.bundles());
}

#[test]
fn what_a_node_may_be_pinned_to_is_listed_over_json_rpc() {
    let engine = Headless::start();

    what_a_node_may_be_pinned_to_is_listed(&mut engine.client(), &engine.bundles());
}

/// The warnings of the Shot's video, and the Endpoint it goes to.
fn video_of(shot: &Shot<'_>) -> (Vec<CompileWarning>, String) {
    let compiled = shot.root.send(Command::Compile {
        project: shot.project,
        owner: shot.shot.into(),
    });
    let Ok(Reply::Compiled { dag, .. }) = compiled else {
        panic!("expected Compiled, got {compiled:?}");
    };
    let video = dag.nodes.into_iter().find(|node| node.id == shot.video);
    let video = video.unwrap();
    (video.warnings, video.endpoint.unwrap().id.0)
}

#[test]
fn a_node_says_when_its_last_job_went_to_another_endpoint_and_runs_all_the_same() {
    let (plain, metered) = (
        test_provider::ENDPOINT,
        test_provider::METERED_TEXT_TO_VIDEO_ENDPOINT,
    );
    let root = TestRoot::with_config(|config| config.providers.test_provider.metered = true);
    let shot = Shot::new(&root);
    let favour = |preset| {
        let policy = RoutingPolicy {
            preset,
            ..RoutingPolicy::default()
        };
        let project = shot.project;
        root.apply(Command::SetRoutingPolicy { project, policy })
            .unwrap();
    };
    let last = |warnings: &[CompileWarning]| {
        let mut rerouted = warnings.iter().filter_map(|warning| match warning {
            CompileWarning::Rerouted { last, cost } => Some((last.0.clone(), *cost)),
            _ => None,
        });
        let found = rerouted.next();
        assert_eq!(rerouted.next(), None);
        found
    };
    favour(RoutingPreset::Economy);
    let (warnings, on) = video_of(&shot);
    assert_eq!((last(&warnings), on.as_str()), (None, plain), "no Job yet");
    shot.run_to_end();
    assert_eq!(last(&video_of(&shot).0), None);

    favour(RoutingPreset::Quality);
    let (warnings, on) = video_of(&shot);
    assert_eq!(on, metered);
    let (from, cost) = last(&warnings).expect("it went elsewhere before");
    assert_eq!(from, plain);
    assert!(cost.usd > Usd::ZERO, "the new Endpoint's: {cost}");

    // A Job that fails made nothing, so the last result is still the first.
    shot.set_text(shot.prompt, test_provider::FAIL_MARKER);
    shot.run_to_end();
    assert_eq!(last(&video_of(&shot).0), Some((plain.to_owned(), cost)));

    shot.set_text(shot.prompt, "A lighthouse at dawn");
    shot.run_to_end();
    assert_eq!(last(&video_of(&shot).0), None, "it blocked nothing");
}
