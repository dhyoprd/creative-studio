//! The 3D content that Shots are filmed in (ADR-0024): what a Scene's Location
//! and a Shot's Set hold, and what one Shot's comes to, which is all that the
//! viewport, compile and the Nodes look at.

use std::collections::BTreeSet;
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use crate::asset::{Asset, AssetId};
use crate::blobs::BlobHash;
use crate::camera::{CameraPath, Millionths, normalised};
use crate::error::Error;
use crate::exec::MediaRef;
use crate::media::Correction;
use crate::model::Project;
use crate::ordered::check_name;
use crate::storyboard::{SceneId, ShotId};

/// The id within its project of something that a Location or a Set holds, such
/// as a Set Piece. Never reused.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct SetItemId(pub u64);

impl fmt::Display for SetItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Where something stands, how it is turned and how large it is.
///
/// It is scaled first, along its own axes, then turned and then moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Transform {
    /// As x, y and z in metres.
    #[serde(default)]
    pub position: [Millionths; 3],
    /// The quaternion x, y, z, w. It is normalised, as a camera's is.
    #[serde(default = "not_turned")]
    pub rotation: [Millionths; 4],
    /// By how much along x, y and z, none of which is 0. Below 0 it is mirrored.
    #[serde(default = "as_it_is")]
    pub scale: [Millionths; 3],
}

fn not_turned() -> [Millionths; 4] {
    Correction::NONE.rotation
}

fn as_it_is() -> [Millionths; 3] {
    [Millionths::ONE; 3]
}

impl Default for Transform {
    fn default() -> Transform {
        Transform {
            position: [Millionths::ZERO; 3],
            rotation: not_turned(),
            scale: as_it_is(),
        }
    }
}

/// Why something can't stand as asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "problem", rename_all = "snake_case")]
pub enum TransformProblem {
    /// All four of its rotation's numbers are 0.
    #[error("it has no rotation")]
    NoRotation,
    /// One of its scales is 0.
    #[error("it is scaled to nothing")]
    NoScale,
}

impl Transform {
    /// As it is kept, if anything can stand so.
    fn checked(self) -> Result<Transform, TransformProblem> {
        if self.scale.contains(&Millionths::ZERO) {
            return Err(TransformProblem::NoScale);
        }
        Ok(Transform {
            rotation: normalised(self.rotation).ok_or(TransformProblem::NoRotation)?,
            ..self
        })
    }
}

/// A mesh or splat Asset that stands in a Location or in one Shot's Set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetPiece {
    pub id: SetItemId,
    pub name: String,
    pub asset: AssetId,
    #[serde(flatten)]
    pub transform: Transform,
}

/// What is to be different about a Set Piece. The rest stays.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetPieceChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<AssetId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<[Millionths; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<[Millionths; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<[Millionths; 3]>,
}

/// What a Location and a Shot's own Set both hold.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetItems {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub set_pieces: Vec<SetPiece>,
}

impl SetItems {
    /// The id of each.
    pub(crate) fn ids(&self) -> impl Iterator<Item = SetItemId> {
        self.set_pieces.iter().map(|piece| piece.id)
    }

    /// Without `item`.
    pub(crate) fn without(&self, item: SetItemId) -> SetItems {
        let pieces = self.set_pieces.iter().filter(|piece| piece.id != item);
        SetItems {
            set_pieces: pieces.cloned().collect(),
        }
    }
}

/// The 3D content that every Shot of one Scene shares.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Location {
    #[serde(flatten)]
    pub items: SetItems,
}

impl Location {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Location::default()
    }
}

/// What a Shot has of its own of the 3D space that it is filmed in. The rest
/// of that is its Scene's [`Location`], and [`ResolvedSet`] is both together.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Set {
    #[serde(default)]
    pub camera: CameraPath,
    #[serde(flatten)]
    pub items: SetItems,
    /// What isn't there in this Shot, though the Location has it. One that the
    /// Location doesn't have does nothing, and is kept: it may come back, and
    /// so may the Shot.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub hidden: BTreeSet<SetItemId>,
}

/// Who holds a Set item: a Scene in its Location, for all its Shots, or one
/// Shot in its Set. On the wire it is a `scene` or a `shot` beside whatever is
/// said about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SetHolder {
    Scene(SceneId),
    Shot(ShotId),
}

impl<'de> Deserialize<'de> for SetHolder {
    /// Derived, it would take the first of the two and pass over the other.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<SetHolder, D::Error> {
        #[derive(Deserialize)]
        struct Either {
            scene: Option<SceneId>,
            shot: Option<ShotId>,
        }
        let refused = |why| Err(serde::de::Error::custom(why));
        match Either::deserialize(deserializer)? {
            Either {
                scene: Some(_),
                shot: Some(_),
            } => refused("it names both a `scene` and a `shot`"),
            Either {
                scene: Some(scene), ..
            } => Ok(SetHolder::Scene(scene)),
            Either {
                shot: Some(shot), ..
            } => Ok(SetHolder::Shot(shot)),
            _ => refused("missing field `scene` or `shot`"),
        }
    }
}

/// `the Location of Scene 3` or `the Set of Shot 4`.
impl fmt::Display for SetHolder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SetHolder::Scene(scene) => write!(f, "the Location of Scene {scene}"),
            SetHolder::Shot(shot) => write!(f, "the Set of Shot {shot}"),
        }
    }
}

/// All that there is in one Shot: its Scene's Location without what the Shot
/// hides, then the Shot's own, and its virtual camera. An unplaced Shot has
/// only its own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResolvedSet {
    #[serde(default)]
    pub camera: CameraPath,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub set_pieces: Vec<ResolvedSetPiece>,
}

/// A Set Piece with what it is of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResolvedSetPiece {
    #[serde(flatten)]
    pub piece: SetPiece,
    /// Its Asset's media.
    pub media: MediaRef,
    /// What its Asset is turned and scaled by before all else.
    #[serde(default, skip_serializing_if = "Correction::is_none")]
    pub correction: Correction,
}

/// What of a [`ResolvedSet`] counts for what is made of it, in a stable serde
/// form. One with only a camera is as it was when there was nothing else, so
/// whatever joins is left out while there is none of it. A name isn't seen. An
/// id is, in the map of Set Pieces.
#[derive(Serialize)]
pub(crate) struct KeyedSet<'a> {
    camera: &'a CameraPath,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    set_pieces: Vec<KeyedSetPiece<'a>>,
}

#[derive(Serialize)]
struct KeyedSetPiece<'a> {
    id: SetItemId,
    asset: &'a BlobHash,
    correction: &'a Correction,
    transform: &'a Transform,
}

impl ResolvedSet {
    /// One with the same virtual camera and nothing else.
    pub(crate) fn camera_only(&self) -> ResolvedSet {
        ResolvedSet {
            camera: self.camera.clone(),
            ..ResolvedSet::default()
        }
    }

    pub(crate) fn keyed(&self) -> KeyedSet<'_> {
        let pieces = self.set_pieces.iter().map(|resolved| KeyedSetPiece {
            id: resolved.piece.id,
            asset: &resolved.media.blob,
            correction: &resolved.correction,
            transform: &resolved.piece.transform,
        });
        KeyedSet {
            camera: &self.camera,
            set_pieces: pieces.collect(),
        }
    }
}

impl Project {
    /// What there is in `shot`. Fails if it, or an Asset in it, doesn't exist.
    pub fn resolved_set(&self, shot: ShotId) -> Result<ResolvedSet, Error> {
        let found = self.storyboard.shot(shot);
        let set = &found.ok_or(Error::ShotNotFound { shot })?.set;
        let shared = self.storyboard.location_of(shot);
        let shared = shared.map_or(&[][..], |location| &location.items.set_pieces);
        let shown = shared.iter().filter(|item| !set.hidden.contains(&item.id));
        let pieces = shown.chain(&set.items.set_pieces).map(|piece| {
            let asset = self.asset(piece.asset)?;
            Ok(ResolvedSetPiece {
                piece: piece.clone(),
                media: MediaRef {
                    blob: asset.blob,
                    spec: asset.spec.clone(),
                },
                correction: asset.correction,
            })
        });
        Ok(ResolvedSet {
            camera: set.camera.clone(),
            set_pieces: pieces.collect::<Result<_, Error>>()?,
        })
    }

    /// What `holder` holds.
    pub(crate) fn set_items(&self, holder: SetHolder) -> Result<&SetItems, Error> {
        let storyboard = &self.storyboard;
        match holder {
            SetHolder::Scene(scene) => match storyboard.scene(scene) {
                Some(scene) => Ok(&scene.location.items),
                None => Err(Error::SceneNotFound { scene }),
            },
            SetHolder::Shot(shot) => match storyboard.shot(shot) {
                Some(shot) => Ok(&shot.set.items),
                None => Err(Error::ShotNotFound { shot }),
            },
        }
    }

    /// What `shot` hides of its Location.
    pub(crate) fn hidden_in(&self, shot: ShotId) -> Result<&BTreeSet<SetItemId>, Error> {
        let found = self.storyboard.shot(shot);
        Ok(&found.ok_or(Error::ShotNotFound { shot })?.set.hidden)
    }

    /// Who holds `item`.
    pub(crate) fn holder_of(&self, item: SetItemId) -> Result<SetHolder, Error> {
        let scenes = self.storyboard.scenes.iter();
        let shared = scenes.map(|scene| (SetHolder::Scene(scene.id), &scene.location.items));
        let shots = self.storyboard.shots();
        let own = shots.map(|shot| (SetHolder::Shot(shot.id), &shot.set.items));
        let mut all = shared.chain(own);
        let found = all.find(|(_, items)| items.ids().any(|id| id == item));
        Ok(found.ok_or(Error::SetItemNotFound { item })?.0)
    }

    /// The Set Piece `item`, and who holds it.
    pub(crate) fn set_piece(&self, item: SetItemId) -> Result<(SetHolder, &SetPiece), Error> {
        let holder = self.holder_of(item)?;
        let mut pieces = self.set_items(holder)?.set_pieces.iter();
        let piece = pieces.find(|piece| piece.id == item);
        Ok((holder, piece.ok_or(Error::SetItemNotFound { item })?))
    }

    /// Refuses `item` unless `shot` inherits it, or would if it didn't hide it.
    pub(crate) fn check_inherited(&self, shot: ShotId, item: SetItemId) -> Result<(), Error> {
        self.set_items(SetHolder::Shot(shot))?;
        self.holder_of(item)?;
        let location = self.storyboard.location_of(shot);
        match location.is_some_and(|location| location.items.ids().any(|id| id == item)) {
            true => Ok(()),
            false => Err(Error::SetItemNotInherited { shot, item }),
        }
    }

    /// The Asset `asset`, if it is one that can stand in a Set.
    fn three_d_asset(&self, asset: AssetId) -> Result<&Asset, Error> {
        let found = self.asset(asset)?;
        match found.kind().is_three_d() {
            true => Ok(found),
            false => Err(Error::AssetIsNotThreeD { asset }),
        }
    }

    /// A new Set Piece with the id `id`. Without a name it is called as its
    /// Asset is.
    pub(crate) fn new_set_piece(
        &self,
        id: SetItemId,
        asset: AssetId,
        name: Option<String>,
        transform: Transform,
    ) -> Result<SetPiece, Error> {
        let name = name.map_or_else(|| Ok(self.asset(asset)?.name.clone()), Ok::<_, Error>)?;
        self.checked_set_piece(SetPiece {
            id,
            name,
            asset,
            transform,
        })
    }

    /// `piece` with `change`.
    pub(crate) fn changed_set_piece(
        &self,
        piece: &SetPiece,
        change: SetPieceChange,
    ) -> Result<SetPiece, Error> {
        let SetPieceChange {
            name,
            asset,
            position,
            rotation,
            scale,
        } = change;
        let old = piece.transform;
        self.checked_set_piece(SetPiece {
            id: piece.id,
            name: name.unwrap_or_else(|| piece.name.clone()),
            asset: asset.unwrap_or(piece.asset),
            transform: Transform {
                position: position.unwrap_or(old.position),
                rotation: rotation.unwrap_or(old.rotation),
                scale: scale.unwrap_or(old.scale),
            },
        })
    }

    /// `piece` as it is kept, if it can be.
    fn checked_set_piece(&self, piece: SetPiece) -> Result<SetPiece, Error> {
        check_name("a Set Piece", &piece.name)?;
        self.three_d_asset(piece.asset)?;
        Ok(SetPiece {
            name: piece.name.trim().to_owned(),
            transform: piece.transform.checked()?,
            ..piece
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A Set source's key was this in M4, and is as long as nothing stands there.
    #[test]
    fn a_set_with_only_a_camera_is_keyed_by_that_alone() {
        let set = ResolvedSet::default();
        let keyed = serde_json::to_value(set.keyed()).unwrap();
        assert_eq!(keyed, json!({ "camera": set.camera }));
    }

    #[test]
    fn a_holder_is_a_scene_or_a_shot_and_not_both() {
        let read = |wire| serde_json::from_value::<SetHolder>(wire);
        let scene = SetHolder::Scene(SceneId(3));
        assert_eq!(serde_json::to_value(scene).unwrap(), json!({"scene": 3}));
        assert_eq!(read(json!({"scene": 3, "asset": 1})).unwrap(), scene);
        let shot = SetHolder::Shot(ShotId(4));
        assert_eq!(read(json!({"shot": 4})).unwrap(), shot);
        for (wire, why) in [
            (json!({}), "missing field `scene` or `shot`"),
            (
                json!({"scene": 3, "shot": 4}),
                "it names both a `scene` and a `shot`",
            ),
        ] {
            assert_eq!(read(wire).unwrap_err().to_string(), why);
        }
    }

    #[test]
    fn a_rotation_is_kept_at_length_one() {
        let two = Millionths::whole(2);
        let long = Transform {
            rotation: [Millionths::ZERO, two, Millionths::ZERO, Millionths::ZERO],
            ..Transform::default()
        };
        let [x, y, z, w] = long.checked().unwrap().rotation;
        assert_eq!(y, Millionths::ONE);
        assert_eq!([x, z, w], [Millionths::ZERO; 3]);
    }
}
