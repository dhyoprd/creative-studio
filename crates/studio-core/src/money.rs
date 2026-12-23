//! Money: what Endpoints charge, and what a Run will cost.

use std::fmt;
use std::iter::Sum;
use std::ops::Add;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::Error;

/// Billionths of a dollar in a dollar.
const NANOS: u64 = 1_000_000_000;
/// The decimal places a [`Usd`] holds.
const PLACES: usize = 9;
/// The most dollars a Provider is believed to charge for one Job. More is a
/// mistake, such as an amount in another unit, and would use up any budget.
const DEAREST_JOB: f64 = 10_000.0;

/// An amount of US dollars, as a whole number of billionths.
///
/// Whole, because totals are compared with budgets: every sum is exact and
/// the same in any order, where adding `f32`s drifts by fractions of a cent
/// (ten times $0.01 is not $0.10). Billionths, because vendors price single
/// tokens and pixels far below a cent. A `u64` of them holds 18 billion
/// dollars, and arithmetic that would pass that stops there. It is never
/// negative: neither prices nor totals are.
///
/// On the wire it is a decimal string such as `"0.045"`, because a client
/// that reads JSON numbers as floats would bring the drift back.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Default,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(try_from = "RawUsd", into = "RawUsd")]
pub struct Usd {
    nanos: u64,
}

impl Usd {
    pub const ZERO: Usd = Usd { nanos: 0 };
    /// The largest amount, which stands for anything above it.
    pub const MAX: Usd = Usd { nanos: u64::MAX };

    /// `nanos` billionths of a dollar.
    pub const fn from_nanos(nanos: u64) -> Usd {
        Usd { nanos }
    }

    /// `cents` hundredths of a dollar.
    pub const fn from_cents(cents: u64) -> Usd {
        Usd {
            nanos: cents.saturating_mul(NANOS / 100),
        }
    }

    /// The decimal amount `usd` was written as: `0.01_f32` is one cent, not
    /// the binary fraction nearest to it. Below zero, or not a number, is
    /// nothing.
    pub fn from_f32(usd: f32) -> Usd {
        // An `f32` prints as the shortest decimal that reads back as it.
        let written: f64 = usd.to_string().parse().unwrap_or_default();
        Usd {
            nanos: (written * NANOS as f64).round() as u64,
        }
    }

    /// The amount a Provider reported that it charged for one Job, to the
    /// nearest billionth. `None` if it is no such amount: negative, not a
    /// number, or more than any Job costs.
    pub(crate) fn charged(usd: f64) -> Option<Usd> {
        (0.0..=DEAREST_JOB).contains(&usd).then(|| Usd {
            nanos: (usd * NANOS as f64).round() as u64,
        })
    }

    /// In billionths of a dollar.
    pub const fn as_nanos(self) -> u64 {
        self.nanos
    }

    /// The nearest `f32` of dollars: to show or to score, never to add up.
    pub fn as_f32(self) -> f32 {
        (self.nanos as f64 / NANOS as f64) as f32
    }

    /// `self * num / den`, rounded up to a whole billionth so that an
    /// estimate is never below the price. `den` must not be zero.
    pub(crate) fn scaled(self, num: u128, den: u128) -> Usd {
        let nanos = u128::from(self.nanos)
            .checked_mul(num)
            .map(|product| product.div_ceil(den));
        Usd {
            nanos: nanos.map_or(u64::MAX, |n| u64::try_from(n).unwrap_or(u64::MAX)),
        }
    }
}

impl Add for Usd {
    type Output = Usd;

    fn add(self, other: Usd) -> Usd {
        Usd {
            nanos: self.nanos.saturating_add(other.nanos),
        }
    }
}

impl Sum for Usd {
    fn sum<I: Iterator<Item = Usd>>(amounts: I) -> Usd {
        amounts.fold(Usd::ZERO, Add::add)
    }
}

/// The exact amount without a currency sign: whole cents, and as many more
/// places as it takes.
impl fmt::Display for Usd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let places = format!("{:0PLACES$}", self.nanos % NANOS);
        let places = match places.trim_end_matches('0') {
            short if short.len() < 2 => &places[..2],
            exact => exact,
        };
        write!(f, "{}.{places}", self.nanos / NANOS)
    }
}

/// Reads dollars as they are written, such as `3`, `0.05` or `0.0125`.
impl FromStr for Usd {
    type Err = Error;

    fn from_str(written: &str) -> Result<Usd, Error> {
        let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        let (whole, places) = written.split_once('.').unwrap_or((written, "0"));
        let nanos = (digits(whole) && digits(places) && places.len() <= PLACES)
            .then(|| {
                let whole: u64 = whole.parse().ok()?;
                let places: u64 = format!("{places:0<PLACES$}").parse().ok()?;
                whole.checked_mul(NANOS)?.checked_add(places)
            })
            .flatten();
        nanos
            .map(Usd::from_nanos)
            .ok_or_else(|| Error::InvalidArgument {
                reason: format!(
                    "an amount of dollars is written like 0.05, with at most {PLACES} decimal \
                     places, not {written:?}"
                ),
            })
    }
}

/// An amount of US dollars as a decimal string, such as "0.045".
#[derive(Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "Usd")]
struct RawUsd(#[schemars(regex(pattern = r"^[0-9]+(\.[0-9]{1,9})?$"))] String);

impl TryFrom<RawUsd> for Usd {
    type Error = Error;

    fn try_from(raw: RawUsd) -> Result<Usd, Error> {
        raw.0.parse()
    }
}

impl From<Usd> for RawUsd {
    fn from(usd: Usd) -> RawUsd {
        RawUsd(usd.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usd(written: &str) -> Usd {
        written.parse().unwrap()
    }

    #[test]
    fn a_charge_is_exact_and_what_cannot_be_one_is_none() {
        let usd = |written: &str| written.parse::<Usd>().ok();
        assert_eq!(Usd::charged(0.07), usd("0.07"));
        assert_eq!(Usd::charged(3.0 * 0.07), usd("0.21"), "units by price");
        assert_eq!(Usd::charged(0.0), Some(Usd::ZERO));
        assert_eq!(Usd::charged(-0.0), Some(Usd::ZERO));
        assert_eq!(Usd::charged(10_000.0), usd("10000"));
        for unusable in [
            -0.01,
            10_000.01,
            f64::MAX,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            assert_eq!(Usd::charged(unusable), None, "{unusable}");
        }
    }

    #[test]
    fn ten_cents_are_ten_times_a_cent() {
        let cents = std::iter::repeat_n(usd("0.01"), 10);

        assert_eq!(cents.sum::<Usd>(), usd("0.1"));
        assert_ne!(std::iter::repeat_n(0.01_f32, 10).sum::<f32>(), 0.1);
    }

    #[test]
    fn an_amount_is_written_exactly_and_reads_back() {
        for (nanos, written) in [
            (0, "0.00"),
            (10_000_000, "0.01"),
            (500_000_000, "0.50"),
            (12_500_000, "0.0125"),
            (1, "0.000000001"),
            (3_000_000_000, "3.00"),
        ] {
            assert_eq!(Usd::from_nanos(nanos).to_string(), written);
            assert_eq!(usd(written), Usd::from_nanos(nanos));
        }
        assert_eq!(usd("3"), Usd::from_cents(300));
    }

    #[test]
    fn it_is_a_string_on_the_wire() {
        assert_eq!(serde_json::to_string(&usd("0.045")).unwrap(), "\"0.045\"");
        assert_eq!(
            serde_json::from_str::<Usd>("\"0.045\"").unwrap(),
            usd("0.045")
        );
        assert!(serde_json::from_str::<Usd>("0.045").is_err());
    }

    #[test]
    fn what_is_not_an_amount_is_refused() {
        for written in [
            "",
            "-1",
            "+1",
            "1.",
            ".5",
            "1e3",
            "$1",
            "0.0000000001",
            "99999999999",
        ] {
            assert!(written.parse::<Usd>().is_err(), "{written:?}");
        }
    }

    #[test]
    fn an_f32_is_the_decimal_it_was_written_as() {
        assert_eq!(Usd::from_f32(0.01), usd("0.01"));
        assert_eq!(Usd::from_f32(12.34), usd("12.34"));
        assert_eq!(Usd::from_f32(0.0), Usd::ZERO);
        assert_eq!(Usd::from_f32(-1.0), Usd::ZERO);
        assert_eq!(Usd::from_f32(f32::NAN), Usd::ZERO);
        for shown in [0.01_f32, 0.25, 0.1, 12.34] {
            assert_eq!(Usd::from_f32(shown).as_f32(), shown);
        }
    }

    #[test]
    fn arithmetic_past_the_largest_amount_stops_there() {
        assert_eq!(Usd::MAX + usd("1"), Usd::MAX);
        assert_eq!(usd("1").scaled(u128::MAX, 1), Usd::MAX);
        assert_eq!(usd("1").scaled(u128::from(u64::MAX), 1), Usd::MAX);
    }

    #[test]
    fn a_share_of_an_amount_is_rounded_up() {
        assert_eq!(Usd::from_nanos(10).scaled(1, 3), Usd::from_nanos(4));
        assert_eq!(Usd::from_nanos(9).scaled(1, 3), Usd::from_nanos(3));
    }
}
