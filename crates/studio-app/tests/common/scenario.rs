//! The M1 acceptance scenario (ticket #55): one walk through the whole
//! walking skeleton, from creating a project to decoding its Export, written
//! once against a [`Studio`] so it runs the same in process and over
//! JSON-RPC. It asserts only through public seams: commands in; replies,
//! events, project state and files out. Nothing was paid for again exactly
//! when no `job_submitted` event came.
//!
//! The engine it drives must have the test Provider, with Jobs slow enough
//! that a Run can be cancelled while its Job is in flight: [`JOB_LATENCY`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use studio_core::api::{
    Command, Event, ExportOutcome, NodeOutcome, Reply, Request, RunOutcome, Snapshot,
};
use studio_core::{
    CacheKey, ClipSource, EditRate, ExecutionDag, ExportCodec, Format, FrameRequest, MediaReader,
    MediaSpec, NodeId, NodeTypeId, ParamValue, PixelFormat, PortRef, ProjectId, Rational, RunId,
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
    shot: ShotId,
    prompt: NodeId,
    video: NodeId,
    /// Fed by `video`, but not an Output Node: a descendant of it.
    tint: NodeId,
}

impl<'a> Walk<'a> {
    fn step(name: &str) {
        println!("m1 scenario: {name}");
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
            shot: ShotId(0),
            prompt: NodeId(0),
            video: NodeId(0),
            tint: NodeId(0),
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
        let params = params
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect();
        match self.send(Command::AddNode {
            project: self.project,
            shot: self.shot,
            node_type: NodeTypeId::new(node_type),
            params,
        }) {
            Reply::NodeAdded { node, .. } => node,
            other => panic!("expected NodeAdded, got {other:?}"),
        }
    }

    fn connect(&mut self, (from, output): (NodeId, &str), (to, input): (NodeId, &str)) {
        self.send(Command::Connect {
            project: self.project,
            shot: self.shot,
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
            shot: self.shot,
            node: self.video,
            output: true,
        });
    }

    fn compiled(&mut self) -> ExecutionDag {
        match self.send(Command::Compile {
            project: self.project,
            shot: self.shot,
        }) {
            Reply::Compiled { dag } => dag,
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
        match self.send(Command::Run {
            project: self.project,
            shot: self.shot,
            targets,
        }) {
            Reply::RunStarted { run } => run,
            other => panic!("expected RunStarted, got {other:?}"),
        }
    }

    /// Runs the Shot, or `targets` of it, and returns every event of the Run.
    fn run(&mut self, targets: Option<Vec<NodeId>>) -> Vec<Event> {
        let run = self.start_run(targets);
        let events = self.until(|e| matches!(e, Event::RunFinished { run: r, .. } if *r == run));
        events
            .into_iter()
            .filter(|event| run_of(event) == Some(run))
            .collect()
    }

    fn takes(&mut self) -> (Vec<TakeId>, Option<TakeId>) {
        match self.send(Command::ListTakes {
            project: self.project,
            shot: self.shot,
        }) {
            Reply::Takes { takes, selected } => (takes.iter().map(|t| t.id).collect(), selected),
            other => panic!("expected Takes, got {other:?}"),
        }
    }

    fn set_prompt(&mut self, text: &str) {
        self.send(Command::SetParam {
            project: self.project,
            shot: self.shot,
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
            shot: self.shot,
            node: self.video,
        });
    }

    fn first_run(&mut self) -> TakeId {
        Self::step("Run: a Job and a Take");
        let events = self.run(None);

        assert!(
            matches!(
                events.first(),
                Some(Event::RunStarted { shot, est_cost_usd, .. })
                    if *shot == self.shot && *est_cost_usd == test_provider::EST_COST_USD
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
            matches!(&outcomes[&self.video], NodeOutcome::Failed { reason } if reason.contains(FAIL_MARKER)),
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
            },
            start: Rational::ZERO,
            in_point: Rational::ZERO,
            out_point: half_second(),
        }) {
            Reply::ClipPlaced { clip, .. } => clip,
            other => panic!("expected ClipPlaced, got {other:?}"),
        };

        self.send(Command::SelectTake {
            project: self.project,
            shot: self.shot,
            take,
        });

        let (project, shot) = (self.project, self.shot);
        let selected =
            self.until(|e| matches!(e, Event::TakeSelected { shot: s, .. } if *s == shot));
        assert_eq!(
            selected.last(),
            Some(&Event::TakeSelected {
                project,
                shot,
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
                pinned_take: None
            },
            "the Clip is still not pinned to a Take"
        );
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
                outcome: ExportOutcome::Succeeded,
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
