//! What the Voices section changes.

use studio_core::api::Command;
use studio_core::{ProjectId, TimeRange, Voice, VoiceId, VoiceReference};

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
        }
    }

    /// Puts what `changed` makes of the references of `voice` in their place,
    /// unless that is what they are.
    pub(super) fn references(
        voice: &Voice,
        changed: impl FnOnce(&mut Vec<VoiceReference>),
    ) -> Option<VoiceEdit> {
        let mut references = voice.references.clone();
        changed(&mut references);
        (references != voice.references).then_some(VoiceEdit::SetReferences {
            voice: voice.id,
            references,
        })
    }

    /// Goes by this part of a reference, or by all of it again.
    pub(super) fn ranged(
        voice: &Voice,
        index: usize,
        range: Option<TimeRange>,
    ) -> Option<VoiceEdit> {
        VoiceEdit::references(voice, |references| {
            if let Some(reference) = references.get_mut(index) {
                reference.range = range;
            }
        })
    }
}
