//! The one selection the whole workspace shares. It is UI state, not project
//! data: it never goes through the API and undo never reverts it.

use studio_core::{Project, SceneId, ShotId};

/// What is selected. Later panels select other things; each is one more
/// variant, and every panel reads this same value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Selection {
    #[default]
    Nothing,
    Scene(SceneId),
    Shot(ShotId),
}

impl Selection {
    /// What is still selected once `project` has changed: the selection, or
    /// nothing if what it named is gone.
    pub(crate) fn within(self, project: &Project) -> Selection {
        let storyboard = &project.storyboard;
        let exists = match self {
            Selection::Nothing => true,
            Selection::Scene(scene) => storyboard.scenes.iter().any(|s| s.id == scene),
            Selection::Shot(shot) => storyboard
                .scenes
                .iter()
                .flat_map(|scene| &scene.shots)
                .chain(&storyboard.unplaced)
                .any(|s| s.id == shot),
        };
        if exists { self } else { Selection::Nothing }
    }
}
