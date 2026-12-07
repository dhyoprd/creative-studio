//! Exact rational time.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::Error;

/// A rational number of seconds, such as 4/1 or 1001/30000, kept in lowest
/// terms so equal values compare and hash equal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "RawRational", into = "RawRational")]
pub struct Rational {
    num: i64,
    den: u32,
}

impl Rational {
    /// `num / den`; the denominator must be non-zero.
    pub fn new(num: i64, den: u32) -> Result<Rational, Error> {
        if den == 0 {
            return Err(Error::InvalidArgument {
                reason: format!("a rational needs a non-zero denominator, got {num}/{den}"),
            });
        }
        let divisor = gcd(num.unsigned_abs(), u64::from(den)).max(1);
        Ok(Rational {
            num: num / divisor as i64,
            den: (u64::from(den) / divisor) as u32,
        })
    }

    /// A whole number of seconds.
    pub fn whole(seconds: i64) -> Rational {
        Rational {
            num: seconds,
            den: 1,
        }
    }

    /// The numerator, in lowest terms.
    pub fn num(self) -> i64 {
        self.num
    }

    /// The denominator, in lowest terms; never zero.
    pub fn den(self) -> u32 {
        self.den
    }
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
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

    fn try_from(raw: RawRational) -> Result<Rational, Error> {
        Rational::new(raw.num, raw.den)
    }
}

impl From<Rational> for RawRational {
    fn from(r: Rational) -> RawRational {
        RawRational {
            num: r.num,
            den: r.den,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rational_is_kept_in_lowest_terms_and_a_zero_denominator_is_refused() {
        assert_eq!(Rational::new(8, 2).unwrap(), Rational::whole(4));
        assert_eq!(Rational::new(-2, 4).unwrap(), Rational::new(-1, 2).unwrap());
        assert_eq!(Rational::new(0, 7).unwrap(), Rational::new(0, 1).unwrap());
        assert!(Rational::new(1, 0).is_err());
        assert!(serde_json::from_str::<Rational>(r#"{"num":1,"den":0}"#).is_err());
    }
}
