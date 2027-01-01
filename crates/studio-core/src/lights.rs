//! What lights a Set: the lights that stand in it, and the environment all
//! around it. Brightness is in glTF's units and colours are as glTF's, so that
//! a light means here what it means in every other program that reads those.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::AssetId;
use crate::camera::{Millionths, unit};
use crate::error::Error;
use crate::media::MediaSpec;
use crate::ordered::check_name;
use crate::sets::SetItemId;

/// Red, green and blue from 0 to 1, in linear light and not as a picture encodes
/// them.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct Color(pub [Millionths; 3]);

impl Color {
    pub const WHITE: Color = Color([Millionths::ONE; 3]);

    fn check(self) -> Result<(), LightingProblem> {
        let range = Millionths::ZERO..=Millionths::ONE;
        match self.0.iter().all(|share| range.contains(share)) {
            true => Ok(()),
            false => Err(LightingProblem::ColorOutOfRange),
        }
    }
}

/// A light that stands in a Location or in one Shot's Set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Light {
    pub id: SetItemId,
    pub name: String,
    #[serde(flatten)]
    pub settings: LightSettings,
}

/// All that is seen of a light.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct LightSettings {
    pub kind: LightKind,
    #[serde(default = "white")]
    pub color: Color,
    /// In candela, or in lux for a directional light.
    pub brightness: Millionths,
}

/// The kind of a light, with where it is and where it shines.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum LightKind {
    /// Shines to all sides from one place, such as a bulb.
    Point { position: [Millionths; 3] },
    /// Shines from one place within a cone.
    Spot {
        position: [Millionths; 3],
        /// It is kept at length 1.
        direction: [Millionths; 3],
        /// By how many degrees from its direction it is at its full brightness,
        /// from 0 to less than `outer`. From there it fades.
        #[serde(default)]
        inner: Millionths,
        /// By how many degrees from its direction there is nothing left of it,
        /// up to 90.
        outer: Millionths,
    },
    /// Shines the same way everywhere, such as the sun, and is nowhere.
    Directional {
        /// It is kept at length 1.
        direction: [Millionths; 3],
    },
}

impl LightKind {
    /// Where it is, if it is anywhere.
    pub fn position(&self) -> Option<[Millionths; 3]> {
        let mut kind = *self;
        kind.position_mut().copied()
    }

    /// Where it shines, if that is one way.
    pub fn direction(&self) -> Option<[Millionths; 3]> {
        let mut kind = *self;
        kind.direction_mut().copied()
    }

    pub fn position_mut(&mut self) -> Option<&mut [Millionths; 3]> {
        match self {
            LightKind::Point { position } | LightKind::Spot { position, .. } => Some(position),
            LightKind::Directional { .. } => None,
        }
    }

    pub fn direction_mut(&mut self) -> Option<&mut [Millionths; 3]> {
        match self {
            LightKind::Spot { direction, .. } | LightKind::Directional { direction } => {
                Some(direction)
            }
            LightKind::Point { .. } => None,
        }
    }
}

/// What is to be different about a light. The rest stays.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LightChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// All of it: where a light is and where it shines belong to its kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<LightKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brightness: Option<Millionths>,
}

/// What surrounds a Location, and lights it from all sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Environment {
    pub kind: EnvironmentKind,
    /// What it is multiplied by. 1 leaves it as it is.
    #[serde(default = "as_it_is")]
    pub brightness: Millionths,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EnvironmentKind {
    /// The same colour all around.
    Color(Color),
    /// A picture of all directions, twice as wide as high.
    Picture {
        asset: AssetId,
        /// By how many degrees it is turned about the vertical, to the left as
        /// seen from inside. Not turned, its middle is ahead of a camera that
        /// isn't turned either. It is kept from 0 to less than 360.
        #[serde(default)]
        turn: Millionths,
    },
}

fn white() -> Color {
    Color::WHITE
}

fn as_it_is() -> Millionths {
    Millionths::ONE
}

/// Why nothing can shine as asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "problem", rename_all = "snake_case")]
pub enum LightingProblem {
    #[error("its brightness is below 0")]
    NegativeBrightness,
    #[error("the red, green and blue of its colour must be from 0 to 1")]
    ColorOutOfRange,
    /// All three of its direction's numbers are 0.
    #[error("it has no direction")]
    NoDirection,
    #[error(
        "its cone must be wider outside than inside, from 0 degrees inside to 90 outside at most"
    )]
    NotACone,
}

impl LightKind {
    /// As it is kept, if anything can shine so.
    fn checked(self) -> Result<LightKind, LightingProblem> {
        let direction = |direction| unit(direction).ok_or(LightingProblem::NoDirection);
        Ok(match self {
            LightKind::Point { .. } => self,
            LightKind::Spot {
                position,
                direction: to,
                inner,
                outer,
            } => {
                if inner < Millionths::ZERO || inner >= outer || outer > Millionths::whole(90) {
                    return Err(LightingProblem::NotACone);
                }
                LightKind::Spot {
                    position,
                    direction: direction(to)?,
                    inner,
                    outer,
                }
            }
            LightKind::Directional { direction: to } => LightKind::Directional {
                direction: direction(to)?,
            },
        })
    }

    /// What one is called that was given no name.
    pub fn name(&self) -> &'static str {
        match self {
            LightKind::Point { .. } => "Point light",
            LightKind::Spot { .. } => "Spot light",
            LightKind::Directional { .. } => "Directional light",
        }
    }
}

impl LightSettings {
    /// As they are kept, if anything can shine so.
    fn checked(self) -> Result<LightSettings, LightingProblem> {
        check_brightness(self.brightness)?;
        self.color.check()?;
        Ok(LightSettings {
            kind: self.kind.checked()?,
            ..self
        })
    }
}

impl Light {
    /// With what `change` says of it.
    pub(crate) fn changed(self, change: LightChange) -> Light {
        let old = self.settings;
        Light {
            id: self.id,
            name: change.name.unwrap_or(self.name),
            settings: LightSettings {
                kind: change.kind.unwrap_or(old.kind),
                color: change.color.unwrap_or(old.color),
                brightness: change.brightness.unwrap_or(old.brightness),
            },
        }
    }

    /// As it is kept, if it can be.
    pub(crate) fn checked(self) -> Result<Light, Error> {
        check_name("a light", &self.name)?;
        Ok(Light {
            name: self.name.trim().to_owned(),
            settings: self.settings.checked()?,
            ..self
        })
    }
}

impl Environment {
    /// As it is kept, if anything can shine so. Its picture isn't looked at.
    pub(crate) fn checked(self) -> Result<Environment, LightingProblem> {
        check_brightness(self.brightness)?;
        let kind = match self.kind {
            EnvironmentKind::Color(color) => {
                color.check()?;
                self.kind
            }
            EnvironmentKind::Picture { asset, turn } => EnvironmentKind::Picture {
                asset,
                turn: turn.wrapped(Millionths::whole(360)),
            },
        };
        Ok(Environment { kind, ..self })
    }

    /// The Asset its picture is, if it has one.
    pub fn picture(&self) -> Option<AssetId> {
        match self.kind {
            EnvironmentKind::Color(_) => None,
            EnvironmentKind::Picture { asset, .. } => Some(asset),
        }
    }
}

/// Whether media is a picture that shows all directions, by its shape.
pub(crate) fn shows_all_directions(spec: &MediaSpec) -> bool {
    match spec {
        MediaSpec::Image(image) => u64::from(image.width) == 2 * u64::from(image.height),
        _ => false,
    }
}

fn check_brightness(brightness: Millionths) -> Result<(), LightingProblem> {
    match brightness >= Millionths::ZERO {
        true => Ok(()),
        false => Err(LightingProblem::NegativeBrightness),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn number(value: f64) -> Millionths {
        Millionths::new(value).unwrap()
    }

    fn spot(inner: f64, outer: f64) -> LightSettings {
        LightSettings {
            kind: LightKind::Spot {
                position: [0.0, 3.0, 0.0].map(number),
                direction: [0.0, -5.0, 0.0].map(number),
                inner: number(inner),
                outer: number(outer),
            },
            color: Color::WHITE,
            brightness: number(40.0),
        }
    }

    #[test]
    fn a_direction_is_kept_at_length_one() {
        let LightKind::Spot { direction, .. } = spot(10.0, 30.0).checked().unwrap().kind else {
            panic!("it was a spot light");
        };
        assert_eq!(direction, [0.0, -1.0, 0.0].map(number));
    }

    #[test]
    fn a_cone_opens_outwards_and_to_half_a_ball_at_most() {
        for (inner, outer) in [(0.0, 90.0), (29.999999, 30.0)] {
            assert!(spot(inner, outer).checked().is_ok(), "{inner} {outer}");
        }
        for (inner, outer) in [(30.0, 30.0), (40.0, 30.0), (-1.0, 30.0), (0.0, 90.000001)] {
            let refused = spot(inner, outer).checked();
            assert_eq!(refused, Err(LightingProblem::NotACone), "{inner} {outer}");
        }
    }

    #[test]
    fn a_picture_is_turned_by_less_than_a_whole_turn() {
        for (turn, kept) in [(-90.0, 270.0), (360.0, 0.0), (725.5, 5.5), (359.0, 359.0)] {
            let picture = |turn| Environment {
                kind: EnvironmentKind::Picture {
                    asset: AssetId(1),
                    turn: number(turn),
                },
                brightness: Millionths::ONE,
            };
            assert_eq!(picture(turn).checked(), Ok(picture(kept)));
        }
    }

    #[test]
    fn a_light_is_written_with_what_its_kind_has() {
        let wire = json!({
            "kind": { "spot": {
                "position": [0, 3_000_000, 0],
                "direction": [0, -5_000_000, 0],
                "outer": 30_000_000,
            } },
            "brightness": 40_000_000,
        });
        assert_eq!(
            serde_json::from_value::<LightSettings>(wire).unwrap(),
            spot(0.0, 30.0)
        );
        let no_cone = json!({
            "kind": { "spot": { "position": [0, 0, 0], "direction": [0, 0, 1] } },
            "brightness": 1,
        });
        assert!(serde_json::from_value::<LightSettings>(no_cone).is_err());
    }
}
