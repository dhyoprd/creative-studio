//! The media that a Job is given to work from.

use studio_core::{JobInput, JobWorkspace, MediaRef, ProviderError};

/// The file of `media`, one of the inputs of a Job in `workspace`.
pub(crate) fn given<'a>(
    workspace: &'a JobWorkspace,
    media: &MediaRef,
) -> Result<&'a JobInput, ProviderError> {
    let given = workspace.inputs.iter().find(|given| given.media == *media);
    given.ok_or_else(|| ProviderError::Unsupported {
        reason: "it wasn't given the media to work from".to_owned(),
    })
}
