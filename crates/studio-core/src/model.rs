//! The project model: what a project is, independent of how it is stored or
//! how clients reach it.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::storyboard::{NextIds, Storyboard};

/// A project's revision: bumped by every applied mutation (ADR-0008).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct Revision(pub u64);

impl Revision {
    /// The revision of a newly created project.
    pub const INITIAL: Revision = Revision(0);

    pub(crate) fn next(self) -> Revision {
        Revision(self.0 + 1)
    }
}

impl fmt::Display for Revision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// An open project's handle for this engine session. A project gets a new id
/// each time it is opened, so a handle kept past `close_project` is refused
/// instead of reaching whatever is opened next.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct ProjectId(pub u64);

impl fmt::Display for ProjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The Timeline's fixed frame rate as an exact fraction, in lowest terms,
/// such as 24/1 or 30000/1001.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "RawEditRate", into = "RawEditRate")]
pub struct EditRate {
    num: u32,
    den: u32,
}

impl EditRate {
    /// Frames per `den` seconds. Both parts must be non-zero; the fraction is
    /// reduced, so 48/2 and 24/1 are the same Edit Rate.
    pub fn new(num: u32, den: u32) -> Result<Self, Error> {
        if num == 0 || den == 0 {
            return Err(Error::InvalidArgument {
                reason: format!(
                    "an Edit Rate needs a non-zero numerator and denominator, got {num}/{den}"
                ),
            });
        }
        let divisor = gcd(num, den);
        Ok(Self {
            num: num / divisor,
            den: den / divisor,
        })
    }

    pub fn num(self) -> u32 {
        self.num
    }

    pub fn den(self) -> u32 {
        self.den
    }
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// The wire form of [`EditRate`], validated on the way in.
#[derive(Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "EditRate")]
struct RawEditRate {
    #[schemars(range(min = 1))]
    num: u32,
    #[schemars(range(min = 1))]
    den: u32,
}

impl TryFrom<RawEditRate> for EditRate {
    type Error = Error;

    fn try_from(raw: RawEditRate) -> Result<Self, Error> {
        EditRate::new(raw.num, raw.den)
    }
}

impl From<EditRate> for RawEditRate {
    fn from(rate: EditRate) -> Self {
        RawEditRate {
            num: rate.num,
            den: rate.den,
        }
    }
}

/// A frame size the Timeline is delivered in, such as 1080×1920 for vertical
/// 9:16. M1 has one, the primary Format, fixed at project creation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "RawFormat", into = "RawFormat")]
pub struct Format {
    width: u32,
    height: u32,
}

impl Format {
    /// Width and height in pixels; both must be non-zero.
    pub fn new(width: u32, height: u32) -> Result<Self, Error> {
        if width == 0 || height == 0 {
            return Err(Error::InvalidArgument {
                reason: format!("a Format needs a non-zero size, got {width}x{height}"),
            });
        }
        Ok(Self { width, height })
    }

    pub fn width(self) -> u32 {
        self.width
    }

    pub fn height(self) -> u32 {
        self.height
    }
}

/// The wire form of [`Format`], validated on the way in.
#[derive(Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "Format")]
struct RawFormat {
    #[schemars(range(min = 1))]
    width: u32,
    #[schemars(range(min = 1))]
    height: u32,
}

impl TryFrom<RawFormat> for Format {
    type Error = Error;

    fn try_from(raw: RawFormat) -> Result<Self, Error> {
        Format::new(raw.width, raw.height)
    }
}

impl From<Format> for RawFormat {
    fn from(format: Format) -> Self {
        RawFormat {
            width: format.width,
            height: format.height,
        }
    }
}

/// A project's own data. More of the relational spine (Takes, Assets,
/// Timeline) joins it in later M1 tickets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Project {
    pub name: String,
    /// The natural-language source text the production starts from.
    pub script: String,
    pub edit_rate: EditRate,
    pub primary_format: Format,
    pub storyboard: Storyboard,
}

/// Everything a project's writer keeps and its bundle stores: the project
/// clients see, plus the bookkeeping they don't.
#[derive(Debug, Clone)]
pub(crate) struct State {
    pub(crate) project: Project,
    pub(crate) next_ids: NextIds,
}

impl State {
    /// A newly created project's state.
    pub(crate) fn new(project: Project) -> State {
        State {
            project,
            next_ids: NextIds::FIRST,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_rate_is_kept_in_lowest_terms() {
        assert_eq!(EditRate::new(48, 2).unwrap(), EditRate::new(24, 1).unwrap());
        let ntsc = EditRate::new(30000, 1001).unwrap();
        assert_eq!((ntsc.num(), ntsc.den()), (30000, 1001));
    }

    #[test]
    fn zero_rates_and_sizes_are_invalid() {
        assert!(EditRate::new(0, 1).is_err());
        assert!(EditRate::new(24, 0).is_err());
        assert!(Format::new(0, 1920).is_err());
        assert!(Format::new(1080, 0).is_err());
    }

    #[test]
    fn invalid_values_are_refused_on_the_wire_too() {
        let rate: Result<EditRate, _> = serde_json::from_str(r#"{"num":24,"den":0}"#);
        let format: Result<Format, _> = serde_json::from_str(r#"{"width":0,"height":1}"#);
        assert!(rate.is_err());
        assert!(format.is_err());
    }
}
