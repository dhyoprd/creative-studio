//! What an Endpoint makes of a virtual camera.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::camera_moves::MoveDirection;

/// The form in which an Endpoint takes a camera. Its adapter turns a Camera
/// Path into that.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "form", rename_all = "snake_case")]
pub enum CameraForm {
    /// It follows the Camera Path itself.
    Path {
        /// Whether it follows the lens too, and not only where the camera
        /// stands and looks.
        lens: bool,
    },
    /// It knows some Camera Moves by name.
    Moves {
        named: Vec<MoveDirection>,
        /// Whether one clip may have several.
        several: bool,
    },
    /// It reads of the camera in the prompt, and in no other way.
    #[default]
    Words,
}

impl CameraForm {
    pub(crate) fn is_words(&self) -> bool {
        *self == CameraForm::Words
    }
}
