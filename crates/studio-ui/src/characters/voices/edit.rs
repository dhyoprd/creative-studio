//! What the Voices section changes.

use studio_core::api::Command;
use studio_core::{AssetId, ProjectId, ProviderVoice, TimeRange, Voice, VoiceId, VoiceReference};

/// A change the user made to a Voice: one command, so one undo step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VoiceEdit {
    Create {
        name: String,
    },
    Rename {
        voice: VoiceId,
        name: String,
    },
    Describe {
        voice: VoiceId,
        description: Option<String>,
    },
    Delete(VoiceId),
    SetReferences {
        voice: VoiceId,
        references: Vec<VoiceReference>,
    },
    /// Has it speak with `to` at the Provider of that.
    Bind {
        voice: VoiceId,
        to: ProviderVoice,
    },
    Unbind {
        voice: VoiceId,
        from: ProviderVoice,
    },
}

impl VoiceEdit {
    /// The API command that makes this change to `project`.
    pub(crate) fn command(self, project: ProjectId) -> Command {
        match self {
            VoiceEdit::Create { name } => Command::CreateVoice { project, name },
            VoiceEdit::Rename { voice, name } => Command::RenameVoice {
                project,
                voice,
                name,
            },
            VoiceEdit::Describe { voice, description } => Command::SetVoiceDescription {
                project,
                voice,
                description,
            },
            VoiceEdit::Delete(voice) => Command::DeleteVoice { project, voice },
            VoiceEdit::SetReferences { voice, references } => Command::SetVoiceReferences {
                project,
                voice,
                references,
            },
            VoiceEdit::Bind { voice, to } => Command::AddVoiceBinding {
                project,
                voice,
                of: to,
            },
            VoiceEdit::Unbind { voice, from } => Command::RemoveVoiceBinding {
                project,
                voice,
                of: from,
            },
        }
    }
}

/// A change to what a Voice goes by, where each recording is meant by its place
/// before any other change of the same frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Change {
    /// Goes by this part of it, or by all of it.
    Range(usize, Option<TimeRange>),
    Swap(usize, usize),
    Remove(usize),
    Add(AssetId),
}

/// One edit for each of the `changes` of a frame to the references of `voice`.
/// What was typed comes first: it was there before the click that had its box let
/// go, and it moves nothing.
pub(super) fn of_references(voice: &Voice, mut changes: Vec<Change>) -> Vec<VoiceEdit> {
    changes.sort_by_key(|change| !matches!(change, Change::Range(..)));
    let mut references = voice.references.clone();
    let mut edits = Vec::new();
    for change in changes {
        let before = references.clone();
        match change {
            Change::Range(index, range) => references[index].range = range,
            Change::Swap(one, other) => references.swap(one, other),
            Change::Remove(index) => {
                references.remove(index);
            }
            Change::Add(asset) => references.push(VoiceReference { asset, range: None }),
        }
        if references != before {
            edits.push(VoiceEdit::SetReferences {
                voice: voice.id,
                references: references.clone(),
            });
        }
    }
    edits
}

#[cfg(test)]
mod tests {
    use studio_core::Rational;

    use super::*;

    #[test]
    fn what_was_typed_is_kept_by_the_click_that_ends_it() {
        let reference = |id| VoiceReference {
            asset: AssetId(id),
            range: None,
        };
        let voice = Voice {
            id: VoiceId(1),
            name: "Mara".to_owned(),
            description: None,
            references: vec![reference(1), reference(2)],
            bindings: Vec::new(),
        };
        let range = Some(TimeRange {
            start: Rational::ZERO,
            end: Rational::whole(1),
        });
        let part = VoiceReference {
            range,
            ..reference(2)
        };
        let set = |references: &[VoiceReference]| VoiceEdit::SetReferences {
            voice: voice.id,
            references: references.to_vec(),
        };

        let edits = of_references(&voice, vec![Change::Remove(0), Change::Range(1, range)]);

        assert_eq!(edits, [set(&[reference(1), part]), set(&[part])]);
        assert_eq!(of_references(&voice, vec![Change::Range(0, None)]), []);
    }
}
