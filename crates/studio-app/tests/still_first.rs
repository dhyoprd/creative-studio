//! Ticket #108: still-first graphs. Text to image and Image to video chain
//! into one Shot, an imported still animates like a generated one, and an
//! image Take plays, is placed and is exported. The graphs run in process and
//! over JSON-RPC against the real `studio-app --headless`.
//!
//! The test Provider stamps the seed on every frame it makes, and on those it
//! animates which image it was given.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::headless::Headless;
use common::jobs::decode;
use common::shot::{outcomes, submitted, until_finished, yielded};
use common::studio::{InProcess, Studio};
use common::{TestRoot, blob};
use studio_core::api::{Command, Event, ExportOutcome, NodeOutcome, Reply, Request, RunOutcome};
use studio_core::{
    Asset, AssetId, BlobHash, ClipSource, CompileError, EditRate, Error, ExecutionDag, ExportCodec,
    Format, Frame, FrameStreamId, MediaKind, NodeId, NodeTypeId, ParamValue, PixelFormat,
    PlaybackSource, PortRef, PortType, ProjectId, Rational, ShotId, TakeId, TrackKind,
};
use studio_ml::test_provider::{InputStamp, Stamp, read_input_stamp, read_stamp};

const WIDTH: u32 = 128;
const HEIGHT: u32 = 96;
const FPS: u32 = 24;

fn r(num: i64, den: u32) -> Rational {
    Rational::new(num, den).unwrap()
}

/// The MediaReader contract suite's fixtures, shared with `studio-media`.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures")
        .join(name)
}

fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::new();
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let engine = Headless::start();
    check(&mut engine.client(), &engine.bundles());
}

/// A Shot of a new project, driven through the API alone.
struct Bench<'a> {
    studio: &'a mut dyn Studio,
    project: ProjectId,
    bundle: PathBuf,
    shot: ShotId,
}

impl<'a> Bench<'a> {
    fn new(studio: &'a mut dyn Studio, bundles: &Path) -> Bench<'a> {
        let created = studio.request(Request::new(Command::CreateProject {
            path: bundles.to_owned(),
            name: "Lighthouse".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(FPS, 1).unwrap(),
            primary_format: Format::new(WIDTH, HEIGHT).unwrap(),
        }));
        let Ok(Reply::Opened {
            project, bundle, ..
        }) = created
        else {
            panic!("expected Opened, got {created:?}");
        };
        studio.watch(project);
        let mut bench = Bench {
            studio,
            project,
            bundle,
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
        bench
    }

    fn send(&mut self, command: Command) -> Reply {
        self.studio.request(Request::new(command)).unwrap()
    }

    fn import(&mut self, name: &str) -> AssetId {
        let project = self.project;
        let path = fixture(name);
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

    fn output(&mut self, node: NodeId) {
        self.send(Command::SetOutputNode {
            project: self.project,
            owner: self.shot.into(),
            node,
            output: true,
        });
    }

    fn name_asset(&mut self, source: NodeId, asset: AssetId) {
        self.send(Command::SetParam {
            project: self.project,
            owner: self.shot.into(),
            node: source,
            name: "asset".to_owned(),
            value: Some(ParamValue::Asset(asset)),
        });
    }

    fn prompt(&mut self) -> NodeId {
        let text = ParamValue::Text("A lighthouse at dusk".to_owned());
        self.add("prompt", [("text", text)])
    }

    /// A half-second Image-to-video Output Node, animating the image `image`
    /// as `prompt` says.
    fn animate(&mut self, image: PortRef, prompt: NodeId) -> NodeId {
        let duration = ParamValue::Rational(r(1, 2));
        let video = self.add("image_to_video", [("duration", duration)]);
        self.connect(image, PortRef::new(video, "first_image"));
        self.connect(PortRef::new(prompt, "text"), PortRef::new(video, "prompt"));
        self.output(video);
        video
    }

    fn compile(&mut self) -> Result<ExecutionDag, Vec<CompileError>> {
        let compiled = self.studio.request(Request::new(Command::Compile {
            project: self.project,
            owner: self.shot.into(),
        }));
        match compiled {
            Ok(Reply::Compiled { dag, .. }) => Ok(dag),
            Err(Error::GraphInvalid { errors, .. }) => Err(errors),
            other => panic!("expected Compiled or GraphInvalid, got {other:?}"),
        }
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

    /// The media the Output Nodes of `take` made.
    fn media_of(&mut self, take: TakeId) -> Vec<Asset> {
        let project = self.project;
        let Reply::Snapshot { snapshot } = self.send(Command::Snapshot { project }) else {
            panic!("expected Snapshot");
        };
        let project = snapshot.project;
        let takes = &project.storyboard.shot(self.shot).unwrap().takes;
        let take = takes.iter().find(|t| t.id == take).expect("the Take");
        let made = |id| project.assets.iter().find(|a| a.id == id).unwrap().clone();
        take.outputs.iter().map(|o| made(o.asset)).collect()
    }

    /// Every frame of `asset`'s blob.
    fn frames(&self, asset: &Asset) -> Vec<Frame> {
        let file = blob(&self.bundle, &asset.blob.to_hex());
        decode(&file, PixelFormat::Rgb8).1
    }
}

/// Asserts that `frames` are the half second the test Provider animates with
/// `seed` from the image kept as `image`.
fn animated_from(frames: &[Frame], seed: u64, image: BlobHash) {
    assert_eq!(frames.len(), 12);
    for (frame, index) in frames.iter().zip(0..) {
        assert_eq!(read_stamp(frame), Some(Stamp { seed, frame: index }));
        assert_eq!(read_input_stamp(frame), Some(InputStamp::of(&image)));
    }
}

fn a_prompt_becomes_a_still_that_becomes_a_video(studio: &mut dyn Studio, bundles: &Path) {
    let mut bench = Bench::new(studio, bundles);
    let prompt = bench.prompt();
    let still = bench.add("text_to_image", []);
    bench.connect(PortRef::new(prompt, "text"), PortRef::new(still, "prompt"));
    let video = bench.animate(PortRef::new(still, "image"), prompt);
    let dag = bench.compile().expect("a graph that compiles");
    let routed = dag.nodes.iter().map(|n| n.endpoint.as_ref());
    let routed: Vec<_> = routed.map(|e| e.map(|e| e.id.0.as_str())).collect();
    assert_eq!(
        routed,
        [
            None,
            Some("test/text-to-image"),
            Some("test/image-to-video")
        ]
    );

    let first = bench.run();

    assert_eq!(submitted(&first), [still, video]);
    let take = yielded(&first);
    let [made] = bench.media_of(take).try_into().unwrap();
    assert_eq!(made.kind(), MediaKind::Video);

    let again = bench.run();

    assert_eq!(submitted(&again), [], "nothing is paid for again");
    let outcomes = outcomes(&again);
    assert_eq!(outcomes.len(), 3, "{outcomes:?}");
    assert!(
        outcomes
            .values()
            .all(|o| matches!(o, NodeOutcome::MemoryHit | NodeOutcome::DiskHit)),
        "{outcomes:?}"
    );
    assert_eq!(yielded(&again), take);

    // With the still an output too, the Take holds the image that was given.
    bench.output(still);
    let both = bench.run();
    assert_eq!(submitted(&both), []);
    let media = bench.media_of(yielded(&both));
    let of_kind = |kind| media.iter().find(|a| a.kind() == kind).unwrap();
    let (image, animated) = (of_kind(MediaKind::Image), of_kind(MediaKind::Video));
    assert_eq!(animated.blob, made.blob);
    let seed = |node| dag.nodes.iter().find(|n| n.id == node).unwrap().seed;
    let shown = bench.frames(image);
    assert_eq!(shown.len(), 1);
    let stamp = Stamp {
        seed: seed(still),
        frame: 0,
    };
    assert_eq!(read_stamp(&shown[0]), Some(stamp));
    animated_from(&bench.frames(animated), seed(video), image.blob);
}

#[test]
fn a_prompt_becomes_a_still_that_becomes_a_video_in_process() {
    in_process(a_prompt_becomes_a_still_that_becomes_a_video);
}

#[test]
fn a_prompt_becomes_a_still_that_becomes_a_video_over_json_rpc() {
    over_json_rpc(a_prompt_becomes_a_still_that_becomes_a_video);
}

fn an_imported_still_animates_and_an_imported_video_is_refused(
    studio: &mut dyn Studio,
    bundles: &Path,
) {
    let mut bench = Bench::new(studio, bundles);
    let (image, clip) = (
        bench.import("quadrants.png"),
        bench.import("counter-vp9.webm"),
    );
    let prompt = bench.prompt();
    // Wired before its Asset is chosen, which is all that is wrong with it.
    let source = bench.add("asset_source", []);
    let video = bench.animate(PortRef::new(source, "media"), prompt);
    assert_eq!(
        bench.compile(),
        Err(vec![CompileError::NoAsset {
            node: source,
            param: "asset".to_owned(),
        }])
    );

    bench.name_asset(source, image);
    let dag = bench.compile().expect("a still feeds an image input");
    let events = bench.run();

    assert_eq!(submitted(&events), [video]);
    let [animated] = bench.media_of(yielded(&events)).try_into().unwrap();
    let seed = dag.nodes.iter().find(|n| n.id == video).unwrap().seed;
    let bytes = std::fs::read(fixture("quadrants.png")).unwrap();
    animated_from(&bench.frames(&animated), seed, BlobHash::of(&bytes));

    // Naming a video instead is an edit like any other; compile says what it
    // breaks, and an undo mends it.
    bench.name_asset(source, clip);
    let refused = bench.compile().expect_err("a video is not a still");
    assert_eq!(
        refused,
        [CompileError::MistypedConnection {
            from: PortRef::new(source, "media"),
            from_type: PortType::Video,
            to: PortRef::new(video, "first_image"),
            to_type: PortType::Image,
        }]
    );
    assert!(
        refused[0].to_string().contains("(video) can't feed"),
        "{}",
        refused[0]
    );
    let project = bench.project;
    bench.send(Command::Undo { project });
    let mended = bench.compile().expect("the still is named again");
    assert_eq!(mended.nodes, dag.nodes);
}

#[test]
fn an_imported_still_animates_and_an_imported_video_is_refused_in_process() {
    in_process(an_imported_still_animates_and_an_imported_video_is_refused);
}

#[test]
fn an_imported_still_animates_and_an_imported_video_is_refused_over_json_rpc() {
    over_json_rpc(an_imported_still_animates_and_an_imported_video_is_refused);
}

/// A project whose one Shot has an image Take, and the seed it was made with.
struct ImageTake {
    root: TestRoot,
    project: ProjectId,
    bundle: PathBuf,
    shot: ShotId,
    seed: u64,
}

impl ImageTake {
    fn new() -> ImageTake {
        let root = TestRoot::new();
        let mut studio = InProcess::new(&root.engine);
        let mut bench = Bench::new(&mut studio, root.bundles());
        let prompt = bench.prompt();
        let still = bench.add("text_to_image", []);
        bench.connect(PortRef::new(prompt, "text"), PortRef::new(still, "prompt"));
        bench.output(still);
        let dag = bench.compile().unwrap();
        let events = bench.run();
        let [made] = bench.media_of(yielded(&events)).try_into().unwrap();
        assert_eq!(made.kind(), MediaKind::Image);
        let (project, bundle, shot) = (bench.project, bench.bundle.clone(), bench.shot);
        ImageTake {
            root,
            project,
            bundle,
            shot,
            seed: dag.nodes[1].seed,
        }
    }

    /// Plays `source`, paused at `start`, until it shows a frame there.
    fn shown(&self, source: PlaybackSource, start: Rational) -> Frame {
        let started = self.root.send(Command::StartPlayback {
            project: self.project,
            source,
            start,
            range: None,
            looping: false,
            paused: true,
        });
        let Ok(Reply::PlaybackStarted { stream }) = started else {
            panic!("expected PlaybackStarted, got {started:?}");
        };
        self.frame_at(stream, start)
    }

    fn frame_at(&self, stream: FrameStreamId, at: Rational) -> Frame {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(frame) = self.root.previews.read_back(stream)
                && frame.pts == at
            {
                return frame;
            }
            assert!(Instant::now() < deadline, "playback never showed {at:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn stamp(&self) -> Option<Stamp> {
        Some(Stamp {
            seed: self.seed,
            frame: 0,
        })
    }
}

#[test]
fn an_image_take_plays_and_goes_on_the_timeline_and_into_an_export() {
    let made = ImageTake::new();
    let (root, project, shot) = (&made.root, made.project, made.shot);
    let last = r(5 * i64::from(FPS) - 1, FPS);

    // It holds for the five seconds a still is placed for.
    for at in [Rational::ZERO, last] {
        let frame = made.shown(PlaybackSource::Shot { shot, take: None }, at);
        assert_eq!(read_stamp(&frame), made.stamp(), "at {at:?}");
    }

    let added = root.send(Command::AddTrack {
        project,
        kind: TrackKind::Video,
    });
    let Ok(Reply::TrackAdded { track, .. }) = added else {
        panic!("expected TrackAdded, got {added:?}");
    };
    let placed = root.send(Command::PlaceClip {
        project,
        track,
        source: ClipSource::Shot {
            shot,
            pinned_take: None,
            output: None,
        },
        start: Rational::ZERO,
        in_point: Rational::ZERO,
        out_point: r(1, 4),
        with_sound: false,
    });
    assert!(matches!(placed, Ok(Reply::ClipPlaced { .. })), "{placed:?}");
    let frame = made.shown(PlaybackSource::Timeline, r(5, FPS));
    assert_eq!(read_stamp(&frame), made.stamp(), "on the Timeline");

    let path = root.bundles().join("still.webm");
    let events = root.engine.subscribe();
    let exporting = root.send(Command::Export {
        project,
        codec: ExportCodec::Vp9,
        path: path.clone(),
        range: None,
    });
    assert!(exporting.is_ok(), "{exporting:?}");
    let outcome = loop {
        let event = events.recv_timeout(Duration::from_secs(60));
        if let Event::ExportFinished { outcome, .. } = event.expect("the Export to finish") {
            break outcome;
        }
    };
    assert_eq!(
        outcome,
        ExportOutcome::Succeeded {
            over_full_scale: false
        }
    );
    let (_, exported) = decode(&path, PixelFormat::Nv12);
    assert_eq!(exported.len(), 6);
    for frame in &exported {
        assert_eq!(read_stamp(frame), made.stamp(), "in the Export");
    }
}

#[test]
fn an_image_take_is_seeded_for_five_seconds() {
    let made = ImageTake::new();
    // Only a Scene's Shots are seeded.
    let scene = made.root.create_scene(made.project, "Opening").unwrap();
    let move_shot = Command::MoveShot {
        project: made.project,
        shot: made.shot,
        scene: Some(scene),
        index: None,
    };
    made.root.apply(move_shot).unwrap();

    let seeded = made.root.send(Command::SeedTimeline {
        project: made.project,
        track: None,
    });

    assert!(
        matches!(&seeded, Ok(Reply::TimelineSeeded { placed, .. }) if placed.len() == 1),
        "{seeded:?}"
    );
    let timeline = made.root.snapshot(made.project).project.timeline;
    let clip = &timeline.tracks[0].clips[0];
    assert_eq!(
        (clip.start, clip.in_point, clip.out_point),
        (Rational::ZERO, Rational::ZERO, r(5, 1))
    );
}

/// A still is kept like any output: in the project and in the cache on disk.
#[test]
fn a_still_made_before_a_restart_is_a_cache_hit_after_it() {
    let ImageTake {
        root,
        project,
        bundle,
        shot,
        ..
    } = ImageTake::new();
    root.apply_session(Command::CloseProject { project });
    let root = root.restart();
    let (project, _) = root.open(&bundle).unwrap();

    let events = root.engine.subscribe();
    let run = root.run(project, shot, None).unwrap();
    let events = until_finished(&events, run);

    assert_eq!(submitted(&events), []);
    assert!(
        matches!(
            events.last(),
            Some(Event::RunFinished {
                outcome: RunOutcome::Succeeded,
                ..
            })
        ),
        "{events:#?}"
    );
}
