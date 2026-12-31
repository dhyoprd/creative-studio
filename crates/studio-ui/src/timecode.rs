//! Times as `HH:MM:SS:FF` timecode at the Edit Rate. It counts whole frames,
//! so a fractional rate such as 30000/1001 runs on its nearest whole one
//! (non-drop-frame), and every timecode names one exact time.

use studio_core::{EditRate, Rational};

use crate::{inspector, snap};

/// The timecode of the frame showing at `time`.
pub(crate) fn format(time: Rational, rate: EditRate) -> String {
    let frames = (i128::from(time.num()) * i128::from(rate.num()))
        .div_euclid(i128::from(time.den()) * i128::from(rate.den()));
    let frames = frames.max(0);
    let per_second = i128::from(nominal(rate));
    let seconds = frames / per_second;
    format!(
        "{:02}:{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        frames % per_second
    )
}

/// The exact time a timecode names, written `FF`, `SS:FF`, `MM:SS:FF` or
/// `HH:MM:SS:FF`. `None` if it isn't one.
pub(crate) fn parse(written: &str, rate: EditRate) -> Option<Rational> {
    let fields = written
        .trim()
        .split(':')
        .map(|field| {
            let digits = !field.is_empty() && field.bytes().all(|b| b.is_ascii_digit());
            digits.then(|| field.parse::<i64>().ok()).flatten()
        })
        .collect::<Option<Vec<_>>>()?;
    if fields.len() > 4 {
        return None;
    }
    // Frames, seconds, minutes, hours. Each but the leading one is bounded by
    // the unit above it.
    let limits = [i64::from(nominal(rate)), 60, 60];
    let mut units = [0; 4];
    for (place, &value) in fields.iter().rev().enumerate() {
        let leading = place + 1 == fields.len();
        if !leading && value >= limits[place] {
            return None;
        }
        units[place] = value;
    }
    let [frames, seconds, minutes, hours] = units;
    let seconds = hours
        .checked_mul(60)?
        .checked_add(minutes)?
        .checked_mul(60)?
        .checked_add(seconds)?;
    let frames = seconds
        .checked_mul(i64::from(nominal(rate)))?
        .checked_add(frames)?;
    Rational::new(frames.checked_mul(i64::from(rate.den()))?, rate.num()).ok()
}

/// How long something is, for a person to read and change: as a timecode, or in
/// seconds if that is no whole number of frames.
pub(crate) fn length(time: Rational, rate: EditRate) -> String {
    let shown = format(time, rate);
    match parse(&shown, rate) == Some(time) {
        true => shown,
        false => format!("{:.4} s", snap::seconds(time)),
    }
}

/// What the user wrote for a length, as a timecode or in seconds. `None` if it
/// isn't one.
pub(crate) fn parse_length(written: &str, rate: EditRate) -> Option<Rational> {
    let seconds = written.trim().trim_end_matches(['s', 'S']).trim_end();
    parse(written, rate)
        .or_else(|| inspector::rational(seconds))
        .filter(|&length| length >= Rational::ZERO)
}

/// The whole frames a second of timecode counts.
pub(crate) fn nominal(rate: EditRate) -> u32 {
    let (num, den) = (u64::from(rate.num()), u64::from(rate.den()));
    u32::try_from((num + den / 2) / den)
        .unwrap_or(u32::MAX)
        .max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(num: i64, den: u32) -> Rational {
        Rational::new(num, den).unwrap()
    }

    fn fps(num: u32, den: u32) -> EditRate {
        EditRate::new(num, den).unwrap()
    }

    #[test]
    fn a_length_is_a_timecode_or_in_seconds_if_it_is_no_whole_number_of_frames() {
        for (time, rate, written) in [
            (r(1, 4), fps(24, 1), "00:00:00:06"),
            (r(1, 5), fps(24, 1), "0.2000 s"),
            (r(1001, 30000), fps(30000, 1001), "00:00:00:01"),
        ] {
            assert_eq!(length(time, rate), written);
            assert_eq!(parse_length(written, rate), Some(time));
        }
        assert_eq!(parse_length(" 1.5 ", fps(24, 1)), Some(r(3, 2)));
        assert_eq!(parse_length("1/3 s", fps(24, 1)), Some(r(1, 3)));
        for wrong in ["", "s", "-1 s", "long"] {
            assert_eq!(parse_length(wrong, fps(24, 1)), None, "{wrong}");
        }
    }

    #[test]
    fn a_time_is_written_as_the_frame_showing_then() {
        assert_eq!(format(r(0, 1), fps(24, 1)), "00:00:00:00");
        assert_eq!(format(r(1, 2), fps(24, 1)), "00:00:00:12");
        assert_eq!(format(r(1, 48), fps(24, 1)), "00:00:00:00");
        assert_eq!(format(r(3661, 1), fps(24, 1)), "01:01:01:00");
    }

    #[test]
    fn a_fractional_rate_counts_frames_at_its_nearest_whole_rate() {
        let ntsc = fps(30000, 1001);
        assert_eq!(format(r(1001, 1000), ntsc), "00:00:01:00");
        assert_eq!(parse("00:00:01:00", ntsc), Some(r(1001, 1000)));
    }

    #[test]
    fn a_timecode_names_an_exact_time_with_its_leading_fields_left_out() {
        let rate = fps(24, 1);
        assert_eq!(parse("12", rate), Some(r(1, 2)));
        assert_eq!(parse("2:12", rate), Some(r(5, 2)));
        assert_eq!(parse(" 01:00:00 ", rate), Some(r(60, 1)));
        assert_eq!(parse("01:00:00:00", rate), Some(r(3600, 1)));
        // The leading field may run past its unit.
        assert_eq!(parse("48", rate), Some(r(2, 1)));
    }

    #[test]
    fn what_is_not_a_timecode_is_refused() {
        let rate = fps(24, 1);
        for written in [
            "",
            "1:",
            "a",
            "-1",
            "1:24",
            "1:60:00",
            "1:00:00:00:00",
            "1.5",
        ] {
            assert_eq!(parse(written, rate), None, "{written:?}");
        }
    }
}
