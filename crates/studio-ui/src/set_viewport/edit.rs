//! What the user changes of a Shot's virtual camera.

use studio_core::api::Command;
use studio_core::{CameraKey, CameraMove, CameraPath, ProjectId, ShotId};

/// A change of a Shot's virtual camera: one command, and so one undo step.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Edit {
    /// The whole path, through these keys.
    Set(Vec<CameraKey>),
    /// Back to that of a Shot nobody has directed.
    Reset,
    Moves(Vec<CameraMove>),
}

/// A Shot's camera as the user has it now.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Change {
    pub(super) path: CameraPath,
    /// What makes the project's so. `None` while a drag goes on.
    pub(super) edit: Option<Edit>,
}

impl Change {
    /// The whole of `path`.
    pub(super) fn set(path: CameraPath) -> Change {
        let keys = path.keys().to_vec();
        Change {
            path,
            edit: Some(Edit::Set(keys)),
        }
    }

    /// `path`, for as long as a drag goes on.
    pub(super) fn meanwhile(path: CameraPath) -> Change {
        Change { path, edit: None }
    }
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
            Edit::Reset => Command::SetCamera {
                project,
                shot,
                keys: None,
            },
            Edit::Moves(moves) => Command::ApplyCameraMoves {
                project,
                shot,
                moves,
            },
        }
    }
}
