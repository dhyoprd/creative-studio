//! Calendar dates, for what vendors announce by the day.

use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::Error;

/// A day of the Gregorian calendar. On the wire it is written `2026-12-23`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "RawDate", into = "RawDate")]
pub struct Date {
    // In this order, so that a later date is a greater one.
    year: u16,
    month: u8,
    day: u8,
}

impl Date {
    /// The `day` of `month`, both from 1, or `None` if that month has no
    /// such day.
    pub const fn new(year: u16, month: u8, day: u8) -> Option<Date> {
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let days = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => 0,
        };
        if day == 0 || day > days || year > 9999 {
            return None;
        }
        Some(Date { year, month, day })
    }

    pub const fn year(self) -> u16 {
        self.year
    }

    /// From 1, January.
    pub const fn month(self) -> u8 {
        self.month
    }

    /// The day of the month, from 1.
    pub const fn day(self) -> u8 {
        self.day
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

impl FromStr for Date {
    type Err = Error;

    fn from_str(written: &str) -> Result<Date, Error> {
        let part = |text: Option<&str>, len: usize| {
            text.filter(|text| text.len() == len && text.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|text| text.parse::<u16>().ok())
        };
        let mut parts = written.splitn(3, '-');
        let year = part(parts.next(), 4);
        let month = part(parts.next(), 2);
        let day = part(parts.next(), 2);
        year.zip(month)
            .zip(day)
            // Two digits always fit.
            .and_then(|((year, month), day)| Date::new(year, month as u8, day as u8))
            .ok_or_else(|| Error::InvalidArgument {
                reason: format!("a date is written like 2026-12-23, not {written:?}"),
            })
    }
}

/// A calendar date, written like 2026-12-23.
#[derive(Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "Date")]
struct RawDate(#[schemars(extend("format" = "date"))] String);

impl TryFrom<RawDate> for Date {
    type Error = Error;

    fn try_from(raw: RawDate) -> Result<Date, Error> {
        raw.0.parse()
    }
}

impl From<Date> for RawDate {
    fn from(date: Date) -> RawDate {
        RawDate(date.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_reads_back_as_it_is_written_and_later_ones_are_greater() {
        let (checked, retires) = ("2026-12-23", "2027-01-04");

        let [checked, retires] = [checked, retires].map(|written| {
            let date: Date = written.parse().unwrap();
            assert_eq!(date.to_string(), written);
            date
        });

        assert!(checked < retires);
        assert_eq!(
            (checked.year(), checked.month(), checked.day()),
            (2026, 12, 23)
        );
    }

    #[test]
    fn a_day_no_month_has_is_refused() {
        for written in [
            "2026-02-29",
            "2026-13-01",
            "2026-00-10",
            "2026-04-31",
            "2026-4-3",
            "26-04-03",
            "2026-04",
            "2026-04-03-1",
            "soon",
        ] {
            assert!(written.parse::<Date>().is_err(), "{written}");
        }
        assert!("2028-02-29".parse::<Date>().is_ok(), "a leap year");
        assert!("1900-02-29".parse::<Date>().is_err(), "not a leap year");
    }
}
