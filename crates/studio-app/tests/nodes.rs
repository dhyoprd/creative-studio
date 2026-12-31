//! Ticket #51: the Asset source and Test Tint Node types, and partial Runs,
//! through the in-process Command/Event API of the test composition root.

mod common;

use std::path::{Path, PathBuf};

use common::jobs::decode;
use common::shot::{Shot, outcomes, submitted, until_finished, yielded};
use common::{TestRoot, blob};
use studio_core::api::{Command, Event, NodeOutcome, Reply, RunOutcome};
use studio_core::{
    AssetId, CompileError, Error, Frame, MediaSpec, NodeId, ParamKind, ParamValue, PixelFormat,
    ProjectId, Rational, ShotId,
};

const EXECUTED: NodeOutcome = NodeOutcome::Executed;
const MEMORY_HIT: NodeOutcome = NodeOutcome::MemoryHit;

/// The MediaReader contract suite's fixtures, shared with `studio-media`.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures")
        .join(name)
}

/// A project with one empty unplaced Shot.
struct Bench {
    root: TestRoot,
    project: ProjectId,
    bundle: PathBuf,
    shot: ShotId,
}

impl Bench {
    fn new() -> Bench {
        let root = TestRoot::new();
        let (project, bundle, _) = root.create("Pilot", "");
        let shot = root.create_shot(project, None, "Lighthouse").unwrap();
        Bench {
            root,
            project,
            bundle,
            shot,
        }
    }

    fn import(&self, name: &str) -> AssetId {
        self.root.import(self.project, fixture(name))
    }

    /// An Asset source Node outputting `asset`.
    fn source(&self, asset: AssetId) -> NodeId {
        self.root.add_node(
            self.project,
            self.shot,
            "asset_source",
            [("asset", ParamValue::Asset(asset))],
        )
    }

    /// A Test Tint Node fed by `source`.
    fn tint(&self, source: NodeId) -> NodeId {
        let tint = self.root.add_node(self.project, self.shot, "test_tint", []);
        self.root
            .connect(self.project, self.shot, (source, "media"), (tint, "frames"));
        tint
    }

    fn set_output(&self, node: NodeId) {
        self.root.set_output(self.project, self.shot, node);
    }

    /// Runs the whole Shot and returns every event up to its Run finishing.
    fn run(&self) -> Vec<Event> {
        let events = self.root.engine.subscribe();
        let run = self.root.run(self.project, self.shot, None).unwrap();
        until_finished(&events, run)
    }

    /// The blob of each Asset of the Shot's selected Take, as hex.
    fn take_blobs(&self) -> Vec<String> {
        let (takes, selected) = match self
            .root
            .send(Command::ListTakes {
                project: self.project,
                owner: self.shot.into(),
            })
            .unwrap()
        {
            Reply::Takes { takes, selected } => (takes, selected),
            other => panic!("expected Takes, got {other:?}"),
        };
        let take = takes
            .iter()
            .find(|t| Some(t.id) == selected)
            .expect("a Take");
        let assets = self.root.snapshot(self.project).project.assets;
        take.outputs
            .iter()
            .map(|output| {
                let asset = assets.iter().find(|a| a.id == output.asset).unwrap();
                asset.blob.to_hex()
            })
            .collect()
    }

    /// The spec and frames of the one Asset of the selected Take, decoded.
    fn take_frames(&self) -> (MediaSpec, Vec<Frame>) {
        let [hash] = self.take_blobs().try_into().expect("one Take Asset");
        decode(&blob(&self.bundle, &hash), PixelFormat::Rgb8)
    }

    fn asset_blob(&self, asset: AssetId) -> String {
        let assets = self.root.snapshot(self.project).project.assets;
        assets.iter().find(|a| a.id == asset).unwrap().blob.to_hex()
    }
}

#[test]
fn an_asset_source_outputs_the_imported_assets_media() {
    let bench = Bench::new();
    let asset = bench.import("counter-vp9.webm");
    let source = bench.source(asset);
    bench.set_output(source);

    let events = bench.run();

    assert_eq!(outcomes(&events), [(source, EXECUTED)].into());
    yielded(&events);
    assert_eq!(bench.take_blobs(), [bench.asset_blob(asset)]);
}

#[test]
fn compile_reports_an_unknown_asset_alongside_the_other_errors() {
    let bench = Bench::new();
    let source = bench.source(AssetId(99));
    let unfed = bench
        .root
        .add_node(bench.project, bench.shot, "text_to_video", []);

    let compiled = bench.root.send(Command::Compile {
        project: bench.project,
        owner: bench.shot.into(),
    });

    assert_eq!(
        compiled,
        Err(Error::GraphInvalid {
            owner: bench.shot.into(),
            errors: vec![
                CompileError::UnknownAsset {
                    node: source,
                    asset: AssetId(99),
                },
                CompileError::UnconnectedInput {
                    node: unfed,
                    port: "prompt".into(),
                },
            ],
        })
    );
}

/// What Test Tint makes of an RGB frame: red kept, green and blue halved.
fn tinted(frame: &Frame) -> Vec<u8> {
    frame
        .data
        .chunks(3)
        .flat_map(|p| [p[0], p[1] / 2, p[2] / 2])
        .collect()
}

#[test]
fn compile_reports_an_unset_or_mistyped_asset_param_once() {
    let bench = Bench::new();
    let unset = bench
        .root
        .add_node(bench.project, bench.shot, "asset_source", []);
    let mistyped = bench.root.add_node(
        bench.project,
        bench.shot,
        "asset_source",
        [("asset", ParamValue::Integer(1))],
    );

    let compiled = bench.root.send(Command::Compile {
        project: bench.project,
        owner: bench.shot.into(),
    });

    assert_eq!(
        compiled,
        Err(Error::GraphInvalid {
            owner: bench.shot.into(),
            errors: vec![
                CompileError::NoAsset {
                    node: unset,
                    param: "asset".into(),
                },
                CompileError::MistypedParam {
                    node: mistyped,
                    param: "asset".into(),
                    expected: ParamKind::Asset,
                    actual: ParamKind::Integer,
                },
            ],
        })
    );
}

#[test]
fn test_tint_transforms_every_frame_of_a_video() {
    let bench = Bench::new();
    let source = bench.source(bench.import("counter-vp9.webm"));
    let tint = bench.tint(source);
    bench.set_output(tint);

    let events = bench.run();

    assert_eq!(
        outcomes(&events),
        [(source, EXECUTED), (tint, EXECUTED)].into()
    );
    yielded(&events);
    let (_, original) = decode(&fixture("counter-vp9.webm"), PixelFormat::Rgb8);
    let (spec, frames) = bench.take_frames();
    let MediaSpec::Video(video) = &spec else {
        panic!("expected a video, got {spec:?}");
    };
    assert_eq!(video.codec, "ffv1");
    assert_eq!(video.frame_rate, Rational::whole(24));
    assert_eq!(frames.len(), 24);
    for (index, (frame, original)) in frames.iter().zip(&original).enumerate() {
        assert_eq!(frame.data, tinted(original), "frame {index}");
    }
}

#[test]
fn test_tint_makes_a_still_of_a_still() {
    let bench = Bench::new();
    let source = bench.source(bench.import("quadrants.png"));
    let tint = bench.tint(source);
    bench.set_output(tint);

    yielded(&bench.run());

    let (_, original) = decode(&fixture("quadrants.png"), PixelFormat::Rgb8);
    let (spec, frames) = bench.take_frames();
    assert!(matches!(spec, MediaSpec::Image(_)), "{spec:?}");
    let [frame] = frames.try_into().expect("one frame");
    assert_eq!(frame.data, tinted(&original[0]));
}

#[test]
fn test_tint_outputs_stay_in_the_memory_tier() {
    let bench = Bench::new();
    let source = bench.source(bench.import("counter-vp9.webm"));
    let tint = bench.tint(source);
    bench.set_output(tint);
    let take = yielded(&bench.run());

    let again = bench.run();

    assert_eq!(
        outcomes(&again),
        [(source, MEMORY_HIT), (tint, MEMORY_HIT)].into()
    );
    assert_eq!(yielded(&again), take);

    bench.root.apply_session(Command::CloseProject {
        project: bench.project,
    });
    let (project, _) = bench.root.open(&bench.bundle).unwrap();
    let reopened = Bench { project, ..bench };

    let events = reopened.run();

    assert_eq!(
        outcomes(&events),
        [(source, EXECUTED), (tint, EXECUTED)].into()
    );
    assert_eq!(yielded(&events), take);
}

/// How a finished Run ended and what Take it yielded.
fn ended(events: &[Event]) -> (RunOutcome, Option<studio_core::TakeId>) {
    match events.last() {
        Some(Event::RunFinished { outcome, take, .. }) => (outcome.clone(), *take),
        other => panic!("expected a finished Run, got {other:?}"),
    }
}

/// What a Run's `run_started` said it would cost.
fn est_cost(events: &[Event]) -> f32 {
    match events.first() {
        Some(Event::RunStarted { est_cost_usd, .. }) => *est_cost_usd,
        other => panic!("expected a started Run, got {other:?}"),
    }
}

#[test]
fn a_partial_run_executes_only_the_targets_and_their_ancestors_and_yields_no_take() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let revision = root.snapshot(shot.project).revision;

    let (_, events) = shot.run_targets_to_end(&[shot.prompt]);

    assert_eq!(outcomes(&events), [(shot.prompt, EXECUTED)].into());
    assert_eq!(submitted(&events), []);
    assert_eq!(est_cost(&events), 0.0);
    assert_eq!(ended(&events), (RunOutcome::Succeeded, None));
    assert_eq!(shot.takes(), (Vec::new(), None));
    assert_eq!(root.snapshot(shot.project).revision, revision);
}

#[test]
fn a_partial_run_that_completes_some_output_nodes_yields_no_take() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let (prompt, video) = shot.add_branch("A harbour at night");

    let (_, events) = shot.run_targets_to_end(&[video]);

    assert_eq!(
        outcomes(&events),
        [(prompt, EXECUTED), (video, EXECUTED)].into()
    );
    assert_eq!(submitted(&events), [video]);
    assert_eq!(ended(&events), (RunOutcome::Succeeded, None));
    assert_eq!(shot.takes(), (Vec::new(), None));

    // What it made is cached for the Run of the rest.
    let (_, events) = shot.run_to_end();
    assert_eq!(submitted(&events), [shot.video]);
    yielded(&events);
}

#[test]
fn a_partial_run_that_completes_the_output_nodes_yields_a_take() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    // Downstream of the Output Node, so not needed for the Take.
    let tint = root.add_node(shot.project, shot.shot, "test_tint", []);
    root.connect(
        shot.project,
        shot.shot,
        (shot.video, "video"),
        (tint, "frames"),
    );

    let (_, events) = shot.run_targets_to_end(&[shot.video]);

    assert_eq!(
        outcomes(&events),
        [(shot.prompt, EXECUTED), (shot.video, EXECUTED)].into()
    );
    let take = yielded(&events);
    assert_eq!(shot.takes().1, Some(take));
}

#[test]
fn a_partial_run_of_no_targets_runs_nothing() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);

    let (_, events) = shot.run_targets_to_end(&[]);

    assert_eq!(outcomes(&events), [].into());
    assert_eq!(submitted(&events), []);
    assert_eq!(ended(&events), (RunOutcome::Succeeded, None));
}

#[test]
fn running_a_target_that_does_not_exist_is_refused() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let events = root.engine.subscribe();

    let refused = shot.run_targets(&[shot.prompt, NodeId(99)]);

    assert_eq!(refused, Err(Error::NodeNotFound { node: NodeId(99) }));
    assert!(events.try_recv().is_err(), "nothing started");
}
