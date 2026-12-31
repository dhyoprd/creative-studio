//! The one selection the whole workspace shares. It is UI state, not project
//! data: it never goes through the API and undo never reverts it.

use studio_core::{Clip, ClipId, NodeId, Project, SceneId, ShotId, Track, TrackId};

/// What is selected. Later panels select other things; each is one more
/// variant, and every panel reads this same value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Selection {
    #[default]
    Nothing,
    Scene(SceneId),
    Shot(ShotId),
    /// A Node within a Shot's Node Graph. The Shot stays selected with it.
    Node {
        shot: ShotId,
        node: NodeId,
    },
    Clip(ClipId),
    Track(TrackId),
}

impl Selection {
    /// The Shot whose Node Graph, Takes and the like the workspace shows:
    /// the selected Shot, or the Shot a selected Node is in.
    pub fn shot(self) -> Option<ShotId> {
        match self {
            Selection::Shot(shot) | Selection::Node { shot, .. } => Some(shot),
            Selection::Nothing | Selection::Scene(_) | Selection::Clip(_) | Selection::Track(_) => {
                None
            }
        }
    }

    /// The selected Clip as `project` holds it, if one is.
    pub(crate) fn clip_in(self, project: &Project) -> Option<&Clip> {
        match self {
            Selection::Clip(clip) => project.timeline.clip(clip).map(|(_, clip)| clip),
            _ => None,
        }
    }

    /// The selected Track as `project` holds it, if one is.
    pub(crate) fn track_in(self, project: &Project) -> Option<&Track> {
        match self {
            Selection::Track(track) => project.timeline.track(track).ok(),
            _ => None,
        }
    }

    /// Whether it is on the Timeline.
    pub(crate) fn is_on_timeline(self) -> bool {
        matches!(self, Selection::Clip(_) | Selection::Track(_))
    }

    /// The selected Node, if one is.
    pub fn node(self) -> Option<NodeId> {
        match self {
            Selection::Node { node, .. } => Some(node),
            _ => None,
        }
    }

    /// What is still selected once `project` has changed: the selection, or
    /// nothing if what it named is gone.
    pub(crate) fn within(self, project: &Project) -> Selection {
        let storyboard = &project.storyboard;
        let exists = match self {
            Selection::Nothing => true,
            Selection::Scene(scene) => storyboard.scenes.iter().any(|s| s.id == scene),
            Selection::Shot(shot) => storyboard.shot(shot).is_some(),
            Selection::Node { shot, node } => storyboard
                .shot(shot)
                .is_some_and(|shot| shot.graph.node(node).is_some()),
            Selection::Clip(clip) => project.timeline.clip(clip).is_some(),
            Selection::Track(track) => project.timeline.track(track).is_ok(),
        };
        if exists {
            self
        } else if let Selection::Node { shot, .. } = self {
            // The Node is gone; its Shot may well not be.
            Selection::Shot(shot).within(project)
        } else {
            Selection::Nothing
        }
    }
}
