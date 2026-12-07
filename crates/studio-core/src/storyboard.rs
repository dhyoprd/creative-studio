//! The Storyboard: a project's single planned sequence of Scenes and Shots,
//! and the rules for restructuring it. Every operation either succeeds whole
//! or changes nothing.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::graph::NodeGraph;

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
    /// The Scene's Shots, in order.
    pub shots: Vec<Shot>,
}

/// One continuous virtual-camera take, owning exactly one Node Graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Shot {
    pub id: ShotId,
    pub name: String,
    pub graph: NodeGraph,
}

impl Scene {
    /// A new, empty Scene.
    pub(crate) fn new(id: SceneId, name: String) -> Scene {
        Scene {
            id,
            name,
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

/// The next ids a project hands out. They only grow, and are stored with the
/// project so that they survive closing and reopening it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NextIds {
    pub(crate) scene: SceneId,
    pub(crate) shot: ShotId,
}

impl NextIds {
    /// A new project's first ids.
    pub(crate) const FIRST: NextIds = NextIds {
        scene: SceneId(1),
        shot: ShotId(1),
    };

    /// Hands out the next Scene id.
    pub(crate) fn scene(&mut self) -> SceneId {
        let id = self.scene;
        self.scene = SceneId(id.0 + 1);
        id
    }

    /// Hands out the next Shot id.
    pub(crate) fn shot(&mut self) -> ShotId {
        let id = self.shot;
        self.shot = ShotId(id.0 + 1);
        id
    }
}

impl NextIds {
    /// These ids, raised where needed past every id `storyboard` uses.
    pub(crate) fn past(self, storyboard: &Storyboard) -> NextIds {
        let past = |next: u64, used: u64| next.max(used + 1);
        let scene = storyboard
            .scenes
            .iter()
            .map(|s| s.id.0)
            .fold(self.scene.0, past);
        let shot = storyboard
            .scenes
            .iter()
            .flat_map(|scene| &scene.shots)
            .chain(&storyboard.unplaced)
            .map(|s| s.id.0)
            .fold(self.shot.0, past);
        NextIds {
            scene: SceneId(scene),
            shot: ShotId(shot),
        }
    }
}

impl Storyboard {
    /// Inserts `scene` at `index`, or after the last Scene.
    pub(crate) fn insert_scene(&mut self, scene: Scene, index: Option<usize>) -> Result<(), Error> {
        check_name("Scene", &scene.name)?;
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
        check_name("Scene", &name)?;
        let index = self.scene_index(scene)?;
        Ok(std::mem::replace(&mut self.scenes[index].name, name))
    }

    /// Moves a Scene to `index` among the Scenes, returning where it was.
    pub(crate) fn reorder_scene(&mut self, scene: SceneId, index: usize) -> Result<usize, Error> {
        let from = self.scene_index(scene)?;
        if index >= self.scenes.len() {
            return Err(out_of_range("Scene", index, self.scenes.len() - 1));
        }
        let moved = self.scenes.remove(from);
        self.scenes.insert(index, moved);
        Ok(from)
    }

    /// Inserts `shot` at `slot`.
    pub(crate) fn insert_shot(&mut self, shot: Shot, slot: Slot) -> Result<(), Error> {
        check_name("Shot", &shot.name)?;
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
        check_name("Shot", &name)?;
        let (scene, index) = self.locate_shot(shot)?;
        Ok(std::mem::replace(
            &mut self.shots_mut(scene)?[index].name,
            name,
        ))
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

    /// A Shot, wherever it is.
    pub fn shot(&self, shot: ShotId) -> Option<&Shot> {
        self.scenes
            .iter()
            .flat_map(|scene| &scene.shots)
            .chain(&self.unplaced)
            .find(|s| s.id == shot)
    }

    /// A Shot's Node Graph, to edit.
    pub(crate) fn graph_mut(&mut self, shot: ShotId) -> Result<&mut NodeGraph, Error> {
        let (scene, index) = self.locate_shot(shot)?;
        Ok(&mut self.shots_mut(scene)?[index].graph)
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

/// A Scene or Shot needs a name that isn't blank.
fn check_name(kind: &str, name: &str) -> Result<(), Error> {
    if name.trim().is_empty() {
        return Err(Error::InvalidArgument {
            reason: format!("a {kind} needs a name that isn't blank"),
        });
    }
    Ok(())
}

/// The position to insert at among `len` items: `index`, or the end.
fn insertion(index: Option<usize>, len: usize, kind: &str) -> Result<usize, Error> {
    match index {
        None => Ok(len),
        Some(index) if index <= len => Ok(index),
        Some(index) => Err(out_of_range(kind, index, len)),
    }
}

/// The error for a position past `last`.
fn out_of_range(kind: &str, index: usize, last: usize) -> Error {
    Error::InvalidArgument {
        reason: format!("{kind} position {index} is out of range: the last position is {last}"),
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

    #[test]
    fn ids_past_a_storyboard_skip_every_id_it_uses() {
        let storyboard = three_shots();
        let behind = NextIds::FIRST;
        let ahead = NextIds {
            scene: SceneId(7),
            shot: ShotId(9),
        };

        assert_eq!(
            behind.past(&storyboard),
            NextIds {
                scene: SceneId(2),
                shot: ShotId(4)
            }
        );
        assert_eq!(ahead.past(&storyboard), ahead);
    }
}
