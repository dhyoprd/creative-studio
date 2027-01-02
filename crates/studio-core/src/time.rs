//! Exact rational time (ADR-0015): media and Timeline times are fractions
//! of a second, never `f64` seconds.

use std::cmp::Ordering;
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::Error;

/// An exact fraction, kept in lowest terms with a positive denominator, such
/// as a time of 1001/30000 seconds or a frame rate of 30000/1001 per second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "RawRational", into = "RawRational")]
pub struct Rational {
    num: i64,
    den: u32,
}

impl Rational {
    /// Zero seconds: the first frame's time.
    pub const ZERO: Rational = Rational { num: 0, den: 1 };

    /// `num / den`, reduced. The denominator must be non-zero.
    pub fn new(num: i64, den: u32) -> Result<Rational, Error> {
        if den == 0 {
            return Err(Error::InvalidArgument {
                reason: format!("a rational value needs a non-zero denominator, got {num}/0"),
            });
        }
        Ok(Self::reduced(i128::from(num), i128::from(den))
            .expect("dividing by a common factor never grows a value"))
    }

    /// A whole number of seconds.
    pub const fn whole(value: i64) -> Rational {
        Rational { num: value, den: 1 }
    }

    /// The numerator, carrying the sign.
    pub fn num(self) -> i64 {
        self.num
    }

    /// The denominator, always positive.
    pub fn den(self) -> u32 {
        self.den
    }

    /// `self * other`, or `None` if the reduced result doesn't fit.
    pub fn checked_mul(self, other: Rational) -> Option<Rational> {
        Self::reduced(
            i128::from(self.num) * i128::from(other.num),
            i128::from(self.den) * i128::from(other.den),
        )
    }

    /// `self + other`, or `None` if the reduced result doesn't fit.
    pub fn checked_add(self, other: Rational) -> Option<Rational> {
        let (a, b) = (i128::from(self.den), i128::from(other.den));
        Self::reduced(i128::from(self.num) * b + i128::from(other.num) * a, a * b)
    }

    /// `self - other`, or `None` if the reduced result doesn't fit.
    pub fn checked_sub(self, other: Rational) -> Option<Rational> {
        self.checked_add(Rational {
            num: other.num.checked_neg()?,
            den: other.den,
        })
    }

    /// The reciprocal, such as the duration of one frame at a frame rate.
    /// `None` for zero.
    pub fn recip(self) -> Option<Rational> {
        if self.num == 0 {
            return None;
        }
        Self::reduced(i128::from(self.den), i128::from(self.num))
    }

    /// How many Frames at `rate` per second it takes to show something for this many
    /// seconds, the last of which may go on for longer. `None` if either isn't more
    /// than 0, or they are too many to count.
    pub fn frames_at(self, rate: Rational) -> Option<u32> {
        if self.num <= 0 || rate.num <= 0 {
            return None;
        }
        let exactly = self.checked_mul(rate)?;
        let frames = exactly.num.cast_unsigned().div_ceil(exactly.den.into());
        u32::try_from(frames).ok()
    }

    /// Reduces `num / den` (with `den != 0`) to lowest terms, moving the sign
    /// to the numerator.
    fn reduced(num: i128, den: i128) -> Option<Rational> {
        debug_assert!(den != 0);
        let divisor = gcd(num.unsigned_abs(), den.unsigned_abs()).max(1) as i128;
        let sign = if den < 0 { -1 } else { 1 };
        Some(Rational {
            num: i64::try_from(sign * num / divisor).ok()?,
            den: u32::try_from(den.abs() / divisor).ok()?,
        })
    }
}

/// A span of time in seconds: from `start` up to, but not at, `end`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct TimeRange {
    pub start: Rational,
    pub end: Rational,
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

impl Default for Rational {
    fn default() -> Rational {
        Rational::ZERO
    }
}

impl Ord for Rational {
    fn cmp(&self, other: &Self) -> Ordering {
        (i128::from(self.num) * i128::from(other.den))
            .cmp(&(i128::from(other.num) * i128::from(self.den)))
    }
}

impl PartialOrd for Rational {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Rational {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.num, self.den)
    }
}

/// The wire form of [`Rational`], validated on the way in.
#[derive(Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "Rational")]
struct RawRational {
    num: i64,
    #[schemars(range(min = 1))]
    den: u32,
}

impl TryFrom<RawRational> for Rational {
    type Error = Error;

    fn try_from(raw: RawRational) -> Result<Self, Error> {
        Rational::new(raw.num, raw.den)
    }
}

impl From<Rational> for RawRational {
    fn from(value: Rational) -> Self {
        RawRational {
            num: value.num,
            den: value.den,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(num: i64, den: u32) -> Rational {
        Rational::new(num, den).unwrap()
    }

    #[test]
    fn values_are_kept_in_lowest_terms() {
        assert_eq!(r(2002, 60000), r(1001, 30000));
        assert_eq!((r(-4, 8).num(), r(-4, 8).den()), (-1, 2));
        assert_eq!(r(0, 7), Rational::ZERO);
        assert!(Rational::new(1, 0).is_err());
    }

    #[test]
    fn arithmetic_is_exact() {
        // Three frames at 30000/1001 fps, in a 1/30000 time base.
        let frame = r(30000, 1001).recip().unwrap();
        assert_eq!(frame, r(1001, 30000));
        assert_eq!(r(3003, 1).checked_mul(r(1, 30000)), Some(r(1001, 10000)));
        assert_eq!(r(1, 3).checked_add(r(1, 6)), Some(r(1, 2)));
        assert_eq!(r(1, 3).checked_sub(r(1, 2)), Some(r(-1, 6)));
        assert_eq!(Rational::ZERO.recip(), None);
        assert_eq!(r(-2, 3).recip(), Some(r(-3, 2)));
    }

    #[test]
    fn as_many_frames_as_it_takes_go_into_a_length() {
        let ntsc = r(24000, 1001);
        for (seconds, rate, frames) in [
            (r(4, 1), r(24, 1), Some(96)),
            // 95.9, the last of which goes on for a little longer.
            (r(4, 1), ntsc, Some(96)),
            (r(1, 10), r(1, 1), Some(1)),
            (Rational::ZERO, ntsc, None),
            (r(4, 1), Rational::ZERO, None),
            (r(i64::MAX, 1), r(1, 1), None),
        ] {
            assert_eq!(seconds.frames_at(rate), frames, "{seconds:?} at {rate:?}");
        }
    }

    #[test]
    fn a_whole_number_is_over_one() {
        assert_eq!(r(8, 2), Rational::whole(4));
        assert_eq!(
            (Rational::whole(-3).num(), Rational::whole(-3).den()),
            (-3, 1)
        );
    }

    #[test]
    fn ordering_compares_values_not_parts() {
        assert!(r(1001, 30000) < r(1, 24));
        assert!(r(-1, 2) < Rational::ZERO);
        assert_eq!(r(1, 2).cmp(&r(2, 4)), Ordering::Equal);
    }

    #[test]
    fn a_zero_denominator_is_refused_on_the_wire() {
        assert!(serde_json::from_str::<Rational>(r#"{"num":1,"den":0}"#).is_err());
        assert_eq!(
            serde_json::from_str::<Rational>(r#"{"num":2,"den":4}"#).unwrap(),
            r(1, 2)
        );
    }
}
