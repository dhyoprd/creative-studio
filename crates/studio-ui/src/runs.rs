//! What the Node Graph panel knows of a Run (ADR-0006): the latest one of
//! the open project, followed through the engine's Run events. It is only
//! ever the events' own account, kept to be drawn; it is never project data
//! and it is gone with the project.

use std::collections::BTreeMap;

use studio_core::api::{Event, NodeOutcome, RunOutcome};
use studio_core::{Fallback, JobPhase, NodeId, Owner, RunId};

/// How far along one Node of a Run is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum NodeState {
    /// It is under way.
    UnderWay(UnderWay),
    /// It is done, one way or another.
    Done(NodeOutcome),
}

/// What a Node that is under way said last.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct UnderWay {
    /// What its Job is doing, if its Provider has said so.
    phase: Option<JobPhase>,
    /// How far along it is from 0 to 1, where 0 may also mean that nobody
    /// said.
    progress: f32,
}

impl UnderWay {
    /// What it is doing, in a word or a few.
    pub(crate) fn doing(&self) -> &'static str {
        match self.phase {
            None if self.progress > 0.0 => "Running",
            None => "Submitted",
            Some(JobPhase::WaitingForSlot) => "Waiting for a slot",
            Some(JobPhase::WaitingForDevice) => "Waiting for the device",
            Some(JobPhase::DownloadingWeights) => "Downloading weights",
            Some(JobPhase::Uploading) => "Uploading",
            Some(JobPhase::Queued) => "Queued",
            Some(JobPhase::Running) => "Running",
            Some(JobPhase::Saving) => "Saving",
        }
    }

    /// How many percent of it are done, if that was reported and is about
    /// what it is doing now. Only what is whole reads as 100.
    pub(crate) fn percent(&self) -> Option<u8> {
        let at_work = matches!(
            self.phase,
            None | Some(JobPhase::Running | JobPhase::DownloadingWeights)
        );
        let percent = match self.progress {
            done if done >= 1.0 => 100,
            part => (part * 100.0).round().clamp(0.0, 99.0) as u8,
        };
        (at_work && percent > 0).then_some(percent)
    }
}

/// Where a Run is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Phase {
    Running {
        /// A cancel was asked for, and the Run has not finished yet.
        cancelling: bool,
    },
    Over(RunOutcome),
}

/// One Run, as its events told it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Tracked {
    run: RunId,
    owner: Owner,
    nodes: BTreeMap<NodeId, NodeState>,
    /// The Nodes whose Job went to another Endpoint than the one compiled,
    /// each with the latest account of it.
    fallbacks: BTreeMap<NodeId, Fallback>,
    phase: Phase,
}

impl Tracked {
    pub(crate) fn phase(&self) -> &Phase {
        &self.phase
    }

    /// Where `node` is in this Run, if the Run has said anything of it.
    pub(crate) fn node(&self, node: NodeId) -> Option<&NodeState> {
        self.nodes.get(&node)
    }

    /// How the Job of `node` came to run elsewhere than compiled, if it did.
    pub(crate) fn fallback(&self, node: NodeId) -> Option<&Fallback> {
        self.fallbacks.get(&node)
    }

    fn is_running(&self) -> bool {
        matches!(self.phase, Phase::Running { .. })
    }
}

/// The latest Run of the open project.
#[derive(Debug, Default)]
pub(crate) struct Runs {
    latest: Option<Tracked>,
    /// A Run was asked for, and the engine has not said it started.
    starting: bool,
}

impl Runs {
    /// Takes in an event of the open project. Anything that is not about the
    /// latest Run is not about what is shown.
    pub(crate) fn apply(&mut self, event: &Event) {
        match event {
            Event::RunStarted { run, owner, .. } => {
                self.starting = false;
                self.latest = Some(Tracked {
                    run: *run,
                    owner: *owner,
                    nodes: BTreeMap::new(),
                    fallbacks: BTreeMap::new(),
                    phase: Phase::Running { cancelling: false },
                });
            }
            Event::JobSubmitted { run, node, .. } => {
                if let Some(latest) = self.of_run(*run) {
                    let submitted = NodeState::UnderWay(UnderWay::default());
                    latest.nodes.entry(*node).or_insert(submitted);
                }
            }
            Event::FallbackUsed {
                run,
                node,
                fallback,
                ..
            } => {
                if let Some(latest) = self.of_run(*run) {
                    latest.fallbacks.insert(*node, (**fallback).clone());
                }
            }
            Event::NodeProgress {
                run,
                node,
                progress,
                phase,
                ..
            } => {
                if let Some(latest) = self.of_run(*run) {
                    // A Node that is done stays as it ended.
                    let now = UnderWay {
                        phase: *phase,
                        progress: *progress,
                    };
                    let state = latest
                        .nodes
                        .entry(*node)
                        .or_insert(NodeState::UnderWay(now));
                    if let NodeState::UnderWay(was) = state {
                        *was = now;
                    }
                }
            }
            Event::NodeFinished {
                run, node, outcome, ..
            } => {
                if let Some(latest) = self.of_run(*run) {
                    latest.nodes.insert(*node, NodeState::Done(outcome.clone()));
                }
            }
            Event::RunFinished { run, outcome, .. } => {
                if let Some(latest) = self.of_run(*run) {
                    // A Node that never finished, as in a cancelled Run, has
                    // nothing more to say.
                    latest
                        .nodes
                        .retain(|_, state| matches!(state, NodeState::Done(_)));
                    latest.phase = Phase::Over(outcome.clone());
                }
            }
            Event::Changed { .. }
            | Event::TakeSelected { .. }
            // The Jobs panel takes these in.
            | Event::JobUpdated { .. }
            | Event::WaveformReady { .. }
            | Event::AnalysisStarted { .. }
            | Event::AnalysisProgress { .. }
            | Event::AnalysisFinished { .. }
            | Event::VoiceCloningFinished { .. }
            // The Preview Viewport takes these in.
            | Event::Preview { .. }
            | Event::ExportProgress { .. }
            | Event::ExportFinished { .. }
            // Playback is the Preview Viewport's own.
            | Event::PlaybackStarted { .. }
            | Event::PlaybackPosition { .. }
            | Event::PlaybackSound { .. }
            | Event::PlaybackPaused { .. }
            | Event::PlaybackStopped { .. } => {}
        }
    }

    /// A Run is on its way to the engine.
    pub(crate) fn starting(&mut self) {
        self.starting = true;
    }

    /// The engine refused the Run that was asked for.
    pub(crate) fn start_refused(&mut self) {
        self.starting = false;
    }

    /// Whether another Run may be asked for: none is under way or on its
    /// way, so that a double click can't start two.
    pub(crate) fn is_idle(&self) -> bool {
        !self.starting && self.active().is_none()
    }

    /// Whether a Run was asked for and its `RunStarted` event has not
    /// arrived yet.
    pub(crate) fn is_starting(&self) -> bool {
        self.starting
    }

    /// The Run that is under way, if one is.
    pub(crate) fn active(&self) -> Option<RunId> {
        self.latest
            .as_ref()
            .filter(|latest| latest.is_running())
            .map(|latest| latest.run)
    }

    /// Whose Run is under way, if one is.
    pub(crate) fn active_owner(&self) -> Option<Owner> {
        let latest = self.latest.as_ref().filter(|latest| latest.is_running());
        latest.map(|latest| latest.owner)
    }

    /// Whether a cancel of the Run under way has been asked for.
    pub(crate) fn is_cancelling(&self) -> bool {
        matches!(
            self.latest.as_ref().map(Tracked::phase),
            Some(Phase::Running { cancelling: true })
        )
    }

    /// A cancel of the Run under way is on its way to the engine.
    pub(crate) fn cancelling(&mut self) {
        if let Some(latest) = self.latest.as_mut().filter(|latest| latest.is_running()) {
            latest.phase = Phase::Running { cancelling: true };
        }
    }

    /// The engine refused the cancel: the Run goes on until it says it is over.
    pub(crate) fn cancel_refused(&mut self) {
        if let Some(latest) = self.latest.as_mut().filter(|latest| latest.is_running()) {
            latest.phase = Phase::Running { cancelling: false };
        }
    }

    /// The latest Run, if it is of `owner`.
    pub(crate) fn of(&self, owner: Owner) -> Option<&Tracked> {
        self.latest.as_ref().filter(|latest| latest.owner == owner)
    }

    fn of_run(&mut self, run: RunId) -> Option<&mut Tracked> {
        self.latest.as_mut().filter(|latest| latest.run == run)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_core::api::Event;
    use studio_core::{EndpointId, Estimate, JobId, ProjectId, ShotId};

    const PROJECT: ProjectId = ProjectId(1);
    const RUN: RunId = RunId(7);
    const SHOT: Owner = Owner::Shot(ShotId(3));

    fn started(run: RunId, owner: Owner) -> Event {
        Event::RunStarted {
            project: PROJECT,
            run,
            owner,
            est_cost_usd: 0.01,
        }
    }

    fn finished(node: u64, outcome: NodeOutcome) -> Event {
        Event::NodeFinished {
            project: PROJECT,
            run: RUN,
            node: NodeId(node),
            outcome,
        }
    }

    fn progress(node: u64, progress: f32) -> Event {
        reported(node, progress, None)
    }

    fn reported(node: u64, progress: f32, phase: Option<JobPhase>) -> Event {
        Event::NodeProgress {
            project: PROJECT,
            run: RUN,
            node: NodeId(node),
            progress,
            phase,
        }
    }

    /// What Node 1 of the Shot's Run says it is doing, and how far it is.
    fn shown(runs: &Runs) -> (&'static str, Option<u8>) {
        match runs.of(SHOT).unwrap().node(NodeId(1)) {
            Some(NodeState::UnderWay(at)) => (at.doing(), at.percent()),
            other => panic!("expected a Node under way, got {other:?}"),
        }
    }

    fn over(outcome: RunOutcome) -> Event {
        Event::RunFinished {
            project: PROJECT,
            run: RUN,
            outcome,
            take: None,
        }
    }

    #[test]
    fn a_run_is_active_from_its_start_to_its_finish() {
        let mut runs = Runs::default();
        assert_eq!(runs.active(), None);

        runs.apply(&started(RUN, SHOT));
        assert_eq!(runs.active(), Some(RUN));

        runs.apply(&over(RunOutcome::Succeeded));
        assert_eq!(runs.active(), None);
        assert_eq!(
            runs.of(SHOT).map(Tracked::phase),
            Some(&Phase::Over(RunOutcome::Succeeded)),
            "what it did stays to be read"
        );
    }

    #[test]
    fn each_node_shows_its_progress_then_its_outcome() {
        let mut runs = Runs::default();
        runs.apply(&started(RUN, SHOT));

        runs.apply(&progress(1, 0.5));
        assert_eq!(shown(&runs), ("Running", Some(50)));

        runs.apply(&finished(1, NodeOutcome::Executed));
        assert_eq!(
            runs.of(SHOT).unwrap().node(NodeId(1)),
            Some(&NodeState::Done(NodeOutcome::Executed))
        );
    }

    #[test]
    fn a_node_shows_its_phase_and_only_progress_that_was_reported() {
        let mut runs = Runs::default();
        runs.apply(&started(RUN, SHOT));
        let mut after = |progress, phase| {
            runs.apply(&reported(1, progress, Some(phase)));
            shown(&runs)
        };

        // The engine sends 0 for a Provider that said nothing.
        assert_eq!(
            after(0.0, JobPhase::WaitingForSlot),
            ("Waiting for a slot", None)
        );
        assert_eq!(after(0.0, JobPhase::Uploading), ("Uploading", None));
        assert_eq!(after(0.0, JobPhase::Queued), ("Queued", None));
        assert_eq!(after(0.0, JobPhase::Running), ("Running", None));
        assert_eq!(after(0.25, JobPhase::Running), ("Running", Some(25)));
        assert_eq!(after(0.999, JobPhase::Running), ("Running", Some(99)));
        assert_eq!(after(f32::NAN, JobPhase::Running), ("Running", None));
        // How far the Model came is no measure of the saving.
        assert_eq!(after(1.0, JobPhase::Saving), ("Saving", None));
    }

    #[test]
    fn a_submitted_node_says_so_until_its_provider_says_more() {
        let mut runs = Runs::default();
        runs.apply(&started(RUN, SHOT));
        let submitted = Event::JobSubmitted {
            project: PROJECT,
            run: RUN,
            node: NodeId(1),
            endpoint: EndpointId("test/one".to_owned()),
            job: JobId("1".to_owned()),
        };

        runs.apply(&submitted);
        assert_eq!(shown(&runs), ("Submitted", None));

        runs.apply(&reported(1, 0.0, Some(JobPhase::Queued)));
        runs.apply(&submitted);
        assert_eq!(shown(&runs), ("Queued", None), "it knows more by now");
    }

    #[test]
    fn a_fallback_stays_known_after_its_node_is_done() {
        let fallback = Fallback {
            voice_references: None,
            references: None,
            camera: None,
            chosen: EndpointId("test/one".to_owned()),
            ran_on: EndpointId("test/two".to_owned()),
            other_model: None,
            tried: Vec::new(),
            changed: Vec::new(),
        };
        let mut runs = Runs::default();
        runs.apply(&started(RUN, SHOT));
        runs.apply(&Event::FallbackUsed {
            project: PROJECT,
            run: RUN,
            node: NodeId(1),
            fallback: Box::new(fallback.clone()),
            cost: Estimate::default(),
        });
        runs.apply(&finished(1, NodeOutcome::Executed));
        runs.apply(&over(RunOutcome::Succeeded));

        let run = runs.of(SHOT).unwrap();
        assert_eq!(run.fallback(NodeId(1)), Some(&fallback));
        assert_eq!(run.fallback(NodeId(2)), None);
    }

    #[test]
    fn a_late_progress_report_does_not_undo_an_outcome() {
        let mut runs = Runs::default();
        runs.apply(&started(RUN, SHOT));
        runs.apply(&finished(1, NodeOutcome::Skipped));

        runs.apply(&progress(1, 0.2));

        assert_eq!(
            runs.of(SHOT).unwrap().node(NodeId(1)),
            Some(&NodeState::Done(NodeOutcome::Skipped))
        );
    }

    #[test]
    fn a_node_cut_short_by_a_cancel_shows_no_progress_once_the_run_is_over() {
        let mut runs = Runs::default();
        runs.apply(&started(RUN, SHOT));
        runs.apply(&progress(1, 0.5));
        runs.apply(&finished(2, NodeOutcome::MemoryHit));

        runs.apply(&over(RunOutcome::Cancelled));

        let run = runs.of(SHOT).unwrap();
        assert_eq!(run.node(NodeId(1)), None);
        assert_eq!(
            run.node(NodeId(2)),
            Some(&NodeState::Done(NodeOutcome::MemoryHit))
        );
    }

    #[test]
    fn a_new_run_forgets_the_last_and_events_of_an_old_run_are_ignored() {
        let mut runs = Runs::default();
        runs.apply(&started(RUN, SHOT));
        runs.apply(&finished(1, NodeOutcome::Executed));

        runs.apply(&started(RunId(8), ShotId(4).into()));
        runs.apply(&finished(1, NodeOutcome::Skipped));

        assert!(runs.of(SHOT).is_none(), "it is not about this Shot");
        assert_eq!(runs.of(ShotId(4).into()).unwrap().node(NodeId(1)), None);
    }

    #[test]
    fn a_run_asked_for_blocks_another_until_it_starts_or_is_refused() {
        let mut runs = Runs::default();
        assert!(runs.is_idle());

        runs.starting();
        assert!(!runs.is_idle(), "a second click would start a second Run");
        runs.start_refused();
        assert!(runs.is_idle());

        runs.starting();
        runs.apply(&started(RUN, SHOT));
        assert!(!runs.is_idle(), "it is under way now");
        runs.apply(&over(RunOutcome::Succeeded));
        assert!(runs.is_idle());
    }

    #[test]
    fn a_refused_cancel_leaves_the_run_cancellable() {
        let mut runs = Runs::default();
        runs.apply(&started(RUN, SHOT));
        runs.cancelling();

        runs.cancel_refused();

        assert!(!runs.is_cancelling());
        assert_eq!(runs.active(), Some(RUN));
    }

    #[test]
    fn asking_for_a_cancel_is_remembered_until_the_run_is_over() {
        let mut runs = Runs::default();
        runs.cancelling();
        assert!(!runs.is_cancelling(), "there was nothing to cancel");

        runs.apply(&started(RUN, SHOT));
        runs.cancelling();
        assert!(runs.is_cancelling());
        assert_eq!(runs.active(), Some(RUN), "it still runs until it says");

        runs.apply(&over(RunOutcome::Cancelled));
        assert!(!runs.is_cancelling());
    }
}
