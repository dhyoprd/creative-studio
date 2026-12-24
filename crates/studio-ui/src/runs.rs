//! What the Node Graph panel knows of a Run (ADR-0006): the latest one of
//! the open project, followed through the engine's Run events. It is only
//! ever the events' own account, kept to be drawn; it is never project data
//! and it is gone with the project.

use std::collections::BTreeMap;

use studio_core::api::{Event, NodeOutcome, RunOutcome};
use studio_core::{NodeId, RunId, ShotId};

/// How far along one Node of a Run is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum NodeState {
    /// Its Job is under way, this far from 0 to 1.
    Progress(f32),
    /// It is done, one way or another.
    Done(NodeOutcome),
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
    shot: ShotId,
    nodes: BTreeMap<NodeId, NodeState>,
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
            Event::RunStarted { run, shot, .. } => {
                self.starting = false;
                self.latest = Some(Tracked {
                    run: *run,
                    shot: *shot,
                    nodes: BTreeMap::new(),
                    phase: Phase::Running { cancelling: false },
                });
            }
            Event::JobSubmitted { run, node, .. } => {
                if let Some(latest) = self.of_run(*run) {
                    latest
                        .nodes
                        .entry(*node)
                        .or_insert(NodeState::Progress(0.0));
                }
            }
            Event::NodeProgress {
                run,
                node,
                progress,
                ..
            } => {
                if let Some(latest) = self.of_run(*run) {
                    // A Node that is done stays as it ended.
                    let state = latest
                        .nodes
                        .entry(*node)
                        .or_insert(NodeState::Progress(0.0));
                    if let NodeState::Progress(was) = state {
                        *was = progress.clamp(0.0, 1.0);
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
            // The Job that took over is announced like any other.
            | Event::FallbackUsed { .. }
            // The ledger's news of a Job, which may belong to no Run.
            | Event::JobUpdated { .. }
            // The Preview Viewport takes these in.
            | Event::Preview { .. }
            | Event::ExportProgress { .. }
            | Event::ExportFinished { .. }
            // Playback is the Preview Viewport's own.
            | Event::PlaybackStarted { .. }
            | Event::PlaybackPosition { .. }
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

    /// The latest Run, if it is of `shot`.
    pub(crate) fn of(&self, shot: ShotId) -> Option<&Tracked> {
        self.latest.as_ref().filter(|latest| latest.shot == shot)
    }

    fn of_run(&mut self, run: RunId) -> Option<&mut Tracked> {
        self.latest.as_mut().filter(|latest| latest.run == run)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_core::ProjectId;
    use studio_core::api::Event;

    const PROJECT: ProjectId = ProjectId(1);
    const RUN: RunId = RunId(7);
    const SHOT: ShotId = ShotId(3);

    fn started(run: RunId, shot: ShotId) -> Event {
        Event::RunStarted {
            project: PROJECT,
            run,
            shot,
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
        Event::NodeProgress {
            project: PROJECT,
            run: RUN,
            node: NodeId(node),
            progress,
            phase: None,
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
        assert_eq!(
            runs.of(SHOT).unwrap().node(NodeId(1)),
            Some(&NodeState::Progress(0.5))
        );

        runs.apply(&finished(1, NodeOutcome::Executed));
        assert_eq!(
            runs.of(SHOT).unwrap().node(NodeId(1)),
            Some(&NodeState::Done(NodeOutcome::Executed))
        );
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

        runs.apply(&started(RunId(8), ShotId(4)));
        runs.apply(&finished(1, NodeOutcome::Skipped));

        assert!(runs.of(SHOT).is_none(), "it is not about this Shot");
        assert_eq!(runs.of(ShotId(4)).unwrap().node(NodeId(1)), None);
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
