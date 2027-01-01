//! Ticket #112: the project's Routing Policy decides which Endpoint a Node
//! gets, and compile says why not the others. Setting it is a mutation like
//! any other, in process and over JSON-RPC against the real `studio-app
//! --headless`; the presets choose between the test Provider's plain
//! Endpoints and its metered ones, which are better and dearer.

mod common;

use std::path::Path;

use common::TestRoot;
use common::fal::{
    ANIMATION_ENDPOINT as FAL_ANIMATIONS, BETTER_ENDPOINT as FAL_BETTER_STILLS,
    ENDPOINT as FAL_STILLS,
};
use common::headless::Headless;
use common::secrecy::{KEY, set};
use common::shot::{Shot, submitted, yielded};
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Event, Mutation, Reply, Request};
use studio_core::{
    Capability, CompileError, EditRate, EndpointId, Error, Estimate, ExecutionDag, Format,
    LimitUnmet, NodeTypeId, ParamValue, PortRef, Rational, Reach, Rejection, RejectionReason,
    Resolution, ResolutionChoice, Reuse, RoutingPolicy, RoutingPreset, Usd,
};
use studio_ml::local::Z_IMAGE_TURBO;
use studio_ml::test_provider;

/// Whether it is a build of Z-Image-Turbo for this machine.
fn needs_a_gpu(rejection: &Rejection) -> bool {
    Z_IMAGE_TURBO.contains(&&*rejection.endpoint.0)
}

/// Whether it says that its Endpoint is for Characters, Control Maps, a camera
/// that moves or driving audio, none of which a Node here has.
fn needs_more(rejection: &Rejection) -> bool {
    let more = [
        LimitUnmet::CharacterNeeded,
        LimitUnmet::ControlNeeded,
        LimitUnmet::CameraNeeded,
        LimitUnmet::DrivingAudioNeeded,
    ];
    let mut more = more
        .map(|unmet| RejectionReason::LimitUnmet { unmet })
        .into_iter();
    more.any(|reason| reason == rejection.reason)
}

/// A project's policy is replaced whole, travels in the snapshot, is undone
/// and redone, and a compile refused by it says which rule refused what.
fn a_policy_is_set_undone_and_explains_itself(studio: &mut dyn Studio, bundles: &Path) {
    let send = |studio: &mut dyn Studio, command| studio.request(Request::new(command));
    // Without it fal is ruled out, whatever the policy.
    send(studio, set("fal", KEY)).unwrap();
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
    let Ok(Reply::Opened { project, .. }) = created else {
        panic!("expected Opened, got {created:?}");
    };
    studio.watch(project);
    let policy = |studio: &mut dyn Studio| match send(studio, Command::Snapshot { project }) {
        Ok(Reply::Snapshot { snapshot }) => snapshot.project.routing_policy,
        other => panic!("expected Snapshot, got {other:?}"),
    };
    let what = |studio: &mut dyn Studio| match studio.next_event() {
        Event::Changed { what, .. } => what,
        other => panic!("expected Changed, got {other:?}"),
    };
    let rejected = |studio: &mut dyn Studio| {
        let listed = send(
            studio,
            Command::ListEndpoints {
                capability: Capability::TextToImage,
                project: Some(project),
            },
        );
        match listed {
            Ok(Reply::Endpoints {
                endpoints,
                rejected: Some(rejected),
                weights,
            }) => {
                assert_eq!(endpoints.len(), 8, "a rejected one is listed too");
                // Three need a GPU, which a test's engine has none of.
                let weights: Vec<_> = weights.iter().map(|w| &*w.endpoint.0).collect();
                assert_eq!(weights, Z_IMAGE_TURBO, "the others run on no weights");
                let (gpu, others): (Vec<_>, Vec<_>) = rejected.into_iter().partition(needs_a_gpu);
                assert_eq!(gpu.len(), 3, "{gpu:?}");
                let (ours, others): (Vec<_>, Vec<_>) = others.into_iter().partition(needs_more);
                assert!(ours.len() <= 2, "{ours:?}");
                others
            }
            other => panic!("expected Endpoints of a project, got {other:?}"),
        }
    };

    let given = policy(studio);
    assert_eq!(given.confirm_threshold, Usd::from_cents(100));
    assert_eq!(rejected(studio), []);

    let strict = RoutingPolicy {
        preset: RoutingPreset::Economy,
        reach: Reach::Offline,
        allowed_providers: None,
        commercial_only: true,
        per_job_cap: Some("0.005".parse().unwrap()),
        budget: Some(Usd::from_cents(2_000)),
        confirm_threshold: Usd::from_cents(250),
    };
    send(
        studio,
        Command::SetRoutingPolicy {
            project,
            policy: strict.clone(),
        },
    )
    .unwrap();
    assert_eq!(what(studio), Mutation::SetRoutingPolicy);
    assert_eq!(policy(studio), strict);

    let created = send(
        studio,
        Command::CreateShot {
            project,
            name: "Lighthouse".to_owned(),
            scene: None,
            index: None,
        },
    );
    let Ok(Reply::ShotCreated { shot, .. }) = created else {
        panic!("expected ShotCreated, got {created:?}");
    };
    let [prompt, still] = ["prompt", "text_to_image"].map(|node_type| {
        let added = send(
            studio,
            Command::AddNode {
                project,
                owner: shot.into(),
                node_type: NodeTypeId::new(node_type),
                params: Default::default(),
            },
        );
        match added {
            Ok(Reply::NodeAdded { node, .. }) => node,
            other => panic!("expected NodeAdded, got {other:?}"),
        }
    });
    send(
        studio,
        Command::Connect {
            project,
            owner: shot.into(),
            from: PortRef::new(prompt, "text"),
            to: PortRef::new(still, "prompt"),
        },
    )
    .unwrap();

    let mut refused = send(
        studio,
        Command::Compile {
            project,
            owner: shot.into(),
        },
    )
    .unwrap_err();

    if let Error::GraphInvalid { errors, .. } = &mut refused
        && let [CompileError::NoEligibleEndpoint { rejected, .. }] = &mut errors[..]
    {
        let all = rejected.len();
        rejected.retain(|r| !needs_a_gpu(r));
        assert_eq!(all, rejected.len() + 3, "those that need a GPU too");
    }
    let over_cap = Rejection {
        endpoint: EndpointId(test_provider::TEXT_TO_IMAGE_ENDPOINT.to_owned()),
        reason: RejectionReason::OverJobCap {
            estimate: Estimate::exactly("0.01".parse().unwrap()),
            cap: "0.005".parse().unwrap(),
        },
    };
    let in_the_cloud = |endpoint: &str| Rejection {
        endpoint: EndpointId(endpoint.to_owned()),
        reason: RejectionReason::OutOfReach {
            reach: Reach::Offline,
        },
    };
    let ruled_out = [
        in_the_cloud(common::fal::CHARACTERS_ENDPOINT),
        in_the_cloud(FAL_BETTER_STILLS),
        in_the_cloud(FAL_STILLS),
        in_the_cloud(common::fal::CONTROLLED_ENDPOINT),
        over_cap,
    ];
    assert_eq!(
        refused,
        Error::GraphInvalid {
            owner: shot.into(),
            errors: vec![CompileError::NoEligibleEndpoint {
                node: still,
                capability: Capability::TextToImage,
                rejected: ruled_out.to_vec(),
            }],
        }
    );
    assert_eq!(rejected(studio), ruled_out);

    // The wire, two Nodes, the Shot, then the policy.
    for _ in 0..5 {
        send(studio, Command::Undo { project }).unwrap();
    }
    assert_eq!(policy(studio), given);
    for _ in 0..5 {
        send(studio, Command::Redo { project }).unwrap();
    }
    assert_eq!(policy(studio), strict);
}

#[test]
fn a_policy_is_set_undone_and_explains_itself_in_process() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);

    a_policy_is_set_undone_and_explains_itself(&mut studio, root.bundles());
}

#[test]
fn a_policy_is_set_undone_and_explains_itself_over_json_rpc() {
    let engine = Headless::start();

    a_policy_is_set_undone_and_explains_itself(&mut engine.client(), &engine.bundles());
}

fn compile(shot: &Shot<'_>) -> (ExecutionDag, Reuse) {
    let compiled = shot.root.send(Command::Compile {
        project: shot.project,
        owner: shot.shot.into(),
    });
    match compiled {
        Ok(Reply::Compiled { dag, reuse }) => (dag, reuse),
        other => panic!("expected Compiled, got {other:?}"),
    }
}

/// The Endpoint the Shot's video is routed to.
fn chosen(shot: &Shot<'_>) -> String {
    let (dag, _) = compile(shot);
    let video = dag.nodes.iter().find(|node| node.id == shot.video).unwrap();
    video.endpoint.as_ref().unwrap().id.0.clone()
}

fn set_preset(shot: &Shot<'_>, preset: RoutingPreset) {
    shot.root
        .apply(Command::SetRoutingPolicy {
            project: shot.project,
            policy: RoutingPolicy {
                preset,
                ..RoutingPolicy::default()
            },
        })
        .unwrap();
}

#[test]
fn a_preset_changes_the_choice_and_leaves_the_takes_and_undo_restores_it() {
    let plain = test_provider::ENDPOINT;
    let metered = test_provider::METERED_TEXT_TO_VIDEO_ENDPOINT;
    let root = TestRoot::with_config(|config| config.providers.test_provider.metered = true);
    let shot = Shot::new(&root);
    set_preset(&shot, RoutingPreset::Economy);
    assert_eq!(chosen(&shot), plain);
    let (_, events) = shot.run_to_end();
    let take = yielded(&events);
    let before = shot.takes();

    set_preset(&shot, RoutingPreset::Quality);

    assert_eq!(chosen(&shot), metered);
    let (dag, reuse) = compile(&shot);
    assert_eq!(reuse.cached, [shot.prompt], "another Endpoint's result");
    let mut rejected = dag.nodes.iter().flat_map(|node| &node.rejected);
    let no_key = |reason: &RejectionReason| matches!(reason, RejectionReason::KeyMissing { .. });
    assert!(rejected.all(|r| no_key(&r.reason)), "but fal's {dag:#?}");
    assert_eq!(shot.takes(), before, "the Take stays, and stays selected");
    assert_eq!(before.1, Some(take));

    root.undo(shot.project).unwrap();

    assert_eq!(chosen(&shot), plain);
    assert_eq!(compile(&shot).1.new_cost.usd, Usd::ZERO, "it is cached");
    let (_, events) = shot.run_to_end();
    assert_eq!(submitted(&events), []);
    assert_eq!(yielded(&events), take);
}

/// Filters and presets hold for a still and for the video made from it as
/// they do for text to video.
#[test]
fn stills_and_animations_are_routed_by_the_policy_too() {
    let root = TestRoot::with_config(|config| config.providers.test_provider.metered = true);
    root.send(set("fal", KEY)).unwrap();
    let (project, _, _) = root.create("Pilot", "");
    let shot = root.create_shot(project, None, "Lighthouse").unwrap();
    let resolution = |short_side| Resolution::new(short_side).unwrap();
    let named = |short| ParamValue::Resolution(ResolutionChoice::Named(resolution(short)));
    let second = ParamValue::Rational(Rational::whole(1));
    let prompt = root.add_node(project, shot, "prompt", []);
    let still = root.add_node(project, shot, "text_to_image", [("resolution", named(192))]);
    let video = root.add_node(project, shot, "image_to_video", [("duration", second)]);
    root.connect(project, shot, (prompt, "text"), (still, "prompt"));
    root.connect(project, shot, (prompt, "text"), (video, "prompt"));
    root.connect(project, shot, (still, "image"), (video, "first_image"));
    // The still's and the video's Endpoint, each with what was ruled out.
    let routed = |policy: RoutingPolicy| {
        root.apply(Command::SetRoutingPolicy { project, policy })
            .unwrap();
        let dag = match root.send(Command::Compile {
            project,
            owner: shot.into(),
        }) {
            Ok(Reply::Compiled { dag, .. }) => dag,
            other => panic!("expected Compiled, got {other:?}"),
        };
        [still, video].map(|id| {
            let node = dag.nodes.iter().find(|node| node.id == id).unwrap();
            let endpoint = node.endpoint.as_ref().unwrap().id.0.clone();
            let mut rejected = node.rejected.clone();
            // A test's engine has none.
            rejected.retain(|r| !needs_a_gpu(r) && !needs_more(r));
            (endpoint, rejected)
        })
    };
    let favouring = |preset| RoutingPolicy {
        preset,
        ..RoutingPolicy::default()
    };
    let plain = [
        test_provider::TEXT_TO_IMAGE_ENDPOINT,
        test_provider::IMAGE_TO_VIDEO_ENDPOINT,
    ];
    let metered = [
        test_provider::METERED_TEXT_TO_IMAGE_ENDPOINT,
        test_provider::METERED_IMAGE_TO_VIDEO_ENDPOINT,
    ];
    let rejection = |id: &str, reason| Rejection {
        endpoint: EndpointId(id.to_owned()),
        reason,
    };
    // One of fal's Models makes no still as small as any here.
    let too_large = |asked| {
        let unmet = LimitUnmet::Resolution {
            asked: resolution(asked),
            offered: vec![resolution(1920), resolution(2160)],
        };
        rejection(FAL_BETTER_STILLS, RejectionReason::LimitUnmet { unmet })
    };
    let unfiltered = |[still, video]: [&str; 2]| {
        [
            (still.to_owned(), vec![too_large(192)]),
            (video.to_owned(), Vec::new()),
        ]
    };

    let quality = favouring(RoutingPreset::Quality);
    assert_eq!(routed(quality.clone()), unfiltered(metered));
    // Of the stills, fal's is the cheapest by far.
    assert_eq!(
        routed(favouring(RoutingPreset::Economy)),
        unfiltered([FAL_STILLS, plain[1]])
    );

    let cap: Usd = "0.10".parse().unwrap();
    let over = |id, estimate: &str| {
        let estimate = Estimate::exactly(estimate.parse().unwrap());
        rejection(id, RejectionReason::OverJobCap { estimate, cap })
    };
    let capped = routed(RoutingPolicy {
        per_job_cap: Some(cap),
        ..quality.clone()
    });
    // 192 by 341 pixels at $2.00 a million, 1080 by 1920 for a second at $1.50
    // a million, and on fal two seconds at $0.20 and four at $0.05, the least there
    // is of each.
    assert_eq!(
        capped,
        [
            (
                plain[0].to_owned(),
                vec![too_large(192), over(metered[0], "0.130944")]
            ),
            (
                plain[1].to_owned(),
                vec![
                    over("alibaba/wan-3.0/image-to-video", "0.40"),
                    over(FAL_ANIMATIONS, "0.20"),
                    over(metered[1], "3.1104"),
                ]
            ),
        ]
    );

    root.apply(Command::SetParam {
        project,
        owner: shot.into(),
        node: still,
        name: "resolution".to_owned(),
        value: Some(named(720)),
    })
    .unwrap();
    let unmet = LimitUnmet::Resolution {
        asked: resolution(720),
        offered: vec![resolution(96), resolution(192)],
    };
    let ruled_out = rejection(metered[0], RejectionReason::LimitUnmet { unmet });
    assert_eq!(
        routed(quality),
        [
            (plain[0].to_owned(), vec![too_large(720), ruled_out]),
            (metered[1].to_owned(), Vec::new()),
        ]
    );
}

#[test]
fn a_policy_outlives_the_engine() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");
    let policy = RoutingPolicy {
        preset: RoutingPreset::Local,
        per_job_cap: Some(Usd::from_cents(50)),
        ..RoutingPolicy::default()
    };
    root.apply(Command::SetRoutingPolicy {
        project,
        policy: policy.clone(),
    })
    .unwrap();

    let root = root.restart();
    let (project, _) = root.open(&bundle).unwrap();

    assert_eq!(root.snapshot(project).project.routing_policy, policy);
}
