//! The `Executor` contract suite (ADR-0006, ADR-0019): what every executor
//! the composition root registers must do, checked one Node at a time
//! through core's `NodeHarness`, which runs a Node exactly as a Run does.
//! Each check is a function over a [`Subject`]; `contract_suite!` runs them
//! all against one. Later Node types add a line at the bottom.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use common::{TestRoot, files_under};
use studio_core::api::{Command, Reply};
use studio_core::{
    BlobHash, CameraMove, ColorMeta, ColorRange, Confidence, DagNode, ExecError, ExecutionDag,
    Frame, FrameRequest, FrameStreamId, Keypoint, MediaReader, MediaRef, Millionths, MoveDirection,
    NodeHarness, NodeId, NodeTypeId, ParamValue, PixelFormat, Point, PortRef, Pose, PoseTrack,
    PosesInFrame, PreviewSink, ProjectId, Rational, Resolution, ResolutionChoice, Services, Value,
    Values, YuvMatrix,
};
use studio_media::{Decoding, Reader};
use tempfile::TempDir;

/// How long the test Provider's Jobs take here: long enough that a Job
/// still runs when its Node is cancelled.
const JOB_LATENCY: Duration = Duration::from_secs(5);

/// One Node to check, as compiled, with the inputs it runs on.
pub struct Subject {
    pub root: Arc<TestRoot>,
    pub node: DagNode,
    pub inputs: Values,
    /// Each input's blob, which the harness's blob folder has to hold.
    pub blobs: Vec<(BlobHash, PathBuf)>,
    /// The same Node compiled in another project, so with the same key.
    pub twin: DagNode,
}

impl Subject {
    /// A harness over the root's `Services`, with a blob folder of its own.
    fn harness(&self) -> (NodeHarness, TempDir) {
        let blobs = tempfile::tempdir().expect("temporary blob folder");
        for (hash, file) in &self.blobs {
            let hex = hash.to_hex();
            let folder = blobs.path().join(&hex[..2]);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::copy(file, folder.join(hex)).unwrap();
        }
        let harness =
            NodeHarness::new(self.root.engine.services(), blobs.path()).expect("a Node harness");
        (harness, blobs)
    }
}

fn the_same_key_gives_the_same_output(subject: Subject) {
    assert_eq!(
        subject.node.key, subject.twin.key,
        "the twin has the same key"
    );
    let ((first, _a), (second, _b)) = (subject.harness(), subject.harness());
    let never = AtomicBool::new(false);

    // Side by side, so slow Jobs don't add up.
    let (once, again) = std::thread::scope(|scope| {
        let once = scope.spawn(|| first.execute(&subject.node, &subject.inputs, &never));
        let again = second.execute(&subject.twin, &subject.inputs, &never);
        (once.join().unwrap(), again)
    });

    let once = once.expect("the Node executes");
    assert_eq!(Ok(once), again);
}

fn a_cancelled_node_does_not_execute(subject: Subject) {
    let (harness, blobs) = subject.harness();
    let before = files_under(blobs.path());
    let cancelled = AtomicBool::new(true);

    let result = harness.execute(&subject.node, &subject.inputs, &cancelled);

    assert_eq!(result, Err(ExecError::Cancelled));
    assert_eq!(
        files_under(blobs.path()),
        before,
        "it leaves nothing behind"
    );
}

fn cancelling_a_running_node_stops_it_promptly(subject: Subject) {
    let (harness, blobs) = subject.harness();
    let before = files_under(blobs.path());
    let cancel = Arc::new(AtomicBool::new(false));
    let canceller = {
        let cancel = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            cancel.store(true, Ordering::SeqCst);
            Instant::now()
        })
    };

    let result = harness.execute(&subject.node, &subject.inputs, &cancel);

    let returned = Instant::now();
    let cancelled_at = canceller.join().unwrap();
    // An executor may finish before the cancel arrives, or be past the point
    // where it could still stop.
    if let Err(error) = result {
        assert_eq!(error, ExecError::Cancelled);
        assert_eq!(
            files_under(blobs.path()),
            before,
            "it leaves nothing behind"
        );
    }
    let late = returned.saturating_duration_since(cancelled_at);
    assert!(
        late < Duration::from_secs(1),
        "returned {late:?} after cancel"
    );
}

macro_rules! contract_suite {
    ($($name:ident => $subject:expr;)*) => {
        $(mod $name {
            use super::*;

            #[test]
            fn the_same_key_gives_the_same_output() {
                super::the_same_key_gives_the_same_output($subject);
            }

            #[test]
            fn a_cancelled_node_does_not_execute() {
                super::a_cancelled_node_does_not_execute($subject);
            }

            #[test]
            fn cancelling_a_running_node_stops_it_promptly() {
                super::cancelling_a_running_node_stops_it_promptly($subject);
            }
        })*
    };
}

/// The prompt-to-video graph in a new project of `root`, compiled.
fn compiled(root: &TestRoot, name: &str) -> (ExecutionDag, NodeId, NodeId) {
    let (project, _, _) = root.create(name, "");
    let shot = root.create_shot(project, None, "Lighthouse").unwrap();
    let add = |project: ProjectId, node_type: &str, params: BTreeMap<String, ParamValue>| match root
        .send(Command::AddNode {
            project,
            owner: shot.into(),
            node_type: NodeTypeId::new(node_type),
            params,
        })
        .unwrap()
    {
        Reply::NodeAdded { node, .. } => node,
        other => panic!("expected NodeAdded, got {other:?}"),
    };
    let text = ParamValue::Text("A lighthouse at dusk".to_owned());
    let prompt = add(
        project,
        "prompt",
        BTreeMap::from([("text".to_owned(), text)]),
    );
    let half_second = ParamValue::Rational(Rational::new(1, 2).unwrap());
    let video = add(
        project,
        "text_to_video",
        BTreeMap::from([("duration".to_owned(), half_second)]),
    );
    root.apply(Command::Connect {
        project,
        owner: shot.into(),
        from: PortRef::new(prompt, "text"),
        to: PortRef::new(video, "prompt"),
    })
    .unwrap();
    let Reply::Compiled { dag, .. } = root
        .send(Command::Compile {
            project,
            owner: shot.into(),
        })
        .unwrap()
    else {
        panic!("expected Compiled");
    };
    (dag, prompt, video)
}

/// The Node `node_of` picks from the compiled graph, and its twin from a
/// second project.
fn subject(node_of: fn(NodeId, NodeId) -> NodeId, inputs: Values) -> Subject {
    let root = Arc::new(TestRoot::with_config(|config| {
        config.providers.test_provider.latency = JOB_LATENCY;
    }));
    let pick = |(dag, prompt, video): (ExecutionDag, NodeId, NodeId)| {
        let id = node_of(prompt, video);
        dag.nodes.into_iter().find(|n| n.id == id).unwrap()
    };
    let node = pick(compiled(&root, "Pilot"));
    let twin = pick(compiled(&root, "Sequel"));
    Subject {
        root,
        node,
        inputs,
        blobs: Vec::new(),
        twin,
    }
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures")
        .join(name)
}

/// The video the per-frame Node types run on.
fn counter() -> PathBuf {
    fixture("counter-vp9.webm")
}

/// The video the Node types for sound run on.
fn clicks() -> PathBuf {
    fixture("clicks.mp4")
}

/// An Asset source of the imported `file` feeding the inputs `ports` of a
/// `node_type`, compiled in two projects, taking the Node `node_of` picks.
fn media_subject(
    file: &Path,
    (node_type, ports): (&str, &[&str]),
    node_of: fn(NodeId, NodeId) -> NodeId,
) -> Subject {
    let root = Arc::new(TestRoot::new());
    let compiled = |name: &str| {
        let (project, _, _) = root.create(name, "");
        let shot = root.create_shot(project, None, "Lighthouse").unwrap();
        let asset = ParamValue::Asset(root.import(project, file.to_owned()));
        let asset = [("asset", asset)];
        let source = root.add_node(project, shot, "asset_source", asset);
        let mapped = root.add_node(project, shot, node_type, []);
        for port in ports {
            root.connect(project, shot, (source, "media"), (mapped, port));
        }
        let Reply::Compiled { dag, .. } = root
            .send(Command::Compile {
                project,
                owner: shot.into(),
            })
            .unwrap()
        else {
            panic!("expected Compiled");
        };
        let id = node_of(source, mapped);
        dag.nodes.into_iter().find(|n| n.id == id).unwrap()
    };
    let (node, twin) = (compiled("Pilot"), compiled("Sequel"));
    Subject {
        root: root.clone(),
        node,
        inputs: Values::new(),
        blobs: Vec::new(),
        twin,
    }
}

fn asset_source() -> Subject {
    media_subject(&counter(), ("test_tint", &["frames"]), |source, _| source)
}

/// A `node_type`, given `file` on each of its inputs `ports`.
fn given(file: PathBuf, node_type: &str, ports: &[&str]) -> Subject {
    let mut subject = media_subject(&file, (node_type, ports), |_, mapped| mapped);
    let bytes = std::fs::read(&file).unwrap();
    let media = MediaRef {
        blob: BlobHash::of(&bytes),
        spec: Reader::new(Decoding::Software).probe(&file).unwrap(),
    };
    subject.blobs = vec![(media.blob, file)];
    let given = |port: &&str| ((*port).to_owned(), Value::Media(media.clone()));
    subject.inputs = ports.iter().map(given).collect();
    subject
}

/// Depth to mesh, which lifts a picture by itself: where it is light is near.
fn depth_to_mesh() -> Subject {
    let lighthouse = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lighthouse.png");
    given(lighthouse, "depth_to_mesh", &["image", "depth"])
}

/// A per-frame `node_type`, given the [`counter`] on its input `port`.
fn per_frame(node_type: &str, port: &str) -> Subject {
    let subject = given(counter(), node_type, &[port]);
    warm_up_previews(&subject.root);
    subject
}

/// Draw Skeleton over the [`counter`] video, with one person in every Frame.
fn draw_skeleton() -> Subject {
    let file = counter();
    let root = Arc::new(TestRoot::new());
    let compiled = |name: &str| {
        let (project, _, _) = root.create(name, "");
        let shot = root.create_shot(project, None, "Lighthouse").unwrap();
        let asset = ParamValue::Asset(root.import(project, file.clone()));
        let source = root.add_node(project, shot, "asset_source", [("asset", asset)]);
        let pose = root.add_node(project, shot, "pose", []);
        let skeleton = root.add_node(project, shot, "draw_skeleton", []);
        root.connect(project, shot, (source, "media"), (pose, "media"));
        root.connect(project, shot, (pose, "poses"), (skeleton, "poses"));
        root.connect(project, shot, (source, "media"), (skeleton, "media"));
        let Reply::Compiled { dag, .. } = root
            .send(Command::Compile {
                project,
                owner: shot.into(),
            })
            .unwrap()
        else {
            panic!("expected Compiled");
        };
        dag.nodes.into_iter().find(|n| n.id == skeleton).unwrap()
    };
    let (node, twin) = (compiled("Pilot"), compiled("Sequel"));
    let reader = Reader::new(Decoding::Software);
    let bytes = std::fs::read(&file).unwrap();
    let spec = reader.probe(&file).unwrap();
    let media = MediaRef {
        blob: BlobHash::of(&bytes),
        spec,
    };
    let mut stream = reader
        .open(&file, FrameRequest::new(PixelFormat::Rgb8))
        .unwrap();
    let mut pose_frames = Vec::new();
    let person = Pose::new(
        [Keypoint {
            at: Point::new(0.5, 0.5).unwrap(),
            confidence: Confidence::new(0.9).unwrap(),
        }; Pose::KEYPOINTS],
    );
    while let Some(frame) = stream.next_frame().unwrap() {
        pose_frames.push(PosesInFrame {
            pts: frame.pts,
            people: vec![person.clone()],
        });
    }
    let track = PoseTrack::new(pose_frames).unwrap();
    warm_up_previews(&root);
    Subject {
        root,
        node,
        inputs: Values::from([
            ("poses".to_owned(), Value::PoseTrack(track)),
            ("media".to_owned(), Value::Media(media.clone())),
        ]),
        blobs: vec![(media.blob, file)],
        twin,
    }
}

/// A `node_type` for sound, given the [`clicks`].
fn sound(node_type: &str) -> Subject {
    given(clicks(), node_type, &["audio"])
}

/// Shows one Frame, so that the GPU the first Preview opens is open. A cold
/// software adapter takes a while over that, and what the contract checks is
/// how soon an executor stops, not how soon the GPU starts.
fn warm_up_previews(root: &TestRoot) {
    let frame = Frame {
        pts: Rational::ZERO,
        width: 2,
        height: 2,
        format: PixelFormat::Rgb8,
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        },
        data: vec![0; 12],
    };
    let stream = root.previews.open_stream();
    root.previews.push(stream, &frame);
}

fn prompt() -> Subject {
    subject(|prompt, _| prompt, Values::new())
}

fn text_to_video() -> Subject {
    let prompt = Value::Text("A lighthouse at dusk".to_owned());
    subject(
        |_, video| video,
        Values::from([("prompt".to_owned(), prompt)]),
    )
}

/// A Shot with a simple-shape box 4 m ahead and a dollying camera, plus its
/// `set_source` Node.
fn staged_shot(
    root: &TestRoot,
    name: &str,
) -> (ProjectId, studio_core::ShotId, studio_core::AssetId, NodeId) {
    let (project, _, _) = root.create(name, "");
    let shot = root.create_shot(project, None, "Lighthouse").unwrap();
    let Reply::AssetKept { asset, .. } = root
        .send(Command::AddSimpleShape {
            project,
            shape: studio_core::SimpleShape::Box,
        })
        .unwrap()
    else {
        panic!("expected AssetKept");
    };
    root.send(Command::PlaceSetPiece {
        project,
        holder: studio_core::SetHolder::Shot(shot),
        asset,
        name: Some("Box".to_owned()),
        transform: studio_core::Transform {
            position: [
                Millionths::ZERO,
                Millionths::ZERO,
                Millionths::new(-4.0).unwrap(),
            ],
            ..studio_core::Transform::default()
        },
    })
    .unwrap();
    let dolly = CameraMove {
        direction: MoveDirection::DollyIn,
        amount: Millionths::new(1.0).unwrap(),
        start: Rational::ZERO,
        end: Rational::whole(1),
    };
    root.apply(Command::ApplyCameraMoves {
        project,
        shot,
        moves: vec![dolly],
    })
    .unwrap();
    let source = root.add_node(project, shot, "set_source", []);
    (project, shot, asset, source)
}

/// The Set source of a Shot whose camera moves and whose Set has a box,
/// compiled in two projects.
fn set_source() -> Subject {
    let root = Arc::new(TestRoot::new());
    let compiled = |name: &str| {
        let (project, shot, _, _) = staged_shot(&root, name);
        let Reply::Compiled { dag, .. } = root
            .send(Command::Compile {
                project,
                owner: shot.into(),
            })
            .unwrap()
        else {
            panic!("expected Compiled");
        };
        dag.nodes.into_iter().next().unwrap()
    };
    let (node, twin) = (compiled("Pilot"), compiled("Sequel"));
    Subject {
        root: root.clone(),
        node,
        inputs: Values::new(),
        blobs: Vec::new(),
        twin,
    }
}

/// A Set-rendering Node (`render_set` or `render_set_still`) filming a
/// simple-shape box along a moving camera, compiled in two projects. Its pictures are
/// small, as the contract checks that it stops between them, and not how fast a
/// software adapter draws one.
fn render_set_like<const N: usize>(node_type: &str, params: [(&str, ParamValue); N]) -> Subject {
    let root = Arc::new(TestRoot::new());
    let compiled = |name: &str| {
        let (project, shot, asset, source) = staged_shot(&root, name);
        let rendered = root.add_node(project, shot, node_type, params.clone());
        let small = ResolutionChoice::Named(Resolution::new(180).unwrap());
        root.send(Command::SetParam {
            project,
            owner: shot.into(),
            node: rendered,
            name: "resolution".to_owned(),
            value: Some(ParamValue::Resolution(small)),
        })
        .unwrap();
        root.connect(project, shot, (source, "set"), (rendered, "set"));
        let Reply::Compiled { dag, .. } = root
            .send(Command::Compile {
                project,
                owner: shot.into(),
            })
            .unwrap()
        else {
            panic!("expected Compiled");
        };
        let Reply::ResolvedSet { set } = root.send(Command::ResolveSet { project, shot }).unwrap()
        else {
            panic!("expected ResolvedSet");
        };
        let blob = set.set_pieces[0].media.blob;
        let Reply::AssetLocated { file, .. } =
            root.send(Command::LocateAsset { project, asset }).unwrap()
        else {
            panic!("expected AssetLocated");
        };
        let node = dag.nodes.into_iter().find(|n| n.id == rendered).unwrap();
        (node, set, (blob, file))
    };
    let (node, set, blob) = compiled("Pilot");
    let (twin, _, _) = compiled("Sequel");
    warm_up_previews(&root);
    Subject {
        root: root.clone(),
        node,
        inputs: Values::from([("set".to_owned(), Value::Set(set))]),
        blobs: vec![blob],
        twin,
    }
}

fn render_set() -> Subject {
    render_set_like(
        "render_set",
        [
            (
                "duration",
                ParamValue::Rational(Rational::new(1, 2).unwrap()),
            ),
            ("frame_rate", ParamValue::Rational(Rational::whole(4))),
        ],
    )
}

fn render_set_still() -> Subject {
    render_set_like(
        "render_set_still",
        [("time", ParamValue::Rational(Rational::new(1, 4).unwrap()))],
    )
}

/// Previews nothing, and cancels at the second picture that it is shown.
#[derive(Default)]
struct CancelsAtTheSecond {
    shown: AtomicU64,
    cancel: AtomicBool,
}

impl PreviewSink for CancelsAtTheSecond {
    fn open_stream(&self) -> FrameStreamId {
        FrameStreamId(0)
    }

    fn push(&self, _: FrameStreamId, _: &Frame) {
        if self.shown.fetch_add(1, Ordering::SeqCst) == 1 {
            self.cancel.store(true, Ordering::SeqCst);
        }
    }
}

/// Each pass shows its first picture, so the second is that of the second pass.
#[test]
fn a_set_that_is_cancelled_between_passes_leaves_none_of_them_behind() {
    for subject in [render_set(), render_set_still()] {
        let (_, blobs) = subject.harness();
        let before = files_under(blobs.path());
        let previews = Arc::new(CancelsAtTheSecond::default());
        let services = Services {
            previews: previews.clone(),
            ..subject.root.engine.services().clone()
        };
        let harness = NodeHarness::new(&services, blobs.path()).unwrap();

        let result = harness.execute(&subject.node, &subject.inputs, &previews.cancel);

        assert_eq!(result, Err(ExecError::Cancelled));
        assert_eq!(files_under(blobs.path()), before);
    }
}

contract_suite! {
    prompt_node => prompt();
    set_source_node => set_source();
    render_set_node => render_set();
    render_set_still_node => render_set_still();
    depth_to_mesh_node => depth_to_mesh();
    asset_source_node => asset_source();
    test_tint_node => per_frame("test_tint", "frames");
    edges_node => per_frame("edges", "media");
    draw_skeleton_node => draw_skeleton();
    gain_node => sound("gain");
    fade_node => sound("fade");
    trim_pad_offset_node => sound("trim_pad_offset");
    loudness_normalize_node => sound("loudness_normalize");
    silence_trim_node => sound("silence_trim");
    mix_node => given(clicks(), "mix", &["audio_2"]);
    text_to_video_node => text_to_video();
}
