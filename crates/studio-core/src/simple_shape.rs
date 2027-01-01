//! The shapes that ship with the app, to block out a place with before there is
//! anything to put there. One that a project takes is an ordinary Asset.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::Readers;
use crate::blobs::{BlobStore, StageError};
use crate::error::Error;
use crate::exec::MediaRef;
use crate::keep::{Kept, Made};
use crate::sets::{SetHolder, Transform};

/// A shape that ships with the app. It is in metres, and stands on the ground.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SimpleShape {
    /// Flat and 5 by 5 metres, for a wall as well.
    Floor,
    /// 1 metre to each side.
    Box,
    /// 1 metre high and across.
    Cylinder,
    /// 1 metre across.
    Ball,
    /// A person of 1.75 metres, as the Set Viewport draws one to compare with.
    Figure,
}

impl SimpleShape {
    pub const ALL: [SimpleShape; 5] = [
        SimpleShape::Floor,
        SimpleShape::Box,
        SimpleShape::Cylinder,
        SimpleShape::Ball,
        SimpleShape::Figure,
    ];

    /// How many metres it is from left to right, from the ground up and from back to
    /// front. It stands about in the middle of that: the feet of the figure point
    /// forward.
    pub fn size(self) -> [f64; 3] {
        match self {
            SimpleShape::Floor => [5.0, 0.0, 5.0],
            SimpleShape::Box | SimpleShape::Cylinder | SimpleShape::Ball => [1.0; 3],
            SimpleShape::Figure => [0.64, 1.75, 0.34],
        }
    }
}

/// As its Asset is called.
impl fmt::Display for SimpleShape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SimpleShape::Floor => "Floor",
            SimpleShape::Box => "Box",
            SimpleShape::Cylinder => "Cylinder",
            SimpleShape::Ball => "Ball",
            SimpleShape::Figure => "Human figure",
        })
    }
}

/// Where a shape is to stand.
#[derive(Debug, Clone)]
pub(crate) struct PlacedShape {
    pub(crate) holder: SetHolder,
    /// Without one it is called as the shape is.
    pub(crate) name: Option<String>,
    pub(crate) transform: Transform,
}

/// Puts `shape` into `blobs`. Nobody brought or made it, so it isn't the user's
/// media.
pub(crate) fn ingest(
    blobs: &BlobStore,
    readers: &Readers,
    shape: SimpleShape,
) -> Result<Kept, Error> {
    let staged = blobs.stage_from((readers.simple_shapes)(shape));
    let staged = staged.map_err(|error| match error {
        StageError::Source(error) | StageError::Store(error) => Error::storage(error),
    })?;
    let broken = |reason: &str| Error::Internal {
        message: format!("the {shape} that ships with the app can't be read: {reason}"),
    };
    let spec = readers.three_d.inspect(staged.path());
    let spec = spec.map_err(|error| broken(&error.to_string()))?;
    let spec = spec.ok_or_else(|| broken("it isn't 3D media"))?;
    let blob = staged.place().map_err(Error::storage)?;
    Ok(Kept {
        name: shape.to_string(),
        made: Made {
            media: MediaRef { blob, spec },
            user_media: false,
            made_with: Vec::new(),
        },
    })
}
