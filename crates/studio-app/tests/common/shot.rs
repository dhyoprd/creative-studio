//! The Shot the Run tests share: a prompt feeding a Text-to-video Output
//! Node, and what a Run of it yields.

use std::collections::BTreeMap;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use studio_core::api::{Command, Event, NodeOutcome, Reply, RunOutcome};
use studio_core::{Error, NodeId, ParamValue, ProjectId, Rational, RunId, ShotId, Take, TakeId};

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
                shot: self.shot,
                node: prompt,
                name: "text".to_owned(),
                value: Some(ParamValue::Text(text.to_owned())),
            })
            .unwrap();
    }

    pub fn run(&self) -> Result<RunId, Error> {
        self.run_targets(&[])
    }

    /// Runs `targets` and their ancestors, or with none the whole graph.
    pub fn run_targets(&self, targets: &[NodeId]) -> Result<RunId, Error> {
        match self.root.send(Command::Run {
            project: self.project,
            shot: self.shot,
            targets: targets.to_vec(),
        })? {
            Reply::RunStarted { run } => Ok(run),
            other => panic!("expected RunStarted, got {other:?}"),
        }
    }

    /// Runs the Shot and returns every event up to its Run finishing.
    pub fn run_to_end(&self) -> (RunId, Vec<Event>) {
        self.run_targets_to_end(&[])
    }

    /// [`Shot::run_to_end`] of `targets` and their ancestors.
    pub fn run_targets_to_end(&self, targets: &[NodeId]) -> (RunId, Vec<Event>) {
        let events = self.root.engine.subscribe();
        let run = self.run_targets(targets).unwrap();
        (run, until_finished(&events, run))
    }

    pub fn takes(&self) -> (Vec<Take>, Option<TakeId>) {
        match self
            .root
            .send(Command::ListTakes {
                project: self.project,
                shot: self.shot,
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
            shot: self.shot,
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
