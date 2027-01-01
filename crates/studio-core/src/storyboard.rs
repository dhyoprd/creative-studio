//! The Storyboard: a project's single planned sequence of Scenes and Shots,
//! and the rules for restructuring it. Every operation either succeeds whole
//! or changes nothing.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::camera::CameraPath;
use crate::error::Error;
use crate::graph::NodeGraph;
use crate::lights::Environment;
use crate::ordered::{check_name, insertion, reorder};
use crate::sets::{Location, Set, SetHolder, SetItems};
use crate::take::{Take, TakeId};

/// A Scene's id within its project. Ids are never reused, even after a
/// delete, so a handle kept to a deleted Scene is refused rather than
/// reaching a newer one.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct SceneId(pub u64);

/// A Shot's id within its project. Like [`SceneId`], never reused.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct ShotId(pub u64);

impl fmt::Display for SceneId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl fmt::Display for ShotId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A project's single planned sequence: its Scenes in order, each with its
/// Shots in order, and the unplaced Shots that belong to no Scene yet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Storyboard {
    pub scenes: Vec<Scene>,
    /// Shots outside any Scene, in order.
    pub unplaced: Vec<Shot>,
}

/// A narrative unit of the Storyboard set in one continuous place and time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Scene {
    pub id: SceneId,
    pub name: String,
    /// The 3D content that its Shots share. Left out while there is none.
    #[serde(default, skip_serializing_if = "Location::is_empty")]
    pub location: Location,
    /// The Scene's Shots, in order.
    pub shots: Vec<Shot>,
}

/// One continuous virtual-camera take, owning exactly one Node Graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Shot {
    pub id: ShotId,
    pub name: String,
    pub graph: NodeGraph,
    /// What it has of its own of the 3D space it is filmed in, with its
    /// virtual camera.
    #[serde(default)]
    pub set: Set,
    /// Every Take the Shot's Runs yielded, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub takes: Vec<Take>,
    /// The Take Clips of this Shot follow, if it has any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_take: Option<TakeId>,
}

impl Scene {
    /// A new, empty Scene.
    pub(crate) fn new(id: SceneId, name: String) -> Scene {
        Scene {
            id,
            name,
            location: Location::default(),
            shots: Vec::new(),
        }
    }
}

impl Shot {
    /// A new Shot owning one empty Node Graph, so it is editable at once.
    pub(crate) fn new(id: ShotId, name: String) -> Shot {
        Shot {
            id,
            name,
            graph: NodeGraph::default(),
            set: Set::default(),
            takes: Vec::new(),
            selected_take: None,
        }
    }
}

/// Where a Shot sits: in a Scene or unplaced, at a position. A position of
/// `None` means after the last Shot there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Slot {
    pub(crate) scene: Option<SceneId>,
    pub(crate) index: Option<usize>,
}

impl Storyboard {
    /// Inserts `scene` at `index`, or after the last Scene.
    pub(crate) fn insert_scene(&mut self, scene: Scene, index: Option<usize>) -> Result<(), Error> {
        check_name("a Scene", &scene.name)?;
        let index = insertion(index, self.scenes.len(), "Scene")?;
        self.scenes.insert(index, scene);
        Ok(())
    }

    /// Removes a Scene with all its Shots, returning it and where it was.
    pub(crate) fn remove_scene(&mut self, scene: SceneId) -> Result<(Scene, usize), Error> {
        let index = self.scene_index(scene)?;
        Ok((self.scenes.remove(index), index))
    }

    /// Renames a Scene, returning its old name.
    pub(crate) fn rename_scene(&mut self, scene: SceneId, name: String) -> Result<String, Error> {
        check_name("a Scene", &name)?;
        let index = self.scene_index(scene)?;
        Ok(std::mem::replace(&mut self.scenes[index].name, name))
    }

    /// Moves a Scene to `index` among the Scenes, returning where it was.
    pub(crate) fn reorder_scene(&mut self, scene: SceneId, index: usize) -> Result<usize, Error> {
        let from = self.scene_index(scene)?;
        reorder(&mut self.scenes, from, index, "Scene")?;
        Ok(from)
    }

    /// Inserts `shot` at `slot`.
    pub(crate) fn insert_shot(&mut self, shot: Shot, slot: Slot) -> Result<(), Error> {
        check_name("a Shot", &shot.name)?;
        let shots = self.shots_mut(slot.scene)?;
        let index = insertion(slot.index, shots.len(), "Shot")?;
        shots.insert(index, shot);
        Ok(())
    }

    /// Removes a Shot, returning it and the exact slot it was in.
    pub(crate) fn remove_shot(&mut self, shot: ShotId) -> Result<(Shot, Slot), Error> {
        let (scene, index) = self.locate_shot(shot)?;
        let removed = self.shots_mut(scene)?.remove(index);
        let slot = Slot {
            scene,
            index: Some(index),
        };
        Ok((removed, slot))
    }

    /// Renames a Shot, returning its old name.
    pub(crate) fn rename_shot(&mut self, shot: ShotId, name: String) -> Result<String, Error> {
        check_name("a Shot", &name)?;
        let (scene, index) = self.locate_shot(shot)?;
        Ok(std::mem::replace(
            &mut self.shots_mut(scene)?[index].name,
            name,
        ))
    }

    /// Gives a Shot's virtual camera another path, returning its old one.
    pub(crate) fn set_camera(
        &mut self,
        shot: ShotId,
        camera: CameraPath,
    ) -> Result<CameraPath, Error> {
        Ok(std::mem::replace(
            &mut self.shot_mut(shot)?.set.camera,
            camera,
        ))
    }

    /// Gives a Scene's Location another environment or none, returning its old
    /// one.
    pub(crate) fn set_environment(
        &mut self,
        scene: SceneId,
        environment: Option<Environment>,
    ) -> Result<Option<Environment>, Error> {
        let index = self.scene_index(scene)?;
        let location = &mut self.scenes[index].location;
        Ok(std::mem::replace(&mut location.environment, environment))
    }

    /// What a Location or a Shot's own Set holds, to edit.
    pub(crate) fn set_items_mut(&mut self, holder: SetHolder) -> Result<&mut SetItems, Error> {
        match holder {
            SetHolder::Scene(scene) => {
                let index = self.scene_index(scene)?;
                Ok(&mut self.scenes[index].location.items)
            }
            SetHolder::Shot(shot) => Ok(&mut self.shot_mut(shot)?.set.items),
        }
    }

    /// Moves a Shot to `to`, within its Scene or to another Scene or the
    /// unplaced Shots, returning the exact slot it was in. `to.index` is the
    /// Shot's position once moved.
    pub(crate) fn move_shot(&mut self, shot: ShotId, to: Slot) -> Result<Slot, Error> {
        let (scene, index) = self.locate_shot(shot)?;
        let destination = self.shots_mut(to.scene)?.len();
        // The Shot leaves its old place first, so within one Scene the
        // destination has one Shot fewer.
        let room = if to.scene == scene {
            destination - 1
        } else {
            destination
        };
        let at = insertion(to.index, room, "Shot")?;
        let moved = self.shots_mut(scene)?.remove(index);
        self.shots_mut(to.scene)?.insert(at, moved);
        Ok(Slot {
            scene,
            index: Some(index),
        })
    }

    pub(crate) fn scene(&self, scene: SceneId) -> Option<&Scene> {
        self.scenes.iter().find(|s| s.id == scene)
    }

    /// A Shot, wherever it is.
    pub fn shot(&self, shot: ShotId) -> Option<&Shot> {
        self.shots().find(|s| s.id == shot)
    }

    /// A Shot, wherever it is, to edit.
    pub(crate) fn shot_mut(&mut self, shot: ShotId) -> Result<&mut Shot, Error> {
        let (scene, index) = self.locate_shot(shot)?;
        Ok(&mut self.shots_mut(scene)?[index])
    }

    /// The Scene that `shot` is in, unless it is unplaced.
    pub fn scene_of(&self, shot: ShotId) -> Option<&Scene> {
        let mut scenes = self.scenes.iter();
        scenes.find(|scene| scene.shots.iter().any(|found| found.id == shot))
    }

    /// The Location that `shot` inherits. An unplaced one has none.
    pub(crate) fn location_of(&self, shot: ShotId) -> Option<&Location> {
        Some(&self.scene_of(shot)?.location)
    }

    /// Every Shot: the Scenes' in order, then the unplaced ones.
    pub fn shots(&self) -> impl Iterator<Item = &Shot> {
        self.scenes
            .iter()
            .flat_map(|scene| &scene.shots)
            .chain(&self.unplaced)
    }

    fn scene_index(&self, scene: SceneId) -> Result<usize, Error> {
        self.scenes
            .iter()
            .position(|s| s.id == scene)
            .ok_or(Error::SceneNotFound { scene })
    }

    /// The Shots of `scene`, or the unplaced Shots.
    fn shots_mut(&mut self, scene: Option<SceneId>) -> Result<&mut Vec<Shot>, Error> {
        match scene {
            None => Ok(&mut self.unplaced),
            Some(scene) => {
                let index = self.scene_index(scene)?;
                Ok(&mut self.scenes[index].shots)
            }
        }
    }

    /// The Scene a Shot is in (`None` when unplaced) and its position there.
    fn locate_shot(&self, shot: ShotId) -> Result<(Option<SceneId>, usize), Error> {
        let in_scenes = self.scenes.iter().find_map(|scene| {
            let index = scene.shots.iter().position(|s| s.id == shot)?;
            Some((Some(scene.id), index))
        });
        let unplaced = || {
            let index = self.unplaced.iter().position(|s| s.id == shot)?;
            Some((None, index))
        };
        in_scenes
            .or_else(unplaced)
            .ok_or(Error::ShotNotFound { shot })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Storyboard with one Scene holding Shots 1, 2 and 3.
    fn three_shots() -> Storyboard {
        let mut storyboard = Storyboard::default();
        storyboard
            .insert_scene(Scene::new(SceneId(1), "Scene".into()), None)
            .unwrap();
        for id in 1..=3 {
            let shot = Shot::new(ShotId(id), format!("Shot {id}"));
            let slot = Slot {
                scene: Some(SceneId(1)),
                index: None,
            };
            storyboard.insert_shot(shot, slot).unwrap();
        }
        storyboard
    }

    fn order(storyboard: &Storyboard) -> Vec<u64> {
        storyboard.scenes[0].shots.iter().map(|s| s.id.0).collect()
    }

    fn within_scene(index: Option<usize>) -> Slot {
        Slot {
            scene: Some(SceneId(1)),
            index,
        }
    }

    #[test]
    fn a_move_within_a_scene_names_the_shots_position_once_moved() {
        let mut storyboard = three_shots();

        let from = storyboard
            .move_shot(ShotId(1), within_scene(Some(2)))
            .unwrap();

        assert_eq!(order(&storyboard), [2, 3, 1]);
        assert_eq!(from, within_scene(Some(0)));
    }

    #[test]
    fn a_move_without_a_position_goes_last() {
        let mut storyboard = three_shots();

        storyboard.move_shot(ShotId(2), within_scene(None)).unwrap();

        assert_eq!(order(&storyboard), [1, 3, 2]);
    }

    #[test]
    fn a_move_past_the_last_position_changes_nothing() {
        let mut storyboard = three_shots();

        let refused = storyboard.move_shot(ShotId(1), within_scene(Some(3)));

        assert!(matches!(refused, Err(Error::InvalidArgument { .. })));
        assert_eq!(order(&storyboard), [1, 2, 3]);
    }
}
