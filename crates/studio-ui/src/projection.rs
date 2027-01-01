//! The UI's copy of one open project: the latest snapshot the engine gave
//! it, rebuilt from a fresh snapshot after each `changed` event rather than
//! patched from the events (ADR-0008). Every edit it sends expects the
//! revision of this copy, so an edit made on a copy that is behind is
//! refused instead of applied to a project the user has not seen.

use studio_core::api::Snapshot;
use studio_core::{FitOfCue, Project, ProjectId, Revision};

/// A project as of some revision, and whether a newer one is known to exist.
#[derive(Debug)]
pub struct Projection {
    project: ProjectId,
    snapshot: Option<Snapshot>,
    /// The newest revision any event or refusal has said the project is at.
    known: Revision,
    /// A `snapshot` request is out.
    fetching: bool,
    /// The last `snapshot` request failed, and nothing has happened since
    /// that would make another worth sending.
    failed: bool,
}

impl Projection {
    /// The projection of a project just opened at `revision`, before its
    /// first snapshot.
    pub fn opened(project: ProjectId, revision: Revision) -> Projection {
        Projection {
            project,
            snapshot: None,
            known: revision,
            fetching: false,
            failed: false,
        }
    }

    pub fn project_id(&self) -> ProjectId {
        self.project
    }

    /// The project, once its first snapshot has arrived.
    pub fn project(&self) -> Option<&Project> {
        self.snapshot.as_ref().map(|snapshot| &snapshot.project)
    }

    /// How the project's Cues fit the Shots they are anchored to.
    pub fn cue_fits(&self) -> &[FitOfCue] {
        let snapshot = self.snapshot.as_ref();
        snapshot.map_or(&[], |snapshot| &snapshot.cue_fits)
    }

    /// The revision of the copy in hand. Edits expect it.
    pub fn revision(&self) -> Option<Revision> {
        self.snapshot.as_ref().map(|snapshot| snapshot.revision)
    }

    /// A `changed` event brought the project to `revision`.
    pub fn changed(&mut self, revision: Revision) {
        self.known = self.known.max(revision);
        self.failed = false;
    }

    /// A request expecting an older revision was refused: the project is at
    /// `current`.
    pub fn stale(&mut self, current: Revision) {
        self.known = self.known.max(current);
        self.failed = false;
    }

    /// A snapshot arrived.
    pub fn fetched(&mut self, snapshot: Snapshot) {
        self.fetching = false;
        self.failed = false;
        self.known = self.known.max(snapshot.revision);
        // A reply to an older request can't take the copy back in time.
        if self.revision().is_none_or(|have| snapshot.revision >= have) {
            self.snapshot = Some(snapshot);
        }
    }

    /// The `snapshot` request failed: nothing is out any more. It is not sent
    /// again until an event or a refusal says there is more to see.
    pub fn fetch_failed(&mut self) {
        self.fetching = false;
        self.failed = true;
    }

    /// Whether the caller should send a `snapshot` request now. It says yes
    /// once for each time the copy is behind what is known, and not again
    /// while that request is out.
    pub fn should_fetch(&mut self) -> bool {
        let behind = self.revision().is_none_or(|have| have < self.known);
        if behind && !self.fetching && !self.failed {
            self.fetching = true;
            true
        } else {
            false
        }
    }

    /// Whether the copy is as new as anything known and nothing is out.
    pub fn is_current(&self) -> bool {
        !self.fetching && self.revision().is_some_and(|have| have >= self.known)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_core::{EditRate, Format, RoutingPolicy, Storyboard, Timeline};

    fn snapshot(revision: u64) -> Snapshot {
        Snapshot {
            cue_fits: Vec::new(),
            revision: Revision(revision),
            project: Project {
                clones: Vec::new(),
                voices: Vec::new(),
                cues: Vec::new(),
                characters: Vec::new(),
                name: "Lighthouse".to_owned(),
                script: String::new(),
                edit_rate: EditRate::new(24, 1).unwrap(),
                primary_format: Format::new(1080, 1920).unwrap(),
                storyboard: Storyboard::default(),
                assets: Vec::new(),
                timeline: Timeline::default(),
                routing_policy: RoutingPolicy::default(),
            },
        }
    }

    fn opened() -> Projection {
        Projection::opened(ProjectId(1), Revision(0))
    }

    #[test]
    fn it_has_nothing_to_show_until_its_first_snapshot() {
        let mut projection = opened();

        assert!(projection.project().is_none());
        assert_eq!(projection.revision(), None);
        assert!(projection.should_fetch(), "a project just opened is behind");
        projection.fetched(snapshot(0));
        assert_eq!(projection.revision(), Some(Revision(0)));
        assert!(projection.is_current());
    }

    #[test]
    fn a_changed_event_asks_for_one_snapshot_however_many_arrive_meanwhile() {
        let mut projection = opened();
        assert!(projection.should_fetch());
        projection.fetched(snapshot(0));

        projection.changed(Revision(1));
        assert!(projection.should_fetch());
        projection.changed(Revision(2));
        projection.changed(Revision(3));
        assert!(!projection.should_fetch(), "one is already out");

        projection.fetched(snapshot(1));
        assert!(projection.should_fetch(), "it is still behind revision 3");
        projection.fetched(snapshot(3));
        assert!(!projection.should_fetch());
        assert!(projection.is_current());
    }

    #[test]
    fn an_event_for_a_revision_it_already_has_asks_for_nothing() {
        let mut projection = opened();
        assert!(projection.should_fetch());
        projection.fetched(snapshot(2));

        projection.changed(Revision(2));
        projection.changed(Revision(1));

        assert!(!projection.should_fetch());
    }

    #[test]
    fn a_gap_in_revisions_is_filled_by_a_snapshot_not_by_the_missing_events() {
        let mut projection = opened();
        assert!(projection.should_fetch());
        projection.fetched(snapshot(1));

        // Revisions 2 and 3 never arrived.
        projection.changed(Revision(4));

        assert!(projection.should_fetch());
        projection.fetched(snapshot(4));
        assert_eq!(projection.revision(), Some(Revision(4)));
    }

    #[test]
    fn a_refusal_for_a_stale_revision_asks_for_a_snapshot() {
        let mut projection = opened();
        assert!(projection.should_fetch());
        projection.fetched(snapshot(1));

        projection.stale(Revision(5));

        assert!(projection.should_fetch());
    }

    #[test]
    fn a_late_snapshot_does_not_take_the_copy_back_in_time() {
        let mut projection = opened();
        assert!(projection.should_fetch());
        projection.fetched(snapshot(3));

        projection.fetched(snapshot(2));

        assert_eq!(projection.revision(), Some(Revision(3)));
    }

    #[test]
    fn a_failed_fetch_is_asked_for_again_by_the_next_event() {
        let mut projection = opened();
        assert!(projection.should_fetch());
        projection.fetch_failed();
        assert!(!projection.should_fetch(), "not in a loop");

        projection.changed(Revision(1));
        assert!(projection.should_fetch());
    }
}
