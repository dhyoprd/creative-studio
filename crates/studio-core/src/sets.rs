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
use crate::lights::{Color, Environment, EnvironmentKind, Light, LightChange, LightSettings};
use crate::media::Correction;
use crate::model::Project;
use crate::ordered::check_name;
use crate::storyboard::{SceneId, ShotId, Storyboard};

/// The id of a Set Item: something that a Location or a Set holds, such as a Set
/// Piece. It is unique within its project, and never reused.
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
    /// The one scale of a 3D Asset's correction isn't above 0.
    #[error("its scale has to be above 0")]
    ScaleNotPositive,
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

impl SetPiece {
    /// With what `change` says of it.
    fn changed(self, change: SetPieceChange) -> SetPiece {
        let old = self.transform;
        SetPiece {
            id: self.id,
            name: change.name.unwrap_or(self.name),
            asset: change.asset.unwrap_or(self.asset),
            transform: Transform {
                position: change.position.unwrap_or(old.position),
                rotation: change.rotation.unwrap_or(old.rotation),
                scale: change.scale.unwrap_or(old.scale),
            },
        }
    }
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lights: Vec<Light>,
}

impl SetItems {
    /// The id of each.
    pub(crate) fn ids(&self) -> impl Iterator<Item = SetItemId> {
        let pieces = self.set_pieces.iter().map(|piece| piece.id);
        pieces.chain(self.lights.iter().map(|light| light.id))
    }

    /// With `item` in place of the one with its id, or else after the last.
    pub(crate) fn with(mut self, item: SetItem) -> SetItems {
        match item {
            SetItem::SetPiece(piece) => put(&mut self.set_pieces, piece, |piece| piece.id),
            SetItem::Light(light) => put(&mut self.lights, light, |light| light.id),
        }
        self
    }

    /// Without `item`.
    pub(crate) fn without(&self, item: SetItemId) -> SetItems {
        let pieces = self.set_pieces.iter().filter(|piece| piece.id != item);
        let lights = self.lights.iter().filter(|light| light.id != item);
        SetItems {
            set_pieces: pieces.cloned().collect(),
            lights: lights.cloned().collect(),
        }
    }

    /// A copy of `item`.
    fn find(&self, item: SetItemId) -> Option<SetItem> {
        let mut pieces = self.set_pieces.iter();
        let piece = pieces.find(|piece| piece.id == item);
        let light = || self.lights.iter().find(|light| light.id == item);
        (piece.cloned().map(SetItem::SetPiece)).or_else(|| light().cloned().map(SetItem::Light))
    }
}

/// Puts `new` in place of the one of `all` with its id, or else after the last.
fn put<T>(all: &mut Vec<T>, new: T, id: impl Fn(&T) -> SetItemId) {
    match all.iter_mut().find(|old| id(old) == id(&new)) {
        Some(old) => *old = new,
        None => all.push(new),
    }
}

/// Anything that a Location or a Set holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SetItem {
    SetPiece(SetPiece),
    Light(Light),
}

impl SetItem {
    /// The same with the id `id`.
    pub(crate) fn with_id(self, id: SetItemId) -> SetItem {
        match self {
            SetItem::SetPiece(piece) => SetItem::SetPiece(SetPiece { id, ..piece }),
            SetItem::Light(light) => SetItem::Light(Light { id, ..light }),
        }
    }

    fn id(&self) -> SetItemId {
        match self {
            SetItem::SetPiece(piece) => piece.id,
            SetItem::Light(light) => light.id,
        }
    }

    fn kind(&self) -> SetItemKind {
        match self {
            SetItem::SetPiece(_) => SetItemKind::SetPiece,
            SetItem::Light(_) => SetItemKind::Light,
        }
    }
}

/// What a Set Item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SetItemKind {
    SetPiece,
    Light,
}

impl fmt::Display for SetItemKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SetItemKind::SetPiece => "Set Piece",
            SetItemKind::Light => "light",
        })
    }
}

/// A Set Item to be, without its id.
#[derive(Debug, Clone)]
pub(crate) enum NewSetItem {
    SetPiece {
        asset: AssetId,
        name: Option<String>,
        transform: Transform,
    },
    Light {
        name: Option<String>,
        settings: LightSettings,
    },
}

/// What is to be different about a Set Item of each kind.
#[derive(Debug, Clone)]
pub(crate) enum SetItemChange {
    SetPiece(SetPieceChange),
    Light(LightChange),
}

impl NewSetItem {
    pub(crate) fn kind(&self) -> SetItemKind {
        match self {
            NewSetItem::SetPiece { .. } => SetItemKind::SetPiece,
            NewSetItem::Light { .. } => SetItemKind::Light,
        }
    }
}

impl SetItemChange {
    pub(crate) fn kind(&self) -> SetItemKind {
        match self {
            SetItemChange::SetPiece(_) => SetItemKind::SetPiece,
            SetItemChange::Light(_) => SetItemKind::Light,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        match self {
            SetItemChange::SetPiece(change) => *change == SetPieceChange::default(),
            SetItemChange::Light(change) => *change == LightChange::default(),
        }
    }
}

/// The 3D content that every Shot of one Scene shares.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Location {
    #[serde(flatten)]
    pub items: SetItems,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<Environment>,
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
    /// Whether the Location's environment isn't there in this Shot, whichever
    /// that is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hides_environment: bool,
}

/// Who holds a Set Item: a Scene in its Location, for all its Shots, or one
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

/// All that there is in one Shot: its Scene's Location without what the Shot
/// hides, then the Shot's own, and its virtual camera. An unplaced Shot has
/// only its own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResolvedSet {
    #[serde(default)]
    pub camera: CameraPath,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub set_pieces: Vec<ResolvedSetPiece>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lights: Vec<Light>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<ResolvedEnvironment>,
}

impl ResolvedSet {
    /// Whether it has anything to light it. What hasn't is lit evenly from all sides,
    /// so that it isn't just black, and so is what has only an environment whose
    /// picture can't be had.
    pub fn is_lit(&self) -> bool {
        !self.lights.is_empty() || self.environment.is_some()
    }

    /// The Assets that are to be seen in it.
    pub(crate) fn assets(&self) -> impl Iterator<Item = AssetId> {
        let environment = self.environment.as_ref();
        let picture = environment.and_then(|environment| environment.environment.picture());
        let pieces = self.set_pieces.iter().map(|resolved| resolved.piece.asset);
        pieces.chain(picture)
    }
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

/// An environment with its picture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResolvedEnvironment {
    #[serde(flatten)]
    pub environment: Environment,
    /// Its picture's media, if it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<MediaRef>,
}

/// What of a [`ResolvedSet`] counts for what is made of it, in a stable serde
/// form. One with only a camera is as it was when there was nothing else, so
/// whatever joins is left out while there is none of it. A name isn't seen. The
/// id of a Set Piece is, in the map of those, and that of a light isn't.
#[derive(Serialize)]
pub(crate) struct KeyedSet<'a> {
    camera: &'a CameraPath,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    set_pieces: Vec<KeyedSetPiece<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    lights: Vec<&'a LightSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    environment: Option<KeyedEnvironment<'a>>,
}

#[derive(Serialize)]
struct KeyedSetPiece<'a> {
    id: SetItemId,
    asset: &'a BlobHash,
    correction: &'a Correction,
    transform: &'a Transform,
}

#[derive(Serialize)]
struct KeyedEnvironment<'a> {
    brightness: Millionths,
    #[serde(flatten)]
    look: KeyedLook<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum KeyedLook<'a> {
    Color(Color),
    Picture {
        asset: Option<&'a BlobHash>,
        turn: Millionths,
    },
}

impl ResolvedEnvironment {
    fn keyed(&self) -> KeyedEnvironment<'_> {
        KeyedEnvironment {
            brightness: self.environment.brightness,
            look: match self.environment.kind {
                EnvironmentKind::Color(color) => KeyedLook::Color(color),
                EnvironmentKind::Picture { turn, .. } => KeyedLook::Picture {
                    asset: self.media.as_ref().map(|media| &media.blob),
                    turn,
                },
            },
        }
    }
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
        // A Shot's changed copy comes after the others, which nobody sees.
        let mut lights: Vec<_> = self.lights.iter().map(|light| &light.settings).collect();
        lights.sort_unstable();
        KeyedSet {
            camera: &self.camera,
            set_pieces: pieces.collect(),
            lights,
            environment: self.environment.as_ref().map(ResolvedEnvironment::keyed),
        }
    }
}

impl Storyboard {
    /// What `holder` holds.
    pub(crate) fn set_items(&self, holder: SetHolder) -> Result<&SetItems, Error> {
        match holder {
            SetHolder::Scene(scene) => match self.scene(scene) {
                Some(scene) => Ok(&scene.location.items),
                None => Err(Error::SceneNotFound { scene }),
            },
            SetHolder::Shot(shot) => Ok(&self.set(shot)?.items),
        }
    }

    /// What `shot` has of its own.
    pub(crate) fn set(&self, shot: ShotId) -> Result<&Set, Error> {
        let found = self.shot(shot);
        Ok(&found.ok_or(Error::ShotNotFound { shot })?.set)
    }

    /// What each Location and each Shot's own Set holds.
    fn all_set_items(&self) -> impl Iterator<Item = (SetHolder, &SetItems)> {
        let scenes = self.scenes.iter();
        let shared = scenes.map(|scene| (SetHolder::Scene(scene.id), &scene.location.items));
        let shots = self.shots();
        shared.chain(shots.map(|shot| (SetHolder::Shot(shot.id), &shot.set.items)))
    }

    /// Who holds `item`, and all that they hold.
    pub(crate) fn holder_of(&self, item: SetItemId) -> Result<(SetHolder, &SetItems), Error> {
        let mut all = self.all_set_items();
        let found = all.find(|(_, items)| items.ids().any(|id| id == item));
        found.ok_or(Error::SetItemNotFound { item })
    }

    /// The Set Item `item`, who holds it, and all that they hold.
    pub(crate) fn set_item(
        &self,
        item: SetItemId,
    ) -> Result<(SetHolder, &SetItems, SetItem), Error> {
        let mut all = self.all_set_items();
        let found = all.find_map(|(holder, items)| Some((holder, items, items.find(item)?)));
        found.ok_or(Error::SetItemNotFound { item })
    }

    /// Refuses `item` unless `shot` inherits it, or would if it didn't hide it.
    pub(crate) fn check_inherited(&self, shot: ShotId, item: SetItemId) -> Result<(), Error> {
        // That either doesn't exist says more than that it isn't inherited.
        self.set(shot)?;
        self.holder_of(item)?;
        let location = self.location_of(shot);
        match location.is_some_and(|location| location.items.ids().any(|id| id == item)) {
            true => Ok(()),
            false => Err(Error::SetItemNotInherited { shot, item }),
        }
    }
}

impl Project {
    /// The resolved Set of `shot`. Fails if it, or an Asset in it, doesn't exist.
    pub fn resolved_set(&self, shot: ShotId) -> Result<ResolvedSet, Error> {
        let set = self.storyboard.set(shot)?;
        let location = self.storyboard.location_of(shot);
        let shared = location.map(|location| &location.items).into_iter();
        let is_shown = |item: &SetItemId| !set.hidden.contains(item);
        let pieces = shared.clone().flat_map(|items| &items.set_pieces);
        let pieces = pieces.filter(|piece| is_shown(&piece.id));
        let pieces = pieces.chain(&set.items.set_pieces).map(|piece| {
            let asset = self.asset(piece.asset)?;
            Ok(ResolvedSetPiece {
                piece: piece.clone(),
                media: asset.media(),
                correction: asset.correction,
            })
        });
        let lights = shared.flat_map(|items| &items.lights);
        let lights = lights.filter(|light| is_shown(&light.id));
        let environment = location.and_then(|location| location.environment);
        let environment = environment.filter(|_| !set.hides_environment);
        let environment = environment.map(|environment| {
            let picture = environment.picture().map(|asset| self.asset(asset));
            Ok::<_, Error>(ResolvedEnvironment {
                environment,
                media: picture.transpose()?.map(Asset::media),
            })
        });
        Ok(ResolvedSet {
            camera: set.camera.clone(),
            set_pieces: pieces.collect::<Result<_, Error>>()?,
            lights: lights.chain(&set.items.lights).cloned().collect(),
            environment: environment.transpose()?,
        })
    }

    /// Refuses a project in which something stands as no command would place it,
    /// so that damage isn't taken for what was wanted.
    pub(crate) fn check_sets(&self) -> Result<(), Error> {
        let as_kept = |is_kept, what: String| match is_kept {
            true => Ok(()),
            false => Err(Error::InvalidArgument {
                reason: format!("{what} isn't written as it is kept"),
            }),
        };
        for asset in &self.assets {
            let kept = asset.correction.checked()?;
            as_kept(
                kept == asset.correction,
                format!("the correction of Asset {}", asset.id),
            )?;
        }
        let mut ids = BTreeSet::new();
        for (_, items) in self.storyboard.all_set_items() {
            if let Some(item) = items.ids().find(|item| !ids.insert(*item)) {
                let reason = format!("there is more than one Set Item {item}");
                return Err(Error::InvalidArgument { reason });
            }
            for piece in &items.set_pieces {
                let kept = self.checked_set_piece(piece.clone())?;
                as_kept(kept == *piece, format!("Set Item {}", piece.id))?;
            }
            for light in &items.lights {
                let kept = light.clone().checked()?;
                as_kept(kept == *light, format!("Set Item {}", light.id))?;
            }
        }
        for scene in &self.storyboard.scenes {
            if let Some(environment) = scene.location.environment {
                let kept = self.checked_environment(environment)?;
                let what = format!("the environment of Scene {}", scene.id);
                as_kept(kept == environment, what)?;
            }
        }
        Ok(())
    }

    /// The Asset `asset`, if it is one that can stand in a Set.
    pub(crate) fn three_d_asset(&self, asset: AssetId) -> Result<&Asset, Error> {
        let found = self.asset(asset)?;
        match found.kind().is_three_d() {
            true => Ok(found),
            false => Err(Error::AssetIsNotThreeD { asset }),
        }
    }

    /// `new` with the id `id`. Without a name a Set Piece is called as its
    /// Asset is, and a light by its kind.
    pub(crate) fn new_set_item(&self, id: SetItemId, new: NewSetItem) -> Result<SetItem, Error> {
        match new {
            NewSetItem::SetPiece {
                asset,
                name,
                transform,
            } => {
                let name = match name {
                    Some(name) => name,
                    None => self.asset(asset)?.name.clone(),
                };
                let piece = self.checked_set_piece(SetPiece {
                    id,
                    name,
                    asset,
                    transform,
                })?;
                Ok(SetItem::SetPiece(piece))
            }
            NewSetItem::Light { name, settings } => {
                let name = name.unwrap_or_else(|| settings.kind.name().to_owned());
                let light = Light { id, name, settings };
                Ok(SetItem::Light(light.checked()?))
            }
        }
    }

    /// `item` with `change`, which must be one for its kind.
    pub(crate) fn changed_set_item(
        &self,
        item: SetItem,
        change: SetItemChange,
    ) -> Result<SetItem, Error> {
        let refusal = Error::SetItemIsOfAnotherKind {
            item: item.id(),
            kind: item.kind(),
        };
        match (item, change) {
            (SetItem::SetPiece(piece), SetItemChange::SetPiece(change)) => {
                let piece = self.checked_set_piece(piece.changed(change))?;
                Ok(SetItem::SetPiece(piece))
            }
            (SetItem::Light(light), SetItemChange::Light(change)) => {
                Ok(SetItem::Light(light.changed(change).checked()?))
            }
            _ => Err(refusal),
        }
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

    /// `environment` as it is kept, if it can be.
    pub(crate) fn checked_environment(
        &self,
        environment: Environment,
    ) -> Result<Environment, Error> {
        if let Some(asset) = environment.picture()
            && !self.asset(asset)?.shows_all_directions()
        {
            return Err(Error::AssetIsNotAnEnvironment { asset });
        }
        Ok(environment.checked()?)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::lights::LightKind;
    use crate::media::{BoundingBox, MediaSpec, MeshSpec};

    /// A Set source's key was this in M4, and is as long as nothing stands there.
    #[test]
    fn a_set_with_only_a_camera_is_keyed_by_that_alone() {
        let set = ResolvedSet::default();
        let keyed = serde_json::to_value(set.keyed()).unwrap();
        assert_eq!(keyed, json!({ "camera": set.camera }));
    }

    #[test]
    fn a_set_is_keyed_by_what_lights_it() {
        let number = Millionths::whole;
        let light = Light {
            id: SetItemId(4),
            name: "Lamp".to_owned(),
            settings: LightSettings {
                kind: LightKind::Point {
                    position: [number(1); 3],
                },
                color: Color::WHITE,
                brightness: number(40),
            },
        };
        let sky = |blob, turn| ResolvedEnvironment {
            environment: Environment {
                kind: EnvironmentKind::Picture {
                    asset: AssetId(7),
                    turn: number(turn),
                },
                brightness: number(1),
            },
            media: Some(crate_of(blob).media),
        };
        let keyed = |change: &dyn Fn(&mut ResolvedSet)| {
            let mut set = ResolvedSet {
                lights: vec![light.clone()],
                environment: Some(sky(1, 0)),
                ..ResolvedSet::default()
            };
            change(&mut set);
            serde_json::to_string(&set.keyed()).unwrap()
        };
        let black = EnvironmentKind::Color(Color([number(0); 3]));
        let seen = [
            keyed(&|_| ()),
            keyed(&|set| set.lights.clear()),
            keyed(&|set| set.lights[0].settings.brightness = number(41)),
            keyed(&|set| set.lights[0].settings.color.0[0] = number(0)),
            keyed(&|set| {
                let direction = [number(0), number(1), number(0)];
                set.lights[0].settings.kind = LightKind::Directional { direction };
            }),
            keyed(&|set| set.environment = None),
            keyed(&|set| set.environment = Some(sky(2, 0))),
            keyed(&|set| set.environment = Some(sky(1, 90))),
            keyed(&|set| set.environment.as_mut().unwrap().environment.kind = black),
            keyed(&|set| set.environment.as_mut().unwrap().environment.brightness = number(2)),
        ];
        let different: BTreeSet<_> = seen.iter().collect();
        assert_eq!(different.len(), seen.len());
        let other = keyed(&|set| {
            set.lights[0].name = "Bulb".to_owned();
            set.lights[0].id = SetItemId(5);
        });
        assert_eq!(other, seen[0]);
        let bright = |set: &mut ResolvedSet| {
            set.lights.push(light.clone());
            set.lights[1].settings.brightness = number(90);
        };
        let turned_about = keyed(&|set| {
            bright(set);
            set.lights.reverse();
        });
        assert_eq!(turned_about, keyed(&bright));
    }

    /// A crate whose mesh is the one byte `blob`.
    fn crate_of(blob: u8) -> ResolvedSetPiece {
        ResolvedSetPiece {
            piece: SetPiece {
                id: SetItemId(4),
                name: "Crate".to_owned(),
                asset: AssetId(1),
                transform: Transform::default(),
            },
            media: MediaRef {
                blob: BlobHash::of(&[blob]),
                spec: MediaSpec::Mesh(MeshSpec {
                    triangles: 12,
                    materials: 1,
                    bounds: BoundingBox {
                        from: [Millionths::ZERO; 3],
                        to: [Millionths::ONE; 3],
                    },
                    animated: false,
                }),
            },
            correction: Correction::NONE,
        }
    }

    #[test]
    fn a_set_piece_is_keyed_by_all_that_is_seen_of_it() {
        let keyed = |change: &dyn Fn(&mut ResolvedSetPiece)| {
            let mut piece = crate_of(1);
            change(&mut piece);
            let set = ResolvedSet {
                set_pieces: vec![piece],
                ..ResolvedSet::default()
            };
            serde_json::to_string(&set.keyed()).unwrap()
        };
        let two = Millionths::whole(2);
        let turned = [
            Millionths::ONE,
            Millionths::ZERO,
            Millionths::ZERO,
            Millionths::ZERO,
        ];
        let seen = [
            keyed(&|_| ()),
            keyed(&|piece| piece.media.blob = crate_of(2).media.blob),
            keyed(&|piece| piece.correction.scale = two),
            keyed(&|piece| piece.correction.rotation = turned),
            keyed(&|piece| piece.piece.id = SetItemId(5)),
            keyed(&|piece| piece.piece.transform.position[1] = two),
            keyed(&|piece| piece.piece.transform.rotation = turned),
            keyed(&|piece| piece.piece.transform.scale[2] = two),
        ];
        let different: BTreeSet<_> = seen.iter().collect();
        assert_eq!(different.len(), seen.len());
        for unseen in [
            keyed(&|piece| piece.piece.name = "Box".to_owned()),
            keyed(&|piece| piece.piece.asset = AssetId(2)),
        ] {
            assert_eq!(unseen, seen[0]);
        }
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
