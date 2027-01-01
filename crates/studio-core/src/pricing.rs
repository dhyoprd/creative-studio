//! Prices: what an Endpoint charges, by what it makes, and what one Job on
//! it is estimated to cost.

use std::fmt;
use std::iter::Sum;
use std::ops::Add;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::date::Date;
use crate::media::MediaSpec;
use crate::model::{Format, Resolution};
use crate::money::Usd;
use crate::time::Rational;

/// What an Endpoint charges for a Job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Price {
    /// For each unit, at every resolution `by_resolution` doesn't name.
    pub amount: Usd,
    pub per: PriceUnit,
    /// The resolutions whose unit costs something else.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_resolution: Vec<ResolutionPrice>,
    /// For a Job whose length is left to the Model, if that has a price of
    /// its own. Otherwise it costs as much as the Endpoint's longest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub any_length: Option<Usd>,
    /// The day it was last compared with what the Provider itself says.
    pub checked: Date,
    /// What the Provider lists now for what `amount` is known to be the price
    /// of, if that is so much more that it may be a mistake. Until a release
    /// has looked, a Job costs at least what this says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_doubt: Option<Usd>,
}

/// What an Endpoint charges by. A Job is billed for what it makes, which may
/// be more than was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PriceUnit {
    /// Each Job, whatever it makes.
    Job,
    /// Each second of video or audio made.
    OutputSecond,
    /// Each second of video or audio made, a started one as a whole one. It
    /// is also for a Provider that doesn't say how it bills a part of a
    /// second, so that the estimate isn't lower than the bill.
    StartedSecond,
    /// Each minute of video or audio made, a started one as a whole one.
    StartedMinute,
    /// Each minute of video or audio made, and of a part of one a sixtieth for
    /// each second, a started one as a whole one.
    MinuteByStartedSecond,
    /// Each million pixels of a picture.
    Megapixel,
    /// Each million pixels of a picture for each second it is made for.
    SecondMegapixel,
    /// Each million pixels of all Frames of a video together.
    FrameMegapixel,
    /// Each thousand characters of the text it works from.
    ThousandCharacters,
}

/// A unit's price at one resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResolutionPrice {
    pub resolution: Resolution,
    pub amount: Usd,
}

/// How large and how long a piece of media is, or the text it is made from, as
/// far as that is known before it is made. What it doesn't have, such as a
/// still's length, is `None` too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Extent {
    pub frame_size: Option<Format>,
    /// Seconds.
    pub duration: Option<Rational>,
    /// How many Frames a video has. `None` for one that isn't made yet, if
    /// its rate is the Model's.
    pub frames: Option<u64>,
    /// How many characters the text it is made from has.
    pub text_length: Option<u32>,
}

impl Extent {
    /// That of media which exists.
    pub fn of(spec: &MediaSpec) -> Extent {
        Extent {
            frame_size: spec
                .size()
                .and_then(|(width, height)| Format::new(width, height).ok()),
            duration: match spec {
                MediaSpec::Video(video) => Some(video.duration),
                MediaSpec::Audio(audio) => Some(audio.duration),
                MediaSpec::Image(_) | MediaSpec::Mesh(_) | MediaSpec::Splat(_) => None,
            },
            frames: match spec {
                MediaSpec::Video(video) => Some(video.frames),
                MediaSpec::Audio(_)
                | MediaSpec::Image(_)
                | MediaSpec::Mesh(_)
                | MediaSpec::Splat(_) => None,
            },
            text_length: None,
        }
    }
}

impl Price {
    /// A price of `amount` for each `per`, the same at every resolution, as
    /// of the day it was `checked`.
    pub const fn new(amount: Usd, per: PriceUnit, checked: Date) -> Price {
        Price {
            amount,
            per,
            by_resolution: Vec::new(),
            any_length: None,
            checked,
            in_doubt: None,
        }
    }

    /// What a Job that makes `made`, at `resolution` if the Endpoint offers
    /// several, costs. It is a minimum if the price goes by something that
    /// `made` doesn't say, or is in doubt.
    pub fn estimate(&self, made: &Extent, resolution: Option<Resolution>) -> Estimate {
        let at_resolution = self
            .by_resolution
            .iter()
            .find(|price| Some(price.resolution) == resolution);
        let amount = at_resolution.map_or(self.amount, |price| price.amount);
        let seconds = made.duration.map(|duration| {
            let num = u128::try_from(duration.num()).unwrap_or(0);
            (num, u128::from(duration.den()))
        });
        let megapixels = made.frame_size.map(|size| {
            let pixels = u128::from(size.width()) * u128::from(size.height());
            (pixels, 1_000_000)
        });
        let units = match self.per {
            PriceUnit::Job => Some((1, 1)),
            PriceUnit::OutputSecond => seconds,
            PriceUnit::StartedSecond => seconds.map(|(num, den)| (num.div_ceil(den), 1)),
            PriceUnit::StartedMinute => seconds.map(|(num, den)| (num.div_ceil(60 * den), 1)),
            PriceUnit::MinuteByStartedSecond => seconds.map(|(num, den)| (num.div_ceil(den), 60)),
            PriceUnit::Megapixel => megapixels,
            PriceUnit::SecondMegapixel => seconds.zip(megapixels).map(|(s, m)| {
                // At most 2^63 by 2^64, and 2^32 by 10^6.
                (s.0 * m.0, s.1 * m.1)
            }),
            PriceUnit::FrameMegapixel => made.frames.zip(megapixels).map(|(frames, m)| {
                // At most 2^64 by 2^64.
                (u128::from(frames).saturating_mul(m.0), m.1)
            }),
            PriceUnit::ThousandCharacters => {
                made.text_length.map(|length| (u128::from(length), 1000))
            }
        };
        match units {
            Some((num, den)) => Estimate {
                usd: amount.scaled(num, den),
                minimum: self.in_doubt.is_some(),
            },
            None => Estimate {
                usd: Usd::ZERO,
                minimum: true,
            },
        }
    }

    /// What a Job estimated at `known` costs if the Provider's list is right,
    /// where that is in doubt.
    pub(crate) fn doubted(&self, known: Usd) -> Option<Usd> {
        let (listed, amount) = (self.in_doubt?.as_nanos(), self.amount.as_nanos());
        Some(known.scaled(listed.into(), amount.max(1).into()))
    }
}

/// What something is expected to cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, JsonSchema)]
pub struct Estimate {
    /// In US dollars.
    pub usd: Usd,
    /// Whether it will cost at least `usd`, because the length of what it
    /// works from isn't known yet or the price is in doubt, and not about
    /// `usd`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub minimum: bool,
}

impl fmt::Display for Estimate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let at_least = if self.minimum { "at least " } else { "" };
        write!(f, "{at_least}${}", self.usd)
    }
}

impl Estimate {
    /// An estimate that nothing unknown can raise.
    pub const fn exactly(usd: Usd) -> Estimate {
        Estimate {
            usd,
            minimum: false,
        }
    }
}

/// A total is a minimum if any part of it is.
impl Add for Estimate {
    type Output = Estimate;

    fn add(self, other: Estimate) -> Estimate {
        Estimate {
            usd: self.usd + other.usd,
            minimum: self.minimum || other.minimum,
        }
    }
}

impl Sum for Estimate {
    fn sum<I: Iterator<Item = Estimate>>(estimates: I) -> Estimate {
        estimates.fold(Estimate::default(), Add::add)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHECKED: Date = Date::new(2026, 12, 23).unwrap();

    fn usd(written: &str) -> Usd {
        written.parse().unwrap()
    }

    fn price(amount: &str, per: PriceUnit) -> Price {
        Price::new(usd(amount), per, CHECKED)
    }

    fn made(size: Option<(u32, u32)>, seconds: Option<(i64, u32)>) -> Extent {
        Extent {
            frame_size: size.map(|(w, h)| Format::new(w, h).unwrap()),
            duration: seconds.map(|(num, den)| Rational::new(num, den).unwrap()),
            ..Extent::default()
        }
    }

    fn exactly(written: &str) -> Estimate {
        Estimate::exactly(usd(written))
    }

    const AT_LEAST_NOTHING: Estimate = Estimate {
        usd: Usd::ZERO,
        minimum: true,
    };

    #[test]
    fn a_price_per_job_is_the_same_whatever_is_made() {
        let price = price("0.04", PriceUnit::Job);

        for made in [
            made(None, None),
            made(Some((1920, 1080)), None),
            made(Some((1920, 1080)), Some((8, 1))),
        ] {
            assert_eq!(price.estimate(&made, None), exactly("0.04"));
        }
    }

    /// fal's example for LTX: 121 Frames of 1280 by 720 are about 112
    /// megapixels, and cost $0.1344.
    #[test]
    fn a_price_per_frame_megapixel_goes_by_the_pixels_of_every_frame() {
        let price = price("0.001205", PriceUnit::FrameMegapixel);
        let made = Extent {
            frames: Some(121),
            ..made(Some((1280, 720)), Some((121, 24)))
        };

        assert_eq!(price.estimate(&made, None), exactly("0.134373888"));
        let unknown = Extent {
            frames: None,
            ..made
        };
        assert_eq!(price.estimate(&unknown, None), AT_LEAST_NOTHING);
    }

    #[test]
    fn a_price_per_output_second_goes_by_length_alone() {
        let price = price("0.07", PriceUnit::OutputSecond);

        let five = price.estimate(&made(Some((1920, 1080)), Some((5, 1))), None);
        let half = price.estimate(&made(None, Some((1, 2))), None);

        assert_eq!(five, exactly("0.35"));
        assert_eq!(half, exactly("0.035"));
        assert_eq!(
            price.estimate(&made(Some((1920, 1080)), None), None),
            AT_LEAST_NOTHING,
            "of a length nobody knows"
        );
    }

    #[test]
    fn a_started_second_costs_as_much_as_a_whole_one() {
        let price = price("0.04", PriceUnit::StartedSecond);

        for (length, cost) in [
            ((0, 1), "0"),
            ((1, 1000), "0.04"),
            ((1, 1), "0.04"),
            ((1001, 1000), "0.08"),
            ((19, 2), "0.40"),
        ] {
            assert_eq!(
                price.estimate(&made(None, Some(length)), None),
                exactly(cost),
                "{length:?}"
            );
        }
        assert_eq!(price.estimate(&made(None, None), None), AT_LEAST_NOTHING);
    }

    /// Eight dollars have no sixtieth that can be written down.
    #[test]
    fn a_price_per_minute_is_exact_for_a_part_of_one() {
        let price = price("8", PriceUnit::MinuteByStartedSecond);

        for (length, cost) in [
            ((0, 1), "0"),
            ((3, 1), "0.40"),
            ((29, 10), "0.40"),
            ((15, 1), "2"),
            ((60, 1), "8"),
            ((90, 1), "12"),
        ] {
            let made = made(None, Some(length));
            assert_eq!(price.estimate(&made, None), exactly(cost), "{length:?}");
        }
        assert_eq!(price.estimate(&made(None, None), None), AT_LEAST_NOTHING);
    }

    #[test]
    fn a_started_minute_costs_as_much_as_a_whole_one() {
        let price = price("0.15", PriceUnit::StartedMinute);

        for (length, cost) in [
            ((0, 1), "0"),
            ((1, 2), "0.15"),
            ((60, 1), "0.15"),
            ((60_001, 1000), "0.30"),
            ((150, 1), "0.45"),
        ] {
            assert_eq!(
                price.estimate(&made(None, Some(length)), None),
                exactly(cost),
                "{length:?}"
            );
        }
        assert_eq!(price.estimate(&made(None, None), None), AT_LEAST_NOTHING);
    }

    #[test]
    fn a_price_per_megapixel_goes_by_size_alone() {
        let price = price("0.005", PriceUnit::Megapixel);

        // 1.024 × 1.024 = 1.048576 megapixels.
        let square = price.estimate(&made(Some((1024, 1024)), None), None);

        assert_eq!(square, exactly("0.00524288"));
        assert_eq!(
            price.estimate(&made(None, Some((8, 1))), None),
            AT_LEAST_NOTHING
        );
    }

    #[test]
    fn a_price_per_thousand_characters_goes_by_the_text_alone() {
        let price = price("0.08", PriceUnit::ThousandCharacters);
        let said = |text_length| Extent {
            text_length,
            ..made(None, None)
        };

        assert_eq!(price.estimate(&said(Some(1)), None), exactly("0.00008"));
        assert_eq!(price.estimate(&said(Some(2500)), None), exactly("0.20"));
        assert_eq!(price.estimate(&said(None), None), AT_LEAST_NOTHING);
    }

    #[test]
    fn a_price_per_second_megapixel_goes_by_both() {
        let price = price("0.02", PriceUnit::SecondMegapixel);

        // 2.0736 megapixels for five seconds.
        let video = price.estimate(&made(Some((1920, 1080)), Some((5, 1))), None);

        assert_eq!(video, exactly("0.20736"));
        for unknown in [
            made(Some((1920, 1080)), None),
            made(None, Some((5, 1))),
            made(None, None),
        ] {
            assert_eq!(price.estimate(&unknown, None), AT_LEAST_NOTHING);
        }
    }

    #[test]
    fn a_resolution_in_the_table_has_its_own_price() {
        let resolution = |short| Resolution::new(short).unwrap();
        let price = Price {
            by_resolution: vec![ResolutionPrice {
                resolution: resolution(1080),
                amount: usd("0.15"),
            }],
            ..price("0.10", PriceUnit::OutputSecond)
        };
        let eight = made(None, Some((8, 1)));

        assert_eq!(
            price.estimate(&eight, Some(resolution(1080))),
            exactly("1.20")
        );
        assert_eq!(
            price.estimate(&eight, Some(resolution(720))),
            exactly("0.80")
        );
        assert_eq!(price.estimate(&eight, None), exactly("0.80"));
    }

    #[test]
    fn a_price_in_doubt_is_a_minimum() {
        let price = Price {
            in_doubt: Some(usd("4")),
            ..price("0.10", PriceUnit::OutputSecond)
        };

        let five = price.estimate(&made(None, Some((5, 1))), None);

        assert_eq!((five.usd, five.minimum), (usd("0.50"), true));
        assert_eq!(price.doubted(five.usd), Some(usd("20")));
    }

    #[test]
    fn a_total_is_exact_and_a_minimum_if_any_part_is() {
        let known = [exactly("0.10"), exactly("0.20")];
        let unknown = Estimate {
            usd: usd("0.30"),
            minimum: true,
        };

        assert_eq!(known.into_iter().sum::<Estimate>(), exactly("0.30"));
        let total: Estimate = known.into_iter().chain([unknown]).sum();
        assert_eq!((total.usd, total.minimum), (usd("0.60"), true));
        assert_eq!(std::iter::empty().sum::<Estimate>(), exactly("0"));
    }
}
