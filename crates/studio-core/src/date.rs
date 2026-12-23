//! Calendar dates, for what vendors announce by the day.

use std::fmt;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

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

    /// The day `time` is in, in UTC. A time before 1970 is its first day.
    pub fn of(time: SystemTime) -> Date {
        let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
        // Counted from 1 March of the year 0, so that a leap day ends its
        // year and every 400 years, an era, are the same 146,097 days long.
        let days = since.as_secs() / (24 * 60 * 60) + 719_468;
        let (era, day) = (days / 146_097, days % 146_097);
        let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
        let day = day - (365 * year + year / 4 - year / 100);
        // Months from March take 153 days for every five.
        let month = (5 * day + 2) / 153;
        let day = day - (153 * month + 2) / 5 + 1;
        let (month, next) = match month {
            0..=9 => (month + 3, 0),
            _ => (month - 9, 1),
        };
        u16::try_from(400 * era + year + next)
            .ok()
            // Both are in their month's range.
            .and_then(|year| Date::new(year, month as u8, day as u8))
            .unwrap_or(Date {
                year: 9999,
                month: 12,
                day: 31,
            })
    }

    /// How many days `later` is after this one, or none if it isn't later.
    pub fn days_until(self, later: Date) -> u32 {
        later.days().saturating_sub(self.days())
    }

    /// The days since 1 March of the year 0, or since that of the year before
    /// for the first two months: [`Date::of`] the other way round.
    fn days(self) -> u32 {
        let (year, month) = (u32::from(self.year), u32::from(self.month));
        // Shifted by an era, so that no year is before the first.
        let (year, month) = match month {
            3.. => (year + 400, month - 3),
            _ => (year + 399, month + 9),
        };
        let leap_days = year / 4 - year / 100 + year / 400;
        365 * year + leap_days + (153 * month + 2) / 5 + u32::from(self.day)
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
    use std::time::Duration;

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
    fn a_time_is_on_its_day_in_utc() {
        let on = |secs: u64| Date::of(UNIX_EPOCH + Duration::from_secs(secs)).to_string();
        // From `date -u -r <secs> +%F`.
        for (secs, day) in [
            (0, "1970-01-01"),
            (86_399, "1970-01-01"),
            (86_400, "1970-01-02"),
            (951_782_400, "2000-02-29"),
            (951_868_800, "2000-03-01"),
            (1_798_761_599, "2026-12-31"),
            (1_798_761_600, "2027-01-01"),
            (1_835_395_200, "2028-02-29"),
            (4_107_542_400, "2100-03-01"),
            (253_402_300_799, "9999-12-31"),
            // The year 10000. A `SystemTime` on Windows ends in the year 30828.
            (253_402_300_800, "9999-12-31"),
        ] {
            assert_eq!(on(secs), day);
        }
        let before = UNIX_EPOCH - Duration::from_secs(1);
        assert_eq!(Date::of(before).to_string(), "1970-01-01");
    }

    #[test]
    fn days_are_counted_over_months_and_leap_years() {
        let days = |from: &str, to: &str| {
            let [from, to] = [from, to].map(|written| written.parse::<Date>().unwrap());
            from.days_until(to)
        };

        assert_eq!(days("2026-12-23", "2026-12-23"), 0);
        assert_eq!(days("2026-12-23", "2027-01-04"), 12);
        assert_eq!(days("2027-01-04", "2026-12-23"), 0, "it is over");
        assert_eq!(days("2027-02-28", "2027-03-01"), 1);
        assert_eq!(days("2028-02-28", "2028-03-01"), 2, "a leap year");
        assert_eq!(days("2000-01-01", "2400-01-01"), 146_097);
        assert_eq!(days("0000-01-01", "0000-03-01"), 60);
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
