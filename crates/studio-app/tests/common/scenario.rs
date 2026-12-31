//! The M1 and M2 acceptance scenario (tickets #55 and #86): one walk through
//! the whole walking skeleton, from creating a project to decoding its
//! Export, then through the M2 seams: Node types and Endpoints, Node editor
//! metadata, seeding the Timeline, paused Timeline playback with subscribed
//! frames, selecting a shorter Take while paused, playing and stopping, and
//! the decoded Preview frame. It is written once against a [`Studio`] so it
//! runs the same in process and over JSON-RPC. It asserts only through public
//! seams: commands in; replies, events, project state and files out. Nothing
//! was paid for again exactly when no `job_submitted` event came.
//!
//! The engine it drives must have the test Provider, with Jobs slow enough
//! that a Run can be cancelled while its Job is in flight: [`JOB_LATENCY`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use studio_core::api::{
    Command, Event, ExportOutcome, NodeEditorUpdate, NodeOutcome, Reply, Request, RunOutcome,
    Snapshot,
};
use studio_core::{
    CacheKey, Capability, Clip, ClipId, ClipSource, EditRate, EditorPosition, EndpointDescriptor,
    ExecutionDag, ExportCodec, Format, Frame, FrameOptions, FrameRequest, FrameStreamId,
    MediaReader, MediaSpec, NodeEditor, NodeId, NodeTypeId, ParamValue, PixelFormat,
    PlaybackSource, PlaybackStopReason, PortRef, ProjectId, Rational, Revision, RunId, SceneId,
    ShotId, TakeId, TrackKind,
};
use studio_media::{Decoding, Reader};
use studio_ml::test_provider::{self, FAIL_MARKER, Stamp, read_stamp};

use super::studio::Studio;

/// How long each of the test Provider's Jobs takes: long enough to cancel a
/// Run while its Job is in flight.
pub const JOB_LATENCY: Duration = Duration::from_millis(1500);

/// Small enough to render and encode quickly, and big enough for the test
/// Provider's stamp.
const WIDTH: u32 = 128;
const HEIGHT: u32 = 96;
const FPS: u32 = 24;
/// The Shot's video: half a second, so 12 frames at 24 fps.
const FRAMES: u32 = 12;

const PROMPT: &str = "A lighthouse at dusk";

fn half_second() -> Rational {
    Rational::new(1, 2).unwrap()
}

/// The Timeline time of the frame at `index` at the Edit Rate.
fn at_frame(index: i64) -> Rational {
    Rational::new(index, FPS).unwrap()
}

/// When the seeded Timeline ends: the half-second Lighthouse Clip followed
/// by the one-second Harbour Clip.
fn timeline_end() -> Rational {
    Rational::new(3, 2).unwrap()
}

/// What the scenario made, for the demo client to report.
pub struct Outcome {
    pub bundle: PathBuf,
    pub export: PathBuf,
    pub frames: usize,
}

/// Runs the whole scenario: creates a project in `bundles` and Exports its
/// Timeline to `output`. Panics at the first expectation that fails.
pub fn run(studio: &mut dyn Studio, bundles: &Path, output: &Path) -> Outcome {
    let mut walk = Walk::create(studio, bundles);
    walk.storyboard();
    walk.graph();
    let first_seed = walk.compile();
    let first = walk.first_run();
    walk.re_run(first);
    walk.change_and_undo(first);
    let second = walk.re_roll(first, first_seed);
    walk.partial_run();
    walk.failure();
    walk.cancel();
    walk.reopen(second);
    walk.place_and_select(first);
    let frames = walk.export(output, first_seed);
    walk.node_types_and_endpoints();
    walk.editor_metadata();
    walk.seed_timeline();
    let playback = walk.prepare_playback();
    let stream = walk.timeline_playback_paused(&playback);
    walk.select_take_while_paused(&playback, stream);
    walk.play_and_stop(&playback, stream);
    walk.preview_frame(&playback);
    Outcome {
        bundle: walk.bundle,
        export: output.to_owned(),
        frames,
    }
}

/// The scenario's state between steps.
struct Walk<'a> {
    studio: &'a mut dyn Studio,
    project: ProjectId,
    bundle: PathBuf,
    scene: SceneId,
    shot: ShotId,
    prompt: NodeId,
    video: NodeId,
    /// Fed by `video`, but not an Output Node: a descendant of it.
    tint: NodeId,
    harbour: ShotId,
    harbour_prompt: NodeId,
    harbour_video: NodeId,
}

/// What the M2 playback steps compare and show: the long and short Lighthouse
/// Takes, the two seeds on the Timeline, and the Tint's preview stream from
/// the shorter Run.
struct Playback {
    long_take: TakeId,
    shorter_take: TakeId,
    lighthouse_seed: u64,
    harbour_seed: u64,
    shorter_seed: u64,
    preview_stream: FrameStreamId,
}

impl<'a> Walk<'a> {
    fn step(name: &str) {
        println!("m1 scenario: {name}");
    }

    fn m2_step(name: &str) {
        println!("m2 scenario: {name}");
    }

    fn send(&mut self, command: Command) -> Reply {
        let label = format!("{command:?}");
        self.studio
            .request(Request::new(command))
            .unwrap_or_else(|error| panic!("{label} was refused: {error}"))
    }

    fn create(studio: &'a mut dyn Studio, bundles: &Path) -> Walk<'a> {
        Self::step("create a project");
        let reply = studio
            .request(Request::new(Command::CreateProject {
                path: bundles.to_owned(),
                name: "Lighthouse".to_owned(),
                script: "Open on a lighthouse at dusk.".to_owned(),
                edit_rate: EditRate::new(FPS, 1).unwrap(),
                primary_format: Format::new(WIDTH, HEIGHT).unwrap(),
            }))
            .expect("create a project");
        let Reply::Opened {
            project, bundle, ..
        } = reply
        else {
            panic!("expected Opened, got {reply:?}");
        };
        assert!(
            bundle.is_dir(),
            "the bundle {} is a folder",
            bundle.display()
        );
        studio.watch(project);
        Walk {
            studio,
            project,
            bundle,
            scene: SceneId(0),
            shot: ShotId(0),
            prompt: NodeId(0),
            video: NodeId(0),
            tint: NodeId(0),
            harbour: ShotId(0),
            harbour_prompt: NodeId(0),
            harbour_video: NodeId(0),
        }
    }

    fn snapshot(&mut self) -> Snapshot {
        match self.send(Command::Snapshot {
            project: self.project,
        }) {
            Reply::Snapshot { snapshot } => snapshot,
            other => panic!("expected Snapshot, got {other:?}"),
        }
    }

    fn storyboard(&mut self) {
        Self::step("a Storyboard with a Scene and a Shot");
        let scene = match self.send(Command::CreateScene {
            project: self.project,
            name: "Opening".to_owned(),
            index: None,
        }) {
            Reply::SceneCreated { scene, .. } => scene,
            other => panic!("expected SceneCreated, got {other:?}"),
        };
        self.scene = scene;
        self.shot = match self.send(Command::CreateShot {
            project: self.project,
            name: "Lighthouse".to_owned(),
            scene: Some(scene),
            index: None,
        }) {
            Reply::ShotCreated { shot, .. } => shot,
            other => panic!("expected ShotCreated, got {other:?}"),
        };

        let storyboard = self.snapshot().project.storyboard;
        assert_eq!(storyboard.scenes.len(), 1);
        assert_eq!(storyboard.scenes[0].id, scene);
        assert_eq!(storyboard.scenes[0].name, "Opening");
        let shots: Vec<_> = storyboard.scenes[0].shots.iter().map(|s| s.id).collect();
        assert_eq!(shots, [self.shot]);
        assert!(storyboard.unplaced.is_empty());
    }

    fn add_node<const N: usize>(
        &mut self,
        node_type: &str,
        params: [(&str, ParamValue); N],
    ) -> NodeId {
        self.add_node_in(self.shot, node_type, params)
    }

    fn add_node_in<const N: usize>(
        &mut self,
        shot: ShotId,
        node_type: &str,
        params: [(&str, ParamValue); N],
    ) -> NodeId {
        let params = params
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect();
        match self.send(Command::AddNode {
            project: self.project,
            owner: shot.into(),
            node_type: NodeTypeId::new(node_type),
            params,
        }) {
            Reply::NodeAdded { node, .. } => node,
            other => panic!("expected NodeAdded, got {other:?}"),
        }
    }

    fn connect(&mut self, from: (NodeId, &str), to: (NodeId, &str)) {
        self.connect_in(self.shot, from, to);
    }

    fn connect_in(
        &mut self,
        shot: ShotId,
        (from, output): (NodeId, &str),
        (to, input): (NodeId, &str),
    ) {
        self.send(Command::Connect {
            project: self.project,
            owner: shot.into(),
            from: PortRef::new(from, output),
            to: PortRef::new(to, input),
        });
    }

    /// A prompt feeding a half-second Text-to-video Output Node, which feeds
    /// a Test Tint Node.
    fn graph(&mut self) {
        Self::step("a Node Graph");
        self.prompt = self.add_node("prompt", [("text", ParamValue::Text(PROMPT.to_owned()))]);
        self.video = self.add_node(
            "text_to_video",
            [("duration", ParamValue::Rational(half_second()))],
        );
        self.tint = self.add_node("test_tint", []);
        self.connect((self.prompt, "text"), (self.video, "prompt"));
        self.connect((self.video, "video"), (self.tint, "frames"));
        self.send(Command::SetOutputNode {
            project: self.project,
            owner: self.shot.into(),
            node: self.video,
            output: true,
        });
    }

    fn compiled(&mut self) -> ExecutionDag {
        match self.send(Command::Compile {
            project: self.project,
            owner: self.shot.into(),
        }) {
            Reply::Compiled { dag, .. } => dag,
            other => panic!("expected Compiled, got {other:?}"),
        }
    }

    /// The content address of the Text-to-video Node's outputs as of now.
    fn video_key(&mut self) -> CacheKey {
        let video = self.video;
        let dag = self.compiled();
        dag.nodes.into_iter().find(|n| n.id == video).unwrap().key
    }

    /// The seed the Text-to-video Node would run with now.
    fn video_seed(&mut self) -> u64 {
        let video = self.video;
        let dag = self.compiled();
        dag.nodes.iter().find(|n| n.id == video).unwrap().seed
    }

    /// Compiles, asserting the Endpoint Routing chose and the cost, and
    /// returns the Text-to-video Node's seed.
    fn compile(&mut self) -> u64 {
        Self::step("compile: the routed Endpoint and the cost");
        let dag = self.compiled();
        let order: Vec<_> = dag.nodes.iter().map(|n| n.id).collect();
        assert_eq!(order, [self.prompt, self.video, self.tint]);
        let video = &dag.nodes[1];
        let endpoint = video.endpoint.as_ref().expect("the video Node is routed");
        assert_eq!(endpoint.id.0, test_provider::ENDPOINT);
        assert!(video.output);
        assert!(dag.nodes[0].endpoint.is_none() && dag.nodes[2].endpoint.is_none());
        assert_eq!(dag.est_cost_usd, test_provider::EST_COST_USD);
        video.seed
    }

    /// Every event up to and including the first that `done` accepts.
    fn until(&mut self, done: impl Fn(&Event) -> bool) -> Vec<Event> {
        let mut seen = Vec::new();
        loop {
            let event = self.studio.next_event();
            let last = done(&event);
            seen.push(event);
            if last {
                return seen;
            }
        }
    }

    fn start_run(&mut self, targets: Option<Vec<NodeId>>) -> RunId {
        self.start_run_in(self.shot, targets)
    }

    fn start_run_in(&mut self, shot: ShotId, targets: Option<Vec<NodeId>>) -> RunId {
        match self.send(Command::Run {
            project: self.project,
            owner: shot.into(),
            targets,
            acceptance: None,
        }) {
            Reply::RunStarted { run } => run,
            other => panic!("expected RunStarted, got {other:?}"),
        }
    }

    /// Runs the Shot, or `targets` of it, and returns every event of the Run.
    fn run(&mut self, targets: Option<Vec<NodeId>>) -> Vec<Event> {
        self.run_shot(self.shot, targets)
    }

    fn run_shot(&mut self, shot: ShotId, targets: Option<Vec<NodeId>>) -> Vec<Event> {
        let run = self.start_run_in(shot, targets);
        let events = self.until(|e| matches!(e, Event::RunFinished { run: r, .. } if *r == run));
        events
            .into_iter()
            .filter(|event| run_of(event) == Some(run))
            .collect()
    }

    fn takes(&mut self) -> (Vec<TakeId>, Option<TakeId>) {
        self.takes_of(self.shot)
    }

    fn takes_of(&mut self, shot: ShotId) -> (Vec<TakeId>, Option<TakeId>) {
        match self.send(Command::ListTakes {
            project: self.project,
            owner: shot.into(),
        }) {
            Reply::Takes { takes, selected } => (takes.iter().map(|t| t.id).collect(), selected),
            other => panic!("expected Takes, got {other:?}"),
        }
    }

    fn set_prompt(&mut self, text: &str) {
        self.send(Command::SetParam {
            project: self.project,
            owner: self.shot.into(),
            node: self.prompt,
            name: "text".to_owned(),
            value: Some(ParamValue::Text(text.to_owned())),
        });
    }

    fn undo(&mut self) {
        self.send(Command::Undo {
            project: self.project,
        });
    }

    fn re_roll_video(&mut self) {
        self.send(Command::Reroll {
            project: self.project,
            owner: self.shot.into(),
            node: self.video,
        });
    }

    fn first_run(&mut self) -> TakeId {
        Self::step("Run: a Job and a Take");
        let events = self.run(None);

        assert!(
            matches!(
                events.first(),
                Some(Event::RunStarted { owner, est_cost_usd, .. })
                    if *owner == self.shot.into() && *est_cost_usd == test_provider::EST_COST_USD
            ),
            "{events:#?}"
        );
        let jobs = submitted(&events);
        assert_eq!(jobs.len(), 1, "{events:#?}");
        assert_eq!(jobs[0].0, self.video);
        assert_eq!(jobs[0].1, test_provider::ENDPOINT);
        assert_eq!(
            outcomes(&events),
            BTreeMap::from([
                (self.prompt, NodeOutcome::Executed),
                (self.video, NodeOutcome::Executed),
                (self.tint, NodeOutcome::Executed),
            ])
        );
        let take = yielded(&events);
        assert_eq!(self.takes(), (vec![take], Some(take)));
        take
    }

    /// Runs again, expecting every Node to hit the cache, no Job, and `take`.
    fn run_from_cache(&mut self, take: TakeId) {
        let events = self.run(None);
        assert_eq!(submitted(&events), [], "nothing is paid for again");
        let outcomes = outcomes(&events);
        assert_eq!(outcomes.len(), 3, "{outcomes:?}");
        assert!(
            outcomes
                .values()
                .all(|o| matches!(o, NodeOutcome::MemoryHit | NodeOutcome::DiskHit)),
            "every Node hits the cache: {outcomes:?}"
        );
        assert_eq!(yielded(&events), take);
    }

    fn re_run(&mut self, take: TakeId) {
        Self::step("re-run: every Node hits the cache, no Job");
        self.run_from_cache(take);
        assert_eq!(self.takes(), (vec![take], Some(take)));
    }

    fn change_and_undo(&mut self, take: TakeId) {
        Self::step("change a param and undo: the cache hits again");
        let before = self.video_key();
        self.set_prompt("A lighthouse at dawn");
        assert_ne!(
            self.video_key(),
            before,
            "the change reaches the video Node"
        );
        self.undo();
        assert_eq!(self.video_key(), before);
        self.run_from_cache(take);
        assert_eq!(self.takes(), (vec![take], Some(take)));
    }

    /// Re-rolls the video Node and Runs: a new Job and a new Take, selected.
    fn re_roll(&mut self, first: TakeId, first_seed: u64) -> TakeId {
        Self::step("re-roll: a new Job and a new Take");
        self.re_roll_video();
        assert_ne!(self.video_seed(), first_seed);

        let events = self.run(None);

        let jobs: Vec<_> = submitted(&events)
            .into_iter()
            .map(|(node, _)| node)
            .collect();
        assert_eq!(jobs, [self.video]);
        let second = yielded(&events);
        assert_ne!(second, first);
        assert_eq!(self.takes(), (vec![first, second], Some(second)));
        second
    }

    fn partial_run(&mut self) {
        Self::step("partial Run: no Take");
        let before = self.takes();

        let events = self.run(Some(vec![self.prompt]));

        assert_eq!(
            outcomes(&events).keys().copied().collect::<Vec<_>>(),
            [self.prompt]
        );
        assert_eq!(submitted(&events), []);
        assert_eq!(finished(&events), (RunOutcome::Succeeded, None));
        assert_eq!(self.takes(), before);
    }

    fn failure(&mut self) {
        Self::step("failure: the reserved marker fails the Job, its descendants are skipped");
        let before = self.takes();
        self.set_prompt(&format!("{PROMPT} {FAIL_MARKER}"));

        let events = self.run(None);

        let outcomes = outcomes(&events);
        assert_eq!(outcomes[&self.prompt], NodeOutcome::Executed);
        assert!(
            matches!(&outcomes[&self.video], NodeOutcome::Failed { reason, .. } if reason.contains(FAIL_MARKER)),
            "{outcomes:?}"
        );
        assert_eq!(outcomes[&self.tint], NodeOutcome::Skipped);
        assert!(
            matches!(finished(&events), (RunOutcome::Failed { .. }, None)),
            "{events:#?}"
        );
        assert_eq!(self.takes(), before);
        self.undo();
    }

    fn cancel(&mut self) {
        Self::step("cancel a Run while its Job is in flight");
        let before = self.takes();
        self.re_roll_video();
        let run = self.start_run(None);
        let mut events =
            self.until(|e| matches!(e, Event::JobSubmitted { run: r, .. } if *r == run));

        let reply = self.send(Command::CancelRun {
            project: self.project,
            run,
        });

        assert_eq!(reply, Reply::CancelRequested { run });
        events.extend(self.until(|e| matches!(e, Event::RunFinished { run: r, .. } if *r == run)));
        events.retain(|event| run_of(event) == Some(run));
        assert_eq!(finished(&events), (RunOutcome::Cancelled, None));
        assert_eq!(self.takes(), before);
        // Back to the seed of the selected Take.
        self.undo();
    }

    /// Closes the project and opens its bundle again: everything is as it
    /// was, and the expensive Node hits the per-user disk cache.
    fn reopen(&mut self, selected: TakeId) {
        Self::step("reopen the bundle: the project persisted, the disk cache hits");
        let before = self.snapshot();
        let closed = self.send(Command::CloseProject {
            project: self.project,
        });
        assert_eq!(
            closed,
            Reply::Closed {
                project: self.project
            }
        );
        let opened = self.send(Command::OpenProject {
            path: self.bundle.clone(),
        });
        let Reply::Opened { project, .. } = opened else {
            panic!("expected Opened, got {opened:?}");
        };
        self.project = project;
        self.studio.watch(project);

        assert_eq!(self.snapshot().project, before.project);
        let events = self.run(None);
        assert_eq!(submitted(&events), [], "nothing is paid for again");
        assert_eq!(outcomes(&events)[&self.video], NodeOutcome::DiskHit);
        assert_eq!(yielded(&events), selected);
    }

    /// Places the Shot as a Clip that follows its selected Take, then
    /// selects `take`.
    fn place_and_select(&mut self, take: TakeId) {
        Self::step("place a Clip, select another Take: the Clip follows");
        let track = match self.send(Command::AddTrack {
            project: self.project,
            kind: TrackKind::Video,
        }) {
            Reply::TrackAdded { track, .. } => track,
            other => panic!("expected TrackAdded, got {other:?}"),
        };
        let clip = match self.send(Command::PlaceClip {
            project: self.project,
            track,
            source: ClipSource::Shot {
                shot: self.shot,
                pinned_take: None,
                output: None,
            },
            start: Rational::ZERO,
            in_point: Rational::ZERO,
            out_point: half_second(),
            with_sound: false,
        }) {
            Reply::ClipPlaced { clip, .. } => clip,
            other => panic!("expected ClipPlaced, got {other:?}"),
        };

        self.send(Command::SelectTake {
            project: self.project,
            owner: self.shot.into(),
            take,
        });

        let (project, shot) = (self.project, self.shot);
        let selected =
            self.until(|e| matches!(e, Event::TakeSelected { owner, .. } if *owner == shot.into()));
        assert_eq!(
            selected.last(),
            Some(&Event::TakeSelected {
                project,
                owner: shot.into(),
                take: Some(take)
            })
        );
        assert_eq!(self.takes().1, Some(take));
        let timeline = self.snapshot().project.timeline;
        let placed = timeline
            .tracks
            .iter()
            .flat_map(|t| &t.clips)
            .find(|c| c.id == clip)
            .expect("the Clip is on the Timeline");
        assert_eq!(
            placed.source,
            ClipSource::Shot {
                shot,
                pinned_take: None,
                output: None
            },
            "the Clip is still not pinned to a Take"
        );
    }

    fn create_shot_in(&mut self, scene: Option<SceneId>, name: &str) -> ShotId {
        match self.send(Command::CreateShot {
            project: self.project,
            name: name.to_owned(),
            scene,
            index: None,
        }) {
            Reply::ShotCreated { shot, .. } => shot,
            other => panic!("expected ShotCreated, got {other:?}"),
        }
    }

    fn set_output_in(&mut self, shot: ShotId, node: NodeId, output: bool) {
        self.send(Command::SetOutputNode {
            project: self.project,
            owner: shot.into(),
            node,
            output,
        });
    }

    fn select_take(&mut self, shot: ShotId, take: TakeId) -> Revision {
        match self.send(Command::SelectTake {
            project: self.project,
            owner: shot.into(),
            take,
        }) {
            Reply::Applied { revision } => revision,
            other => panic!("expected Applied, got {other:?}"),
        }
    }

    /// Every Node's editor metadata, as the Snapshot holds it.
    fn editors(&mut self, shot: ShotId) -> BTreeMap<NodeId, NodeEditor> {
        let snapshot = self.snapshot();
        snapshot
            .project
            .storyboard
            .shot(shot)
            .expect("the Shot")
            .graph
            .nodes
            .iter()
            .map(|node| (node.id, node.editor.clone()))
            .collect()
    }

    /// The Timeline's Clips from a Snapshot, sorted by start time.
    fn timeline_clips(&mut self) -> Vec<Clip> {
        let snapshot = self.snapshot();
        let mut clips: Vec<Clip> = snapshot
            .project
            .timeline
            .tracks
            .into_iter()
            .flat_map(|track| track.clips)
            .collect();
        clips.sort_by_key(|clip| clip.start);
        clips
    }

    /// The seed the test Provider stamped into `take`'s media, probed from
    /// the bundle's blob.
    fn take_seed(&mut self, shot: ShotId, take: TakeId) -> u64 {
        let snapshot = self.snapshot();
        let shot_record = snapshot
            .project
            .storyboard
            .shot(shot)
            .expect("the Take's Shot");
        let take_record = shot_record
            .takes
            .iter()
            .find(|take_record| take_record.id == take)
            .expect("the Take");
        let asset_id = take_record
            .outputs
            .first()
            .expect("the Take's output")
            .asset;
        let asset = snapshot
            .project
            .assets
            .iter()
            .find(|asset| asset.id == asset_id)
            .expect("the Take's Asset");
        let hex = asset.blob.to_hex();
        let file = self.bundle.join("blobs").join(&hex[..2]).join(&hex);
        let reader = Reader::new(Decoding::Software);
        let mut stream = reader
            .open(&file, FrameRequest::new(PixelFormat::Nv12))
            .expect("open the Take's media");
        let frame = stream
            .next_frame()
            .expect("decode the Take's media")
            .expect("a first frame");
        let stamp = read_stamp(&frame).expect("the test Provider's stamp");
        assert_eq!(stamp.frame, 0, "the first frame of Take {take}");
        stamp.seed
    }

    fn node_types_and_endpoints(&mut self) {
        Self::m2_step("Node types and Endpoints");
        let reply = self.send(Command::ListNodeTypes);
        let Reply::NodeTypes { node_types } = reply else {
            panic!("expected NodeTypes, got {reply:?}");
        };
        for id in ["prompt", "text_to_video", "test_tint"] {
            assert!(
                node_types.iter().any(|desc| desc.id == NodeTypeId::new(id)),
                "Node type {id} is registered: {node_types:#?}"
            );
        }
        let video = node_types
            .iter()
            .find(|desc| desc.id == NodeTypeId::new("text_to_video"))
            .expect("the Text-to-video descriptor");
        assert_eq!(video.capability, Some(Capability::TextToVideo));

        let reply = self.send(Command::ListEndpoints {
            capability: Capability::TextToVideo,
            project: None,
        });
        let Reply::Endpoints { endpoints, .. } = reply else {
            panic!("expected Endpoints, got {reply:?}");
        };
        let offers = |endpoint: &EndpointDescriptor| endpoint.offers(Capability::TextToVideo);
        assert!(endpoints.iter().all(offers), "{endpoints:#?}");
        // The others are in the cloud.
        let mut local = endpoints.iter().filter(|endpoint| endpoint.local);
        let (Some(endpoint), None) = (local.next(), local.next()) else {
            panic!("expected one local Endpoint among {endpoints:#?}");
        };
        assert_eq!(endpoint.id.0, "test/text-to-video");
        assert!(endpoint.est_cost_usd > 0.0);
    }

    fn editor_metadata(&mut self) {
        Self::m2_step("Node editor metadata leaves the DAG and cache alone");
        let before = self.editors(self.shot);
        let dag_before = self.compiled();
        let cost = dag_before.est_cost_usd;

        let prompt_editor = NodeEditor {
            position: EditorPosition { x: 140, y: -80 },
            collapsed: true,
            comment: Some("Opening image".to_owned()),
        };
        let video_editor = NodeEditor {
            position: EditorPosition { x: 480, y: 220 },
            collapsed: true,
            comment: Some("Half a second".to_owned()),
        };
        assert_ne!(prompt_editor.position, video_editor.position);
        assert_ne!(prompt_editor.position, EditorPosition::default());
        assert_ne!(video_editor.position, EditorPosition::default());

        let (prompt, video) = (self.prompt, self.video);
        let reply = self.send(Command::SetNodeEditor {
            project: self.project,
            owner: self.shot.into(),
            nodes: vec![
                NodeEditorUpdate {
                    node: prompt,
                    editor: prompt_editor.clone(),
                },
                NodeEditorUpdate {
                    node: video,
                    editor: video_editor.clone(),
                },
            ],
        });
        assert!(matches!(reply, Reply::Applied { .. }), "{reply:?}");

        let after = self.editors(self.shot);
        assert_eq!(after[&prompt], prompt_editor);
        assert_eq!(after[&video], video_editor);

        let dag_after = self.compiled();
        assert_eq!(dag_after.est_cost_usd, cost);
        let mut expected = dag_before.clone();
        // Compile records the project's current revision, which the editor
        // edit bumped; every other part of the DAG must be identical.
        expected.revision = dag_after.revision;
        assert_eq!(dag_after, expected, "editor metadata changes no DAG");

        let events = self.run(None);
        assert_eq!(submitted(&events), [], "nothing is paid for again");
        let outcomes = outcomes(&events);
        assert_eq!(outcomes.len(), 3, "{outcomes:?}");
        assert!(
            outcomes
                .values()
                .all(|outcome| matches!(outcome, NodeOutcome::MemoryHit | NodeOutcome::DiskHit)),
            "every Node hits the cache: {outcomes:?}"
        );
        let take = yielded(&events);
        let (takes, selected) = self.takes_of(self.shot);
        assert!(
            takes.contains(&take),
            "{take} is an existing Take: {takes:?}"
        );
        assert_eq!(selected, Some(take), "the engine selected the Run's Take");

        self.undo();
        assert_eq!(
            self.editors(self.shot),
            before,
            "one undo step restores the editor metadata"
        );
    }

    fn seed_timeline(&mut self) {
        Self::m2_step("Seed Timeline places the Scene's Shots and skips the one with no Take");
        let snapshot = self.snapshot();
        let existing: Vec<ClipId> = snapshot
            .project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter().map(|clip| clip.id))
            .collect();
        for clip in existing {
            self.send(Command::RemoveClip {
                project: self.project,
                clip,
            });
        }
        assert!(self.timeline_clips().is_empty());

        let unmade = self.create_shot_in(Some(self.scene), "Unmade");
        self.harbour = self.create_shot_in(Some(self.scene), "Harbour");

        self.harbour_prompt = self.add_node_in(
            self.harbour,
            "prompt",
            [("text", ParamValue::Text("A harbour at dawn".to_owned()))],
        );
        self.harbour_video = self.add_node_in(
            self.harbour,
            "text_to_video",
            [("duration", ParamValue::Rational(Rational::whole(1)))],
        );
        self.connect_in(
            self.harbour,
            (self.harbour_prompt, "text"),
            (self.harbour_video, "prompt"),
        );
        self.set_output_in(self.harbour, self.harbour_video, true);

        let events = self.run_shot(self.harbour, None);
        let jobs = submitted(&events);
        assert_eq!(jobs.len(), 1, "{events:#?}");
        assert_eq!(jobs[0].0, self.harbour_video);
        let take = yielded(&events);
        assert_eq!(self.takes_of(self.harbour), (vec![take], Some(take)));

        let reply = self.send(Command::SeedTimeline {
            project: self.project,
            track: None,
        });
        let Reply::TimelineSeeded {
            placed, skipped, ..
        } = reply
        else {
            panic!("expected TimelineSeeded, got {reply:?}");
        };
        assert_eq!(skipped, [unmade]);
        assert_eq!(placed.len(), 2);
        let clips = self.timeline_clips();
        assert_eq!(clip_ids(&clips), placed);
        assert_eq!(clip_shots(&clips), [self.shot, self.harbour]);
        assert_eq!(clip_starts(&clips), [Rational::ZERO, half_second()]);

        self.undo();
        assert!(
            self.timeline_clips().is_empty(),
            "one undo takes the seeded Clips off the Timeline"
        );

        let reply = self.send(Command::SeedTimeline {
            project: self.project,
            track: None,
        });
        let Reply::TimelineSeeded {
            placed, skipped, ..
        } = reply
        else {
            panic!("expected TimelineSeeded, got {reply:?}");
        };
        assert_eq!(skipped, [unmade]);
        assert_eq!(placed.len(), 2);
        let clips = self.timeline_clips();
        assert_eq!(clip_ids(&clips), placed);
        assert_eq!(clip_shots(&clips), [self.shot, self.harbour]);
        assert_eq!(clip_starts(&clips), [Rational::ZERO, half_second()]);
    }

    /// Creates the shorter Lighthouse Take before playback, captures the
    /// seeds and the Tint's preview stream, then selects the long Take the
    /// Timeline seeded so playback starts on it.
    fn prepare_playback(&mut self) -> Playback {
        Self::m2_step("a shorter Take and its Preview, before Timeline playback");
        let long_take = self
            .takes_of(self.shot)
            .1
            .expect("Lighthouse has a selected Take");
        let harbour_take = self
            .takes_of(self.harbour)
            .1
            .expect("Harbour has a selected Take");
        let lighthouse_seed = self.take_seed(self.shot, long_take);
        let harbour_seed = self.take_seed(self.harbour, harbour_take);

        self.send(Command::SetParam {
            project: self.project,
            owner: self.shot.into(),
            node: self.video,
            name: "duration".to_owned(),
            value: Some(ParamValue::Rational(Rational::new(1, 4).unwrap())),
        });
        let events = self.run(None);
        let jobs = submitted(&events);
        assert_eq!(jobs.len(), 1, "{events:#?}");
        assert_eq!(jobs[0].0, self.video);
        let previews: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Preview {
                    node, stream, pts, ..
                } if *node == self.tint => Some((*stream, *pts)),
                _ => None,
            })
            .collect();
        assert_eq!(previews.len(), 1, "one Preview for the Tint: {events:#?}");
        let (preview_stream, pts) = previews[0];
        assert_eq!(pts, Rational::ZERO);

        let shorter_take = yielded(&events);
        assert_ne!(
            shorter_take, long_take,
            "the shorter duration yields a new Take"
        );
        let (takes, selected) = self.takes_of(self.shot);
        assert!(takes.contains(&long_take) && takes.contains(&shorter_take));
        assert_eq!(selected, Some(shorter_take));
        let shorter_seed = self.take_seed(self.shot, shorter_take);

        self.select_take(self.shot, long_take);
        assert_eq!(self.takes_of(self.shot).1, Some(long_take));
        Playback {
            long_take,
            shorter_take,
            lighthouse_seed,
            harbour_seed,
            shorter_seed,
            preview_stream,
        }
    }

    fn timeline_playback_paused(&mut self, playback: &Playback) -> FrameStreamId {
        Self::m2_step("Timeline playback paused, with subscribed frames");
        let revision = self.snapshot().revision;
        let reply = self.send(Command::StartPlayback {
            project: self.project,
            source: PlaybackSource::Timeline,
            start: Rational::ZERO,
            range: None,
            // Its second and a half may pass before the stop on a slow machine.
            looping: true,
            paused: true,
        });
        let Reply::PlaybackStarted { stream } = reply else {
            panic!("expected PlaybackStarted, got {reply:?}");
        };
        assert_eq!(
            self.snapshot().revision,
            revision,
            "starting playback bumps no revision"
        );
        self.studio.subscribe_frames(
            stream,
            FrameOptions {
                max_size: None,
                quality: 90,
            },
        );
        assert_eq!(
            self.snapshot().revision,
            revision,
            "subscribing bumps no revision"
        );

        let encoded = self.studio.next_frame(stream);
        assert_eq!(encoded.stream, stream);
        assert_eq!(encoded.pts, Rational::ZERO);
        assert_eq!((encoded.width, encoded.height), (WIDTH, HEIGHT));
        let decoded = decode_jpeg(&encoded.jpeg);
        assert_eq!((decoded.width, decoded.height), (WIDTH, HEIGHT));
        let expected = expected_timeline_stamp(
            Rational::ZERO,
            playback.lighthouse_seed,
            playback.harbour_seed,
        );
        assert_eq!(
            expected,
            Some(Stamp {
                seed: playback.lighthouse_seed,
                frame: 0,
            })
        );
        assert_eq!(read_stamp(&decoded), expected, "the initial frame at 0");

        for time in [
            at_frame(3),
            at_frame(5),
            at_frame(16),
            at_frame(32),
            at_frame(8),
        ] {
            let reply = self.send(Command::SeekPlayback {
                project: self.project,
                stream,
                time,
            });
            assert_eq!(reply, Reply::PlaybackSeeked { stream });
            let encoded = self.studio.next_frame(stream);
            assert_eq!(encoded.stream, stream);
            assert_eq!(encoded.pts, time);
            let decoded = decode_jpeg(&encoded.jpeg);
            let expected =
                expected_timeline_stamp(time, playback.lighthouse_seed, playback.harbour_seed);
            assert!(expected.is_some(), "a stamped frame at {time}");
            assert_eq!(read_stamp(&decoded), expected, "the seeked frame at {time}");
            assert_eq!(
                self.snapshot().revision,
                revision,
                "seeking bumps no revision"
            );
        }
        stream
    }

    fn select_take_while_paused(&mut self, playback: &Playback, stream: FrameStreamId) {
        Self::m2_step("selecting a shorter Take while paused shows black past its end");
        let before_select = self.snapshot().revision;

        let revision = self.select_take(self.shot, playback.shorter_take);
        assert_eq!(
            revision,
            Revision(before_select.0 + 1),
            "selecting a Take bumps the revision once"
        );
        let encoded = self.studio.next_frame(stream);
        assert_eq!(encoded.stream, stream);
        assert_eq!(
            encoded.pts,
            at_frame(8),
            "the paused playhead stays at 8/24"
        );
        let decoded = decode_jpeg(&encoded.jpeg);
        assert_eq!(
            read_stamp(&decoded),
            None,
            "8/24 is past the shorter Take's 6 frames: black"
        );
        assert_eq!(self.snapshot().revision, Revision(before_select.0 + 1));

        let revision = self.select_take(self.shot, playback.long_take);
        assert_eq!(
            revision,
            Revision(before_select.0 + 2),
            "selecting a Take bumps the revision once"
        );
        let encoded = self.studio.next_frame(stream);
        assert_eq!(encoded.stream, stream);
        assert_eq!(encoded.pts, at_frame(8));
        let decoded = decode_jpeg(&encoded.jpeg);
        let expected =
            expected_timeline_stamp(at_frame(8), playback.lighthouse_seed, playback.harbour_seed);
        assert_eq!(
            expected,
            Some(Stamp {
                seed: playback.lighthouse_seed,
                frame: 8,
            })
        );
        assert_eq!(
            read_stamp(&decoded),
            expected,
            "back on the long Take: 8/24 is its frame 8"
        );
        assert_eq!(self.snapshot().revision, Revision(before_select.0 + 2));
    }

    fn play_and_stop(&mut self, playback: &Playback, stream: FrameStreamId) {
        Self::m2_step("play, stop and unsubscribe");
        let rev_play = self.snapshot().revision;

        let reply = self.send(Command::SeekPlayback {
            project: self.project,
            stream,
            time: Rational::ZERO,
        });
        assert_eq!(reply, Reply::PlaybackSeeked { stream });
        let encoded = self.studio.next_frame(stream);
        assert_eq!(encoded.stream, stream);
        assert_eq!(encoded.pts, Rational::ZERO);
        let decoded = decode_jpeg(&encoded.jpeg);
        let expected = expected_timeline_stamp(
            Rational::ZERO,
            playback.lighthouse_seed,
            playback.harbour_seed,
        );
        assert_eq!(
            expected,
            Some(Stamp {
                seed: playback.lighthouse_seed,
                frame: 0,
            })
        );
        assert_eq!(read_stamp(&decoded), expected);
        assert_eq!(
            self.snapshot().revision,
            rev_play,
            "seeking bumps no revision"
        );

        let reply = self.send(Command::ResumePlayback {
            project: self.project,
            stream,
        });
        assert_eq!(reply, Reply::PlaybackResumed { stream });
        assert_eq!(
            self.snapshot().revision,
            rev_play,
            "resuming bumps no revision"
        );

        for _ in 0..2 {
            let encoded = self.studio.next_frame(stream);
            assert_eq!(encoded.stream, stream);
            assert!(
                encoded.pts >= Rational::ZERO && encoded.pts < timeline_end(),
                "played frame at {} is within the Timeline",
                encoded.pts
            );
            let expected = expected_timeline_stamp(
                encoded.pts,
                playback.lighthouse_seed,
                playback.harbour_seed,
            );
            assert!(
                expected.is_some(),
                "the played frame at {} is on the Timeline",
                encoded.pts
            );
            let decoded = decode_jpeg(&encoded.jpeg);
            assert_eq!(
                read_stamp(&decoded),
                expected,
                "the played frame at {} shows its Timeline source",
                encoded.pts
            );
        }
        assert_eq!(
            self.snapshot().revision,
            rev_play,
            "playing frames bumps no revision"
        );

        let reply = self.send(Command::StopPlayback {
            project: self.project,
            stream,
        });
        assert_eq!(reply, Reply::PlaybackStopped { stream });
        let events = self.until(
            |event| matches!(event, Event::PlaybackStopped { stream: s, .. } if *s == stream),
        );
        match events.last() {
            Some(Event::PlaybackStopped {
                project,
                stream: stopped,
                reason,
                ..
            }) => {
                assert_eq!(*project, self.project);
                assert_eq!(*stopped, stream);
                assert_eq!(reason, &PlaybackStopReason::Stopped);
            }
            other => panic!("expected PlaybackStopped, got {other:?}"),
        }
        assert_eq!(
            self.snapshot().revision,
            rev_play,
            "stopping bumps no revision"
        );
        self.studio.unsubscribe_frames(stream);
        assert_eq!(
            self.snapshot().revision,
            rev_play,
            "unsubscribing bumps no revision"
        );
    }

    fn preview_frame(&mut self, playback: &Playback) {
        Self::m2_step("the Preview frame from the shorter Take");
        self.studio.subscribe_frames(
            playback.preview_stream,
            FrameOptions {
                max_size: None,
                quality: 90,
            },
        );
        let encoded = self.studio.next_frame(playback.preview_stream);
        assert_eq!(encoded.stream, playback.preview_stream);
        assert_eq!(encoded.pts, Rational::ZERO);
        assert_eq!((encoded.width, encoded.height), (WIDTH, HEIGHT));
        let mut decoded = decode_jpeg(&encoded.jpeg);
        assert_eq!((decoded.width, decoded.height), (WIDTH, HEIGHT));
        for pixel in decoded.data.chunks_exact_mut(3) {
            pixel[1] = pixel[1].saturating_mul(2);
            pixel[2] = pixel[2].saturating_mul(2);
        }
        match read_stamp(&decoded) {
            Some(stamp) => assert_eq!(
                stamp,
                Stamp {
                    seed: playback.shorter_seed,
                    frame: 0,
                }
            ),
            None => assert!(
                decoded
                    .data
                    .chunks_exact(3)
                    .any(|pixel| pixel[0] > 16 || pixel[1] > 16 || pixel[2] > 16),
                "the preview frame is decoded and not black"
            ),
        }
        self.studio.unsubscribe_frames(playback.preview_stream);
    }

    /// Exports the Timeline to `output` and decodes it: each frame is the
    /// Take with `seed`, frame by frame. Returns how many frames it holds.
    fn export(&mut self, output: &Path, seed: u64) -> usize {
        Self::step("Export: every frame's stamp");
        let export = match self.send(Command::Export {
            project: self.project,
            codec: ExportCodec::Vp9,
            path: output.to_owned(),
            range: None,
        }) {
            Reply::ExportStarted { export } => export,
            other => panic!("expected ExportStarted, got {other:?}"),
        };
        let events =
            self.until(|e| matches!(e, Event::ExportFinished { export: x, .. } if *x == export));
        assert_eq!(
            events.last(),
            Some(&Event::ExportFinished {
                project: self.project,
                export,
                outcome: ExportOutcome::Succeeded {
                    over_full_scale: false
                },
            })
        );
        match self.send(Command::ListExports {
            project: self.project,
        }) {
            Reply::Exports { exports } => {
                let ids: Vec<_> = exports.iter().map(|e| e.export).collect();
                assert_eq!(ids, [export]);
            }
            other => panic!("expected Exports, got {other:?}"),
        }

        let stamps = stamps(output);
        let expected: Vec<_> = (0..FRAMES)
            .map(|frame| Some(Stamp { seed, frame }))
            .collect();
        assert_eq!(
            stamps, expected,
            "each frame of the Export: the Clip follows the selected Take"
        );
        stamps.len()
    }
}

/// The Run an event belongs to, if any.
fn run_of(event: &Event) -> Option<RunId> {
    match event {
        Event::RunStarted { run, .. }
        | Event::JobSubmitted { run, .. }
        | Event::NodeProgress { run, .. }
        | Event::Preview { run, .. }
        | Event::NodeFinished { run, .. }
        | Event::RunFinished { run, .. } => Some(*run),
        _ => None,
    }
}

/// How each Node of a Run finished.
fn outcomes(events: &[Event]) -> BTreeMap<NodeId, NodeOutcome> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::NodeFinished { node, outcome, .. } => Some((*node, outcome.clone())),
            _ => None,
        })
        .collect()
}

/// Each Job a Run submitted: its Node and Endpoint.
fn submitted(events: &[Event]) -> Vec<(NodeId, String)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::JobSubmitted { node, endpoint, .. } => Some((*node, endpoint.0.clone())),
            _ => None,
        })
        .collect()
}

/// How a Run ended, and its Take.
fn finished(events: &[Event]) -> (RunOutcome, Option<TakeId>) {
    match events.last() {
        Some(Event::RunFinished { outcome, take, .. }) => (outcome.clone(), *take),
        other => panic!("expected run_finished, got {other:?}"),
    }
}

/// The Take a Run that succeeded yielded.
fn yielded(events: &[Event]) -> TakeId {
    match finished(events) {
        (RunOutcome::Succeeded, Some(take)) => take,
        other => panic!("expected a Run that yielded a Take, got {other:?}"),
    }
}

/// Decodes an encoded JPEG frame as Rgb8.
fn decode_jpeg(jpeg: &[u8]) -> Frame {
    let dir = tempfile::tempdir().expect("temporary JPEG directory");
    let file = dir.path().join("frame.jpg");
    std::fs::write(&file, jpeg).expect("write the JPEG");
    let reader = Reader::new(Decoding::Software);
    let mut stream = reader
        .open(&file, FrameRequest::new(PixelFormat::Rgb8))
        .expect("open the encoded JPEG");
    stream
        .next_frame()
        .expect("decode the JPEG")
        .expect("one frame")
}

/// The stamp the Timeline shows at `pts`: the Lighthouse seed on `[0, 1/2)`,
/// the Harbour seed on `[1/2, 3/2)`, and none outside.
fn expected_timeline_stamp(pts: Rational, lighthouse: u64, harbour: u64) -> Option<Stamp> {
    if pts >= Rational::ZERO && pts < half_second() {
        Some(Stamp {
            seed: lighthouse,
            frame: frame_at(pts),
        })
    } else if pts >= half_second() && pts < timeline_end() {
        let local = pts.checked_sub(half_second())?;
        Some(Stamp {
            seed: harbour,
            frame: frame_at(local),
        })
    } else {
        None
    }
}

/// The frame index `time` falls on at the Edit Rate.
fn frame_at(time: Rational) -> u32 {
    let scaled = time
        .checked_mul(Rational::whole(i64::from(FPS)))
        .expect("a time in the Timeline");
    let index = i128::from(scaled.num()).div_euclid(i128::from(scaled.den()));
    u32::try_from(index).expect("a frame index")
}

fn clip_ids(clips: &[Clip]) -> Vec<ClipId> {
    clips.iter().map(|clip| clip.id).collect()
}

fn clip_starts(clips: &[Clip]) -> Vec<Rational> {
    clips.iter().map(|clip| clip.start).collect()
}

fn clip_shots(clips: &[Clip]) -> Vec<ShotId> {
    clips
        .iter()
        .map(|clip| match &clip.source {
            ClipSource::Shot { shot, .. } => *shot,
            other => panic!("expected a Shot Clip, got {other:?}"),
        })
        .collect()
}

/// Every frame's stamp of the video in `file`.
fn stamps(file: &Path) -> Vec<Option<Stamp>> {
    let reader = Reader::new(Decoding::Software);
    let MediaSpec::Video(spec) = reader.probe(file).expect("probe the Export") else {
        panic!("{} is not a video", file.display());
    };
    assert_eq!((spec.width, spec.height), (WIDTH, HEIGHT), "{spec:?}");
    let mut stream = reader
        .open(file, FrameRequest::new(PixelFormat::Nv12))
        .expect("open the Export");
    let mut stamps = Vec::new();
    while let Some(frame) = stream.next_frame().expect("decode the Export") {
        stamps.push(read_stamp(&frame));
    }
    stamps
}
