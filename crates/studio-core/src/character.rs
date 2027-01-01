//! Characters: the named people, animals and things of a project, and the
//! images that show what each looks like.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::{Asset, AssetId};
use crate::error::Error;
use crate::media::MediaSpec;
use crate::model::Project;
use crate::ordered::{self, NameProblem};
use crate::voice::VoiceId;

/// A Character's id within its project. Like Scene and Shot ids, never
/// reused.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct CharacterId(pub u64);

impl fmt::Display for CharacterId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Someone or something that stays recognisably the same across Shots. It
/// needs no face: a robot or a dog can be one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Character {
    pub id: CharacterId,
    /// What prompts call it. No other Character of the project has it.
    pub name: String,
    /// The images that show it. The first is the main view, and an Endpoint
    /// that takes fewer gets the first ones.
    pub references: Vec<CharacterReference>,
    /// The Voice it speaks in, which others may too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<VoiceId>,
}

/// One image that shows a Character.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct CharacterReference {
    /// An image, imported or generated.
    pub asset: AssetId,
    /// The part of it that shows the Character. Without one it is all of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<Crop>,
}

/// A part of an image, in its own pixels from its top left corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl fmt::Display for Crop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}x{} at {}, {}",
            self.width, self.height, self.x, self.y
        )
    }
}

/// Why a Character can't be as asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "problem", rename_all = "snake_case")]
pub enum CharacterProblem {
    #[error("its name is blank")]
    BlankName,
    /// Prompts refer to Characters by name.
    #[error("Character {character} is already named {name:?}")]
    NameTaken {
        name: String,
        character: CharacterId,
    },
    #[error("Asset {asset}, a reference, does not exist")]
    UnknownAsset { asset: AssetId },
    #[error("Asset {asset}, a reference, is not an image")]
    NotAnImage { asset: AssetId },
    #[error("the crop of Asset {asset} is empty")]
    EmptyCrop { asset: AssetId },
    /// Some of the crop lies outside its image, which has this size.
    #[error("the crop of Asset {asset}, {crop}, is not inside its {width}x{height} pixels")]
    CropOutside {
        asset: AssetId,
        crop: Crop,
        width: u32,
        height: u32,
    },
}

/// `name` as it is kept, if the Character `id`, or a new one, can have it among
/// `characters`. It is kept on one line, since it goes into a line of the prompt.
fn usable_name(
    characters: &[Character],
    id: Option<CharacterId>,
    name: &str,
) -> Result<String, CharacterProblem> {
    let others = characters.iter().map(|other| (other.id, &*other.name));
    ordered::unique_name(others, id, name).map_err(|problem| match problem {
        NameProblem::Blank => CharacterProblem::BlankName,
        NameProblem::Taken { name, by } => CharacterProblem::NameTaken {
            name,
            character: by,
        },
    })
}

impl Project {
    /// `name` as it is kept if the Character `id` takes it, or a new one does
    /// if that is `None`; or why it can't.
    pub fn character_name(
        &self,
        id: Option<CharacterId>,
        name: &str,
    ) -> Result<String, CharacterProblem> {
        usable_name(&self.characters, id, name)
    }
}

impl CharacterReference {
    /// Whether it is an image of the project's `assets`, with a crop that is
    /// some of it.
    fn check(&self, assets: &[Asset]) -> Result<(), CharacterProblem> {
        let asset = self.asset;
        let found = assets.iter().find(|a| a.id == asset);
        let found = found.ok_or(CharacterProblem::UnknownAsset { asset })?;
        let MediaSpec::Image(image) = &found.spec else {
            return Err(CharacterProblem::NotAnImage { asset });
        };
        let Some(crop) = self.crop else {
            return Ok(());
        };
        if crop.width == 0 || crop.height == 0 {
            return Err(CharacterProblem::EmptyCrop { asset });
        }
        let fits =
            |from: u32, len: u32, all: u32| from.checked_add(len).is_some_and(|end| end <= all);
        if !fits(crop.x, crop.width, image.width) || !fits(crop.y, crop.height, image.height) {
            return Err(CharacterProblem::CropOutside {
                asset,
                crop,
                width: image.width,
                height: image.height,
            });
        }
        Ok(())
    }
}

/// Puts `character` at `index` among `characters`, or after the last.
pub(crate) fn insert(
    characters: &mut Vec<Character>,
    mut character: Character,
    index: Option<usize>,
) -> Result<(), Error> {
    if characters.iter().any(|c| c.id == character.id) {
        return Err(Error::Internal {
            message: format!("Character {} already exists", character.id),
        });
    }
    character.name = usable_name(characters, Some(character.id), &character.name)?;
    ordered::put_back(characters, character, index);
    Ok(())
}

/// Takes a Character away, and says where it was.
pub(crate) fn remove(
    characters: &mut Vec<Character>,
    id: CharacterId,
) -> Result<(Character, usize), Error> {
    let index = characters.iter().position(|c| c.id == id);
    let index = index.ok_or(Error::CharacterNotFound { character: id })?;
    Ok((characters.remove(index), index))
}

/// Gives a Character another name, and returns the one it had.
pub(crate) fn rename(
    characters: &mut [Character],
    id: CharacterId,
    name: &str,
) -> Result<String, Error> {
    find(characters, id)?;
    let name = usable_name(characters, Some(id), name)?;
    Ok(std::mem::replace(&mut find(characters, id)?.name, name))
}

/// Gives a Character these references instead, and returns those it had.
pub(crate) fn set_references(
    characters: &mut [Character],
    id: CharacterId,
    references: Vec<CharacterReference>,
    assets: &[Asset],
) -> Result<Vec<CharacterReference>, Error> {
    let character = find(characters, id)?;
    for reference in &references {
        reference.check(assets)?;
    }
    Ok(std::mem::replace(&mut character.references, references))
}

/// Has a Character speak in `voice`, which is one of the project's, or in none, and
/// returns the one it had.
pub(crate) fn set_voice(
    characters: &mut [Character],
    id: CharacterId,
    voice: Option<VoiceId>,
) -> Result<Option<VoiceId>, Error> {
    Ok(std::mem::replace(&mut find(characters, id)?.voice, voice))
}

fn find(characters: &mut [Character], id: CharacterId) -> Result<&mut Character, Error> {
    let found = characters.iter_mut().find(|c| c.id == id);
    found.ok_or(Error::CharacterNotFound { character: id })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blobs::BlobHash;
    use crate::media::ImageSpec;

    const ANA: CharacterId = CharacterId(1);
    const BO: CharacterId = CharacterId(2);

    fn cast() -> Vec<Character> {
        let mut cast = Vec::new();
        for (id, name) in [(ANA, "Ana"), (BO, "Bo")] {
            let character = Character {
                id,
                name: name.to_owned(),
                references: Vec::new(),
                voice: None,
            };
            insert(&mut cast, character, None).unwrap();
        }
        cast
    }

    /// Asset 1, an image of 40 by 30 pixels.
    fn image() -> Vec<Asset> {
        vec![Asset {
            correction: Default::default(),
            id: AssetId(1),
            name: "ana.png".to_owned(),
            blob: BlobHash::of(b"png"),
            spec: MediaSpec::Image(ImageSpec {
                width: 40,
                height: 30,
                codec: "png".to_owned(),
            }),
            user_media: true,
            made_with: Vec::new(),
        }]
    }

    fn cropped(x: u32, y: u32, width: u32, height: u32) -> CharacterReference {
        let crop = Crop {
            x,
            y,
            width,
            height,
        };
        CharacterReference {
            asset: AssetId(1),
            crop: Some(crop),
        }
    }

    #[test]
    fn a_name_is_kept_on_one_line_without_the_spaces_around_it() {
        let mut cast = cast();

        let before = rename(&mut cast, BO, "  Bo\nthe  dog ").unwrap();

        assert_eq!(before, "Bo");
        assert_eq!(cast[1].name, "Bo the dog");
    }

    #[test]
    fn a_name_must_not_be_blank_or_another_characters() {
        let mut cast = cast();
        let before = cast.clone();

        let blank = rename(&mut cast, BO, " \n");
        let taken = rename(&mut cast, BO, " Ana ");
        let same = rename(&mut cast, ANA, "Ana");

        let refused = |problem| Err(Error::CharacterRefused { problem });
        assert_eq!(blank, refused(CharacterProblem::BlankName));
        let name = "Ana".to_owned();
        let of_ana = CharacterProblem::NameTaken {
            name: name.clone(),
            character: ANA,
        };
        assert_eq!(taken, refused(of_ana));
        assert_eq!(same, Ok(name), "its own name is its to keep");
        assert_eq!(cast, before);
    }

    #[test]
    fn a_crop_is_some_of_its_image() {
        for (reference, problem) in [
            (cropped(0, 0, 40, 30), None),
            (cropped(39, 29, 1, 1), None),
            (
                cropped(5, 5, 0, 9),
                Some(CharacterProblem::EmptyCrop { asset: AssetId(1) }),
            ),
            (
                cropped(5, 5, 9, 0),
                Some(CharacterProblem::EmptyCrop { asset: AssetId(1) }),
            ),
        ] {
            assert_eq!(reference.check(&image()).err(), problem, "{reference:?}");
        }
        for outside in [
            cropped(0, 0, 41, 30),
            cropped(0, 0, 40, 31),
            cropped(39, 0, 2, 1),
            cropped(u32::MAX, 0, 2, 1),
        ] {
            let problem = CharacterProblem::CropOutside {
                asset: AssetId(1),
                crop: outside.crop.unwrap(),
                width: 40,
                height: 30,
            };
            assert_eq!(outside.check(&image()), Err(problem));
        }
    }

    #[test]
    fn references_are_set_all_or_not_at_all() {
        let mut cast = cast();
        let whole = CharacterReference {
            asset: AssetId(1),
            crop: None,
        };
        set_references(&mut cast, ANA, vec![whole], &image()).unwrap();

        let unknown = CharacterReference {
            asset: AssetId(9),
            crop: None,
        };
        let refused = set_references(&mut cast, ANA, vec![whole, unknown], &image());

        let problem = CharacterProblem::UnknownAsset { asset: AssetId(9) };
        assert_eq!(refused, Err(Error::CharacterRefused { problem }));
        assert_eq!(cast[0].references, [whole]);
    }
}
