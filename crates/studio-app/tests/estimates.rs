//! Ticket #111: real estimates. A generation Node is compiled to what its
//! Endpoint makes, and costed for that; and compile says what a Run would
//! newly cost. Its walk runs in process and over JSON-RPC against the real
//! `studio-app --headless`; the fitting runs against the test Provider's
//! metered Endpoints, which are priced and limited like a vendor's.

mod common;

use std::path::Path;

use common::TestRoot;
use common::headless::Headless;
use common::shot::{submitted, yielded};
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Event, Reply, Request};
use studio_core::{
    Asset, CompileError, CompileWarning, DagNode, EditRate, EndpointId, Error, Estimate,
    ExecutionDag, Format, LimitUnmet, MediaSpec, NodeId, NodeTypeId, ParamValue, PortRef,
    ProjectId, Rational, Resolution, ResolutionChoice, Reuse, ShotId, Usd,
};
use studio_ml::test_provider;

fn dollars(written: &str) -> Estimate {
    Estimate::exactly(written.parse().unwrap())
}

fn seconds(num: i64, den: u32) -> ParamValue {
    ParamValue::Rational(Rational::new(num, den).unwrap())
}

fn resolution(short_side: u32) -> ParamValue {
    let named = Resolution::new(short_side).unwrap();
    ParamValue::Resolution(ResolutionChoice::Named(named))
}

/// A Shot of a new project whose graph is a prompt, driven through the API.
struct Bench<'a> {
    studio: &'a mut dyn Studio,
    project: ProjectId,
    shot: ShotId,
    prompt: NodeId,
}

impl<'a> Bench<'a> {
    fn new(studio: &'a mut dyn Studio, bundles: &Path, (width, height): (u32, u32)) -> Bench<'a> {
        let created = studio.request(Request::new(Command::CreateProject {
            path: bundles.to_owned(),
            name: "Lighthouse".to_owned(),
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
            prompt: NodeId(0),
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
        let text = ParamValue::Text("A lighthouse at dusk".to_owned());
        bench.prompt = bench.add("prompt", [("text", text)]);
        bench
    }

    fn send(&mut self, command: Command) -> Reply {
        self.studio.request(Request::new(command)).unwrap()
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

    fn connect(&mut self, from: (NodeId, &str), to: (NodeId, &str)) {
        self.send(Command::Connect {
            project: self.project,
            owner: self.shot.into(),
            from: PortRef::new(from.0, from.1),
            to: PortRef::new(to.0, to.1),
        });
    }

    /// A generation Node fed by the prompt, pinned to `endpoint` if given.
    fn generate<const N: usize>(
        &mut self,
        node_type: &str,
        params: [(&str, ParamValue); N],
        endpoint: Option<&str>,
    ) -> NodeId {
        let node = self.add(node_type, params);
        self.connect((self.prompt, "text"), (node, "prompt"));
        if let Some(endpoint) = endpoint {
            self.send(Command::PinEndpoint {
                project: self.project,
                owner: self.shot.into(),
                node,
                endpoint: Some(EndpointId(endpoint.to_owned())),
            });
        }
        node
    }

    fn set(&mut self, node: NodeId, param: &str, value: ParamValue) {
        self.send(Command::SetParam {
            project: self.project,
            owner: self.shot.into(),
            node,
            name: param.to_owned(),
            value: Some(value),
        });
    }

    fn output(&mut self, node: NodeId) {
        self.send(Command::SetOutputNode {
            project: self.project,
            owner: self.shot.into(),
            node,
            output: true,
        });
    }

    fn try_compile(&mut self) -> Result<(ExecutionDag, Reuse), Error> {
        let compiled = self.studio.request(Request::new(Command::Compile {
            project: self.project,
            owner: self.shot.into(),
        }))?;
        match compiled {
            Reply::Compiled { dag, reuse } => Ok((dag, reuse)),
            other => panic!("expected Compiled, got {other:?}"),
        }
    }

    fn compile(&mut self) -> (ExecutionDag, Reuse) {
        self.try_compile().unwrap()
    }

    /// Runs the Shot, and returns every event of the Run.
    fn run(&mut self) -> Vec<Event> {
        self.send(Command::Run {
            project: self.project,
            owner: self.shot.into(),
            targets: None,
            acceptance: None,
        });
        let mut seen = Vec::new();
        while !matches!(seen.last(), Some(Event::RunFinished { .. })) {
            seen.push(self.studio.next_event());
        }
        seen
    }

    fn assets(&mut self) -> Vec<Asset> {
        let project = self.project;
        match self.send(Command::Snapshot { project }) {
            Reply::Snapshot { snapshot } => snapshot.project.assets,
            other => panic!("expected Snapshot, got {other:?}"),
        }
    }
}

fn node(dag: &ExecutionDag, id: NodeId) -> &DagNode {
    dag.nodes.iter().find(|node| node.id == id).unwrap()
}

/// What a Run newly costs falls to nothing once it has run, and only what an
/// edit changes is paid for again. The full cost and the Execution DAG don't
/// care what is cached.
fn the_new_cost_leaves_out_what_is_cached(studio: &mut dyn Studio, bundles: &Path) {
    let mut bench = Bench::new(studio, bundles, (128, 96));
    let still = bench.generate("text_to_image", [], None);
    let video = bench.generate("image_to_video", [("duration", seconds(1, 2))], None);
    bench.connect((still, "image"), (video, "first_image"));
    bench.output(video);
    let nominal = dollars("0.01");

    let (before, reuse) = bench.compile();

    assert_eq!(node(&before, bench.prompt).cost, None);
    assert_eq!(node(&before, still).cost, Some(nominal));
    assert_eq!(node(&before, video).cost, Some(nominal));
    assert_eq!(before.cost, dollars("0.02"));
    let nothing = Reuse {
        cached: Vec::new(),
        cached_outputs: Default::default(),
        in_flight: Vec::new(),
        new_cost: dollars("0.02"),
    };
    assert_eq!(reuse, nothing);

    assert_eq!(submitted(&bench.run()), [still, video]);
    let (after, reuse) = bench.compile();

    assert_eq!(after.nodes, before.nodes);
    assert_eq!(after.cost, before.cost);
    assert_eq!(reuse.cached, [bench.prompt, still, video]);
    assert_eq!(reuse.new_cost, dollars("0"));

    bench.set(video, "duration", seconds(1, 4));
    let (_, reuse) = bench.compile();
    assert_eq!(reuse.cached, [bench.prompt, still]);
    assert_eq!(reuse.new_cost, nominal);
    let project = bench.project;
    bench.send(Command::Undo { project });
    assert_eq!(bench.compile().1.new_cost, dollars("0"));
}

#[test]
fn the_new_cost_leaves_out_what_is_cached_in_process() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);

    the_new_cost_leaves_out_what_is_cached(&mut studio, root.bundles());
}

#[test]
fn the_new_cost_leaves_out_what_is_cached_over_json_rpc() {
    let engine = Headless::start();

    the_new_cost_leaves_out_what_is_cached(&mut engine.client(), &engine.bundles());
}

/// A cached result outlives the engine, and so does knowing of it. A result
/// kept only in memory is made again, for nothing.
#[test]
fn a_paid_result_is_still_free_after_a_restart() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    let mut bench = Bench::new(&mut studio, root.bundles(), (128, 96));
    let still = bench.generate("text_to_image", [], None);
    bench.output(still);
    bench.run();
    let (project, shot) = (bench.project, bench.shot);
    let bundle = root.bundles().join("Lighthouse.studio");
    root.apply_session(Command::CloseProject { project });
    let root = root.restart();
    let (project, _) = root.open(&bundle).unwrap();

    let compiled = root
        .send(Command::Compile {
            project,
            owner: shot.into(),
        })
        .unwrap();

    let Reply::Compiled { reuse, .. } = compiled else {
        panic!("expected Compiled, got {compiled:?}");
    };
    assert_eq!(reuse.cached, [still]);
    assert_eq!(reuse.new_cost, dollars("0"));
}

fn metered() -> TestRoot {
    TestRoot::with_config(|config| config.providers.test_provider.metered = true)
}

#[test]
fn a_node_is_costed_for_what_its_endpoint_makes_and_makes_it() {
    let root = metered();
    let mut studio = InProcess::new(&root.engine);
    // 4:5, which the Endpoint can't make.
    let mut bench = Bench::new(&mut studio, root.bundles(), (96, 120));
    let video = bench.generate(
        "text_to_video",
        [("duration", seconds(1, 2))],
        Some(test_provider::METERED_TEXT_TO_VIDEO_ENDPOINT),
    );
    bench.output(video);

    let (dag, reuse) = bench.compile();

    let compiled = node(&dag, video);
    let params = |name: &str| compiled.params.get(name).cloned();
    assert_eq!(params("duration"), Some(seconds(1, 1)));
    assert_eq!(params("resolution"), Some(resolution(96)));
    let square = Format::new(96, 96).unwrap();
    assert_eq!(params("frame_size"), Some(ParamValue::FrameSize(square)));
    assert_eq!(compiled.cost, Some(dollars("0.10")));
    assert_eq!(reuse.new_cost, dollars("0.10"));
    assert!(
        matches!(
            compiled.warnings[..],
            [
                CompileWarning::WiderAspect { .. },
                CompileWarning::LongerDuration { .. },
                // The pin passes over the plain Endpoint, which scores higher.
                CompileWarning::PinAgainstScore { ref best, cost },
            ] if best.0 == test_provider::ENDPOINT && cost == dollars("0.01")
        ),
        "{:?}",
        compiled.warnings
    );

    yielded(&bench.run());
    let assets = bench.assets();
    let [Asset { spec, .. }] = &assets[..] else {
        panic!("expected one Asset, got {assets:?}");
    };
    let MediaSpec::Video(made) = spec else {
        panic!("expected a video, got {spec:?}");
    };
    assert_eq!((made.width, made.height), (96, 96), "nothing is cropped");
    assert_eq!(made.duration, Rational::whole(1), "nothing is trimmed");

    // Asking for the second it made anyway is the same result.
    bench.set(video, "duration", seconds(1, 1));
    assert_eq!(bench.compile().1.new_cost, dollars("0"));
    // A finer one isn't, and costs what the table says.
    bench.set(video, "resolution", resolution(192));
    assert_eq!(bench.compile().1.new_cost, dollars("0.25"));
}

#[test]
fn a_named_resolution_the_endpoint_lacks_is_said_on_the_node() {
    let root = metered();
    let mut studio = InProcess::new(&root.engine);
    let mut bench = Bench::new(&mut studio, root.bundles(), (96, 96));
    let endpoint = test_provider::METERED_TEXT_TO_VIDEO_ENDPOINT;
    let video = bench.generate(
        "text_to_video",
        [("resolution", resolution(720))],
        Some(endpoint),
    );

    let refused = bench.try_compile().unwrap_err();

    let Error::GraphInvalid { errors, .. } = refused else {
        panic!("expected GraphInvalid, got {refused:?}");
    };
    let offered = [96, 192].map(|short| Resolution::new(short).unwrap());
    assert_eq!(
        errors,
        [CompileError::LimitUnmet {
            node: video,
            endpoint: EndpointId(endpoint.to_owned()),
            unmet: LimitUnmet::Resolution {
                asked: Resolution::new(720).unwrap(),
                offered: offered.into(),
            },
        }]
    );
}

#[test]
fn stills_are_priced_by_size_and_animations_by_size_and_length() {
    let root = metered();
    let mut studio = InProcess::new(&root.engine);
    let mut bench = Bench::new(&mut studio, root.bundles(), (100, 100));
    let still = bench.generate(
        "text_to_image",
        [],
        Some(test_provider::METERED_TEXT_TO_IMAGE_ENDPOINT),
    );
    let video = bench.generate(
        "image_to_video",
        [("duration", seconds(5, 4))],
        Some(test_provider::METERED_IMAGE_TO_VIDEO_ENDPOINT),
    );
    bench.connect((still, "image"), (video, "first_image"));

    let (dag, _) = bench.compile();

    // 192 × 192 pixels at $2.00 a million.
    assert_eq!(node(&dag, still).cost, Some(dollars("0.073728")));
    // 100 × 100 pixels for a second and a half at $1.50 a million.
    assert_eq!(node(&dag, video).cost, Some(dollars("0.0225")));
    assert_eq!(dag.cost, dollars("0.096228"));
    assert_eq!(dag.est_cost_usd, 0.096228);
    assert!(dag.cost.usd > Usd::ZERO);
}
