//! What the Characters panel changes, and the lists of references that its
//! gestures make.

use studio_core::api::Command;
use studio_core::{Character, CharacterId, CharacterReference, Crop, ProjectId, VoiceId};

use super::voices::VoiceEdit;

/// A change the user made to a Character or a Voice: one command, so one undo step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Edit {
    Create {
        name: String,
    },
    Rename {
        character: CharacterId,
        name: String,
    },
    Delete(CharacterId),
    SetReferences {
        character: CharacterId,
        references: Vec<CharacterReference>,
    },
    /// Has it speak in this Voice, or in none.
    SetVoice {
        character: CharacterId,
        voice: Option<VoiceId>,
    },
    Voice(VoiceEdit),
}

impl Edit {
    /// The API command that makes this change to `project`.
    pub(crate) fn command(self, project: ProjectId) -> Command {
        match self {
            Edit::Create { name } => Command::CreateCharacter { project, name },
            Edit::Rename { character, name } => Command::RenameCharacter {
                project,
                character,
                name,
            },
            Edit::Delete(character) => Command::DeleteCharacter { project, character },
            Edit::SetReferences {
                character,
                references,
            } => Command::SetCharacterReferences {
                project,
                character,
                references,
            },
            Edit::SetVoice { character, voice } => Command::SetCharacterVoice {
                project,
                character,
                voice,
            },
            Edit::Voice(edit) => edit.command(project),
        }
    }

    /// Puts what `changed` makes of the references of `character` in their
    /// place, unless that is what they are.
    pub(super) fn references(
        character: &Character,
        changed: impl FnOnce(&mut Vec<CharacterReference>),
    ) -> Option<Edit> {
        let mut references = character.references.clone();
        changed(&mut references);
        (references != character.references).then_some(Edit::SetReferences {
            character: character.id,
            references,
        })
    }

    /// Moves a reference so that it is at `to` once it is out of `from`.
    pub(super) fn moved(character: &Character, from: usize, to: usize) -> Option<Edit> {
        Edit::references(character, |references| {
            if from < references.len() && to < references.len() {
                let reference = references.remove(from);
                references.insert(to, reference);
            }
        })
    }

    /// Crops a reference, or shows all of its image again.
    pub(super) fn cropped(character: &Character, index: usize, crop: Option<Crop>) -> Option<Edit> {
        Edit::references(character, |references| {
            if let Some(reference) = references.get_mut(index) {
                reference.crop = crop;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_core::AssetId;

    fn mara() -> Character {
        let reference = |id| CharacterReference {
            asset: AssetId(id),
            crop: None,
        };
        Character {
            voice: None,
            id: CharacterId(1),
            name: "Mara".to_owned(),
            references: [1, 2, 3].map(reference).to_vec(),
        }
    }

    fn order(edit: Option<Edit>) -> Option<Vec<u64>> {
        let Some(Edit::SetReferences { references, .. }) = edit else {
            return None;
        };
        Some(references.iter().map(|r| r.asset.0).collect())
    }

    #[test]
    fn a_reference_moves_and_one_that_stays_is_no_edit() {
        let mara = mara();
        assert_eq!(order(Edit::moved(&mara, 2, 0)), Some(vec![3, 1, 2]));
        assert_eq!(order(Edit::moved(&mara, 0, 2)), Some(vec![2, 3, 1]));
        assert_eq!(order(Edit::moved(&mara, 1, 1)), None);
        assert_eq!(order(Edit::moved(&mara, 2, 3)), None);
        assert_eq!(Edit::cropped(&mara, 0, None), None);
    }
}
