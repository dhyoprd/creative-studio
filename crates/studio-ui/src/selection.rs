//! The one selection the whole workspace shares. It is UI state, not project
//! data: it never goes through the API and undo never reverts it.

use studio_core::{
    Asset, AssetId, Clip, ClipId, CueId, NodeId, Owned, Owner, Project, SceneId, SetItemId, ShotId,
    Track, TrackId,
};

use crate::set_parts;

/// Something in the Set of a Shot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SetPart {
    /// A Set Item.
    Item(SetItemId),
    Environment,
}

/// What is selected. Later panels select other things; each is one more
/// variant, and every panel reads this same value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Selection {
    #[default]
    Nothing,
    Scene(SceneId),
    Shot(ShotId),
    Cue(CueId),
    /// A Node within the Node Graph of a Shot or a Cue, which stays selected
    /// with it.
    Node {
        owner: Owner,
        node: NodeId,
    },
    /// Something in the Set of a Shot, which stays selected with it.
    InSet {
        shot: ShotId,
        part: SetPart,
    },
    Clip(ClipId),
    Track(TrackId),
    /// A mesh or a splat in the Assets panel. The Shot or the Cue that was selected
    /// stays selected with it, so that its Set shows what becomes of it.
    Asset {
        asset: AssetId,
        of: Option<Owner>,
    },
}

impl From<Owner> for Selection {
    fn from(owner: Owner) -> Selection {
        match owner {
            Owner::Shot(shot) => Selection::Shot(shot),
            Owner::Cue(cue) => Selection::Cue(cue),
        }
    }
}

impl Selection {
    /// Whose Node Graph, Takes and the like the workspace shows: the selected
    /// Shot or Cue, or the one a selected Node is in.
    pub fn owner(self) -> Option<Owner> {
        match self {
            Selection::Shot(shot) => Some(shot.into()),
            Selection::Cue(cue) => Some(cue.into()),
            Selection::Node { owner, .. } => Some(owner),
            Selection::InSet { shot, .. } => Some(shot.into()),
            Selection::Nothing | Selection::Scene(_) | Selection::Clip(_) | Selection::Track(_) => {
                None
            }
            Selection::Asset { of, .. } => of,
        }
    }

    /// The same, if it is a Shot.
    pub fn shot(self) -> Option<ShotId> {
        self.owner()?.shot()
    }

    /// What [`Selection::owner`] has, as `project` holds it.
    pub(crate) fn owned_in(self, project: &Project) -> Option<Owned<'_>> {
        project.owned(self.owner()?).ok()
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

    /// The selected Asset as `project` holds it, if one is.
    pub(crate) fn asset_in(self, project: &Project) -> Option<&Asset> {
        match self {
            Selection::Asset { asset, .. } => project.asset(asset).ok(),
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

    /// What is selected of the Set of `shot`.
    pub(crate) fn part_of(self, shot: ShotId) -> Option<SetPart> {
        match self {
            Selection::InSet { shot: of, part } if of == shot => Some(part),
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
            Selection::Cue(cue) => project.cue(cue).is_some(),
            Selection::Node { owner, node } => {
                (project.owned(owner)).is_ok_and(|owned| owned.graph.node(node).is_some())
            }
            Selection::InSet { shot, part } => set_parts::find(project, shot, part).is_some(),
            Selection::Clip(clip) => project.timeline.clip(clip).is_some(),
            Selection::Track(track) => project.timeline.track(track).is_ok(),
            Selection::Asset { asset, of } => {
                let is_known = project.asset(asset).is_ok();
                if is_known && of.is_some_and(|of| project.owned(of).is_err()) {
                    return Selection::Asset { asset, of: None };
                }
                is_known
            }
        };
        if exists {
            self
        } else if let Selection::Node { .. } | Selection::InSet { .. } | Selection::Asset { .. } =
            self
        {
            // What is in it is gone; the Shot or the Cue may well not be.
            (self.owner())
                .map_or(Selection::Nothing, Selection::from)
                .within(project)
        } else {
            Selection::Nothing
        }
    }
}
