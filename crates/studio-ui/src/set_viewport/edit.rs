//! What the user changes of a Shot's virtual camera.

use studio_core::api::Command;
use studio_core::{CameraKey, ProjectId, ShotId};

/// A change of a Shot's virtual camera: one command, and so one undo step.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Edit {
    /// The whole path, through these keys.
    Set(Vec<CameraKey>),
}

impl Edit {
    /// The API command that makes this change to `shot`.
    pub(crate) fn command(self, project: ProjectId, shot: ShotId) -> Command {
        match self {
            Edit::Set(keys) => Command::SetCamera {
                project,
                shot,
                keys: Some(keys),
            },
        }
    }
}
