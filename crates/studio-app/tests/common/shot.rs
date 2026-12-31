//! The Shot the Run tests share: a prompt feeding a Text-to-video Output
//! Node, and what a Run of it yields.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use studio_core::api::{Command, Event, NodeOutcome, Reply, RunOutcome};
use studio_core::{
    CostClass, Error, ExecCtx, ExecError, Executor, NodeId, NodeTypeDescriptor, NodeTypeId,
    NodeVersion, ParamValue, PortDecl, PortType, ProjectId, Rational, RunId, ShotId, Take, TakeId,
    Value, Values,
};

use super::TestRoot;

/// An unplaced Shot whose Node Graph is a prompt feeding a half-second
/// Text-to-video Output Node.
pub struct Shot<'a> {
    pub root: &'a TestRoot,
    pub project: ProjectId,
    pub shot: ShotId,
    pub prompt: NodeId,
    pub video: NodeId,
}

impl<'a> Shot<'a> {
    pub fn new(root: &'a TestRoot) -> Self {
        let (project, _, _) = root.create("Pilot", "");
        Self::in_project(root, project)
    }

    pub fn in_project(root: &'a TestRoot, project: ProjectId) -> Self {
        let shot = root.create_shot(project, None, "Lighthouse").unwrap();
        let (prompt, video) = branch(root, project, shot, "A lighthouse at dusk");
        Shot {
            root,
            project,
            shot,
            prompt,
            video,
        }
    }

    /// Adds another prompt feeding its own Text-to-video Output Node, and
    /// returns the two Nodes.
    pub fn add_branch(&self, text: &str) -> (NodeId, NodeId) {
        branch(self.root, self.project, self.shot, text)
    }

    /// Adds a Node of `node_type` fed by the first branch's video, on its
    /// `video` input.
    pub fn feed_video_into(&self, node_type: &str) -> NodeId {
        let node = self.root.add_node(self.project, self.shot, node_type, []);
        self.root.connect(
            self.project,
            self.shot,
            (self.video, "video"),
            (node, "video"),
        );
        node
    }

    /// Rewrites the text of the prompt Node `prompt`.
    pub fn set_text(&self, prompt: NodeId, text: &str) {
        self.root
            .apply(Command::SetParam {
                project: self.project,
                owner: self.shot.into(),
                node: prompt,
                name: "text".to_owned(),
                value: Some(ParamValue::Text(text.to_owned())),
            })
            .unwrap();
    }

    pub fn run(&self) -> Result<RunId, Error> {
        self.root.run(self.project, self.shot, None)
    }

    /// Runs `targets` and their ancestors.
    pub fn run_targets(&self, targets: &[NodeId]) -> Result<RunId, Error> {
        self.root
            .run(self.project, self.shot, Some(targets.to_vec()))
    }

    /// Runs the Shot and returns every event up to its Run finishing.
    pub fn run_to_end(&self) -> (RunId, Vec<Event>) {
        self.finish(|| self.run())
    }

    /// [`Shot::run_to_end`] of `targets` and their ancestors.
    pub fn run_targets_to_end(&self, targets: &[NodeId]) -> (RunId, Vec<Event>) {
        self.finish(|| self.run_targets(targets))
    }

    /// Every event of the Run `start` starts.
    fn finish(&self, start: impl FnOnce() -> Result<RunId, Error>) -> (RunId, Vec<Event>) {
        let events = self.root.engine.subscribe();
        let run = start().unwrap();
        (run, until_finished(&events, run))
    }

    pub fn takes(&self) -> (Vec<Take>, Option<TakeId>) {
        match self
            .root
            .send(Command::ListTakes {
                project: self.project,
                owner: self.shot.into(),
            })
            .unwrap()
        {
            Reply::Takes { takes, selected } => (takes, selected),
            other => panic!("expected Takes, got {other:?}"),
        }
    }

    pub fn select(&self, take: TakeId) -> Result<Reply, Error> {
        self.root.send(Command::SelectTake {
            project: self.project,
            owner: self.shot.into(),
            take,
        })
    }
}

/// How each Node of a Run finished.
pub fn outcomes(events: &[Event]) -> BTreeMap<NodeId, NodeOutcome> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::NodeFinished { node, outcome, .. } => Some((*node, outcome.clone())),
            _ => None,
        })
        .collect()
}

/// The Nodes a Run submitted a Job for.
pub fn submitted(events: &[Event]) -> Vec<NodeId> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::JobSubmitted { node, .. } => Some(*node),
            _ => None,
        })
        .collect()
}

/// Every event up to and including `run`'s `run_finished`.
pub fn until_finished(events: &Receiver<Event>, run: RunId) -> Vec<Event> {
    let mut seen = Vec::new();
    loop {
        let event = events
            .recv_timeout(Duration::from_secs(60))
            .unwrap_or_else(|_| panic!("the Run never finished; saw {seen:#?}"));
        let done = matches!(&event, Event::RunFinished { run: r, .. } if *r == run);
        seen.push(event);
        if done {
            return seen;
        }
    }
}

/// The Take a finished Run yielded.
pub fn yielded(events: &[Event]) -> TakeId {
    match events.last() {
        Some(Event::RunFinished {
            outcome: RunOutcome::Succeeded,
            take: Some(take),
            ..
        }) => *take,
        other => panic!("expected a Run that yielded a Take, got {other:?}"),
    }
}

/// A prompt saying `text` feeding a half-second Text-to-video Output Node,
/// added to `shot`.
fn branch(root: &TestRoot, project: ProjectId, shot: ShotId, text: &str) -> (NodeId, NodeId) {
    let prompt = root.add_node(
        project,
        shot,
        "prompt",
        [("text", ParamValue::Text(text.to_owned()))],
    );
    let half_second = ParamValue::Rational(Rational::new(1, 2).unwrap());
    let video = root.add_node(project, shot, "text_to_video", [("duration", half_second)]);
    root.connect(project, shot, (prompt, "text"), (video, "prompt"));
    root.set_output(project, shot, video);
    (prompt, video)
}

/// A Node type that takes video, which no M1 Node type does, so the
/// Text-to-video Node can have a descendant.
pub const VIDEO_NAME: &str = "video_name";

/// Puts the blob hash of its video on its `text` output.
struct VideoName;

impl Executor for VideoName {
    fn execute(&self, _: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let video = inputs
            .get("video")
            .and_then(Value::as_media)
            .ok_or_else(|| ExecError::failed("no video"))?;
        let name = Value::Text(video.blob.to_hex());
        Ok(Values::from([("text".to_owned(), name)]))
    }
}

/// The test composition root, with [`VIDEO_NAME`] registered beside the M1
/// Node types.
pub fn root_with_video_name() -> TestRoot {
    TestRoot::with_services(|services| {
        let mut node_types = studio_app::nodes::node_types();
        node_types
            .register(
                NodeTypeDescriptor {
                    ordered_params: Vec::new(),
                    ranges: BTreeMap::new(),
                    id: NodeTypeId::new(VIDEO_NAME),
                    version: NodeVersion::Native(1),
                    inputs: vec![PortDecl::new("video", PortType::Video)],
                    outputs: vec![PortDecl::new("text", PortType::Text)],
                    params: BTreeMap::new(),
                    added_params: BTreeSet::new(),
                    reads_set: false,
                    cost: CostClass::Cheap,
                    capability: None,
                },
                Arc::new(VideoName),
            )
            .unwrap();
        services.node_types = Arc::new(node_types);
    })
}
