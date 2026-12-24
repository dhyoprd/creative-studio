//! Where an analysis finds things in a picture, and how sure it is.
//!
//! A Model says both in floats, which have no equality to speak of and as many
//! ways to be written as there are printers. Here they are whole millionths,
//! rounded once, where the Model's answer is taken in. From there on they are
//! exact: they are equal, hashed, cached and sent as what they are. A
//! millionth of a picture 8,000 pixels wide is less than a hundredth of a
//! pixel. An `f32` holds every such number, so converting there and back
//! changes none.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The whole, in millionths.
const ONE: i32 = 1_000_000;

/// How far along a picture's width or height something is, in millionths of
/// it: 0 is the left or top edge, 1,000,000 the right or bottom one. What is
/// partly outside the picture lies before or after that, by one picture at
/// most.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "i32", into = "i32")]
pub struct Coordinate(#[schemars(range(min = -1_000_000, max = 2_000_000))] i32);

impl Coordinate {
    pub const MIN: Coordinate = Coordinate(-ONE);
    pub const MAX: Coordinate = Coordinate(2 * ONE);

    /// `share` of the way along, such as 0.5 for the middle, or the nearest
    /// there is to it. `None` if it is no number.
    pub fn new(share: f32) -> Option<Coordinate> {
        let millionths = millionths(share)?;
        Some(Coordinate(millionths.clamp(Self::MIN.0, Self::MAX.0)))
    }

    /// In millionths. `None` if that is out of range.
    pub fn from_millionths(millionths: i32) -> Option<Coordinate> {
        let coordinate = Coordinate(millionths);
        (Self::MIN..=Self::MAX)
            .contains(&coordinate)
            .then_some(coordinate)
    }

    pub fn millionths(self) -> i32 {
        self.0
    }

    /// As a share of the way along, from -1 to 2.
    pub fn share(self) -> f32 {
        share(self.0)
    }
}

impl TryFrom<i32> for Coordinate {
    type Error = String;

    fn try_from(millionths: i32) -> Result<Coordinate, String> {
        Coordinate::from_millionths(millionths)
            .ok_or_else(|| format!("{millionths} millionths is too far outside the picture"))
    }
}

impl From<Coordinate> for i32 {
    fn from(coordinate: Coordinate) -> i32 {
        coordinate.0
    }
}

/// How sure a Model is of something, in millionths: from 0 to 1,000,000. It is
/// the Model's own scale, so two Models' can't be compared.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "i32", into = "i32")]
pub struct Confidence(#[schemars(range(min = 0, max = 1_000_000))] i32);

impl Confidence {
    /// From 0 to 1, or the nearest to it. `None` if it is no number.
    pub fn new(share: f32) -> Option<Confidence> {
        Some(Confidence(millionths(share)?.clamp(0, ONE)))
    }

    /// In millionths. `None` if that is out of range.
    pub fn from_millionths(millionths: i32) -> Option<Confidence> {
        (0..=ONE)
            .contains(&millionths)
            .then_some(Confidence(millionths))
    }

    pub fn millionths(self) -> i32 {
        self.0
    }

    /// From 0 to 1.
    pub fn share(self) -> f32 {
        share(self.0)
    }
}

impl TryFrom<i32> for Confidence {
    type Error = String;

    fn try_from(millionths: i32) -> Result<Confidence, String> {
        Confidence::from_millionths(millionths)
            .ok_or_else(|| format!("{millionths} millionths is no confidence"))
    }
}

impl From<Confidence> for i32 {
    fn from(confidence: Confidence) -> i32 {
        confidence.0
    }
}

/// A place in a picture. It is written as `[x, y]`, as there are many of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(from = "[Coordinate; 2]", into = "[Coordinate; 2]")]
pub struct Point {
    pub x: Coordinate,
    pub y: Coordinate,
}

impl Point {
    /// `x` of the way across and `y` of the way down. `None` if either is no
    /// number.
    pub fn new(x: f32, y: f32) -> Option<Point> {
        Some(Point {
            x: Coordinate::new(x)?,
            y: Coordinate::new(y)?,
        })
    }
}

impl From<[Coordinate; 2]> for Point {
    fn from([x, y]: [Coordinate; 2]) -> Point {
        Point { x, y }
    }
}

impl From<Point> for [Coordinate; 2] {
    fn from(Point { x, y }: Point) -> [Coordinate; 2] {
        [x, y]
    }
}

/// `share` in millionths, which stops at the largest there are.
pub(crate) fn millionths(share: f32) -> Option<i32> {
    // In `f64`, which holds the product exactly.
    (!share.is_nan()).then(|| (f64::from(share) * f64::from(ONE)).round() as i32)
}

pub(crate) fn share(millionths: i32) -> f32 {
    (f64::from(millionths) / f64::from(ONE)) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_the_same_after_every_conversion() {
        for millionths in (-ONE..=2 * ONE).step_by(997).chain([-ONE, 0, ONE, 2 * ONE]) {
            let place = Coordinate::from_millionths(millionths).unwrap();

            assert_eq!(Coordinate::new(place.share()), Some(place));
            let json = serde_json::to_string(&place).unwrap();
            assert_eq!(json, millionths.to_string());
            assert_eq!(serde_json::from_str::<Coordinate>(&json).unwrap(), place);
        }
    }

    #[test]
    fn a_place_is_never_further_out_than_one_picture() {
        assert_eq!(Coordinate::new(-7.5), Some(Coordinate::MIN));
        assert_eq!(Coordinate::new(f32::INFINITY), Some(Coordinate::MAX));
        assert_eq!(Coordinate::new(f32::NAN), None);
        assert!(serde_json::from_str::<Coordinate>("2000001").is_err());
        assert!(serde_json::from_str::<Coordinate>("-1000001").is_err());
        assert!(serde_json::from_str::<Coordinate>("0.5").is_err());
    }

    #[test]
    fn a_confidence_is_from_nothing_to_certain() {
        assert_eq!(Confidence::new(0.924_927).unwrap().millionths(), 924_927);
        assert_eq!(Confidence::new(1.5), Confidence::from_millionths(ONE));
        assert_eq!(Confidence::new(-0.1), Confidence::from_millionths(0));
        assert_eq!(Confidence::new(f32::NAN), None);
        assert!(serde_json::from_str::<Confidence>("-1").is_err());
        assert!(serde_json::from_str::<Confidence>("1000001").is_err());
    }

    #[test]
    fn a_point_is_written_as_its_two_numbers() {
        let point = Point::new(0.25, 1.5).unwrap();

        let json = serde_json::to_string(&point).unwrap();

        assert_eq!(json, "[250000,1500000]");
        assert_eq!(serde_json::from_str::<Point>(&json).unwrap(), point);
        assert_eq!(Point::new(0.0, f32::NAN), None);
    }
}
