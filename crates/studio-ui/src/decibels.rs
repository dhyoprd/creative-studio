//! Levels as a person reads and writes them: in decibels, and a pan as a side.

use studio_core::{Gain, Pan};

/// `gain` as in `-3.5 dB`.
pub(crate) fn gain(gain: Gain) -> String {
    format!("{} dB", f64::from(i32::from(gain)) / 100.0)
}

/// The gain nearest `decibels`, within what a gain can be.
pub(crate) fn nearest(decibels: f64) -> Gain {
    let hundredths = (decibels * 100.0).round() as i32;
    let limits = (i32::from(Gain::LOWEST), i32::from(Gain::HIGHEST));
    Gain::new(hundredths.clamp(limits.0, limits.1)).unwrap_or_default()
}

/// What the user wrote for a gain, or why it isn't one.
pub(crate) fn parse_gain(written: &str) -> Result<Gain, String> {
    let text = written.trim().trim_end_matches(['d', 'D', 'b', 'B']).trim();
    let number: Option<f64> = text.parse().ok().filter(|number: &f64| number.is_finite());
    number
        .and_then(|decibels| Gain::new((decibels * 100.0).round() as i32).ok())
        .ok_or_else(|| {
            format!(
                "“{}” is not a gain: write it like -3.5, from {} to {}.",
                written.trim(),
                gain(Gain::LOWEST),
                gain(Gain::HIGHEST)
            )
        })
}

/// `pan` as `C` for the centre, or as in `L30` and `R30`.
pub(crate) fn pan(pan: Pan) -> String {
    match i32::from(pan) {
        0 => "C".to_owned(),
        left @ ..0 => format!("L{}", -left),
        right => format!("R{right}"),
    }
}

/// What the user wrote for a pan, or why it isn't one.
pub(crate) fn parse_pan(written: &str) -> Result<Pan, String> {
    let text = written.trim().to_uppercase();
    let percent = if text == "C" {
        Some(0)
    } else if let Some(left) = text.strip_prefix('L') {
        left.trim()
            .parse()
            .ok()
            .map(|percent: u8| -i32::from(percent))
    } else if let Some(right) = text.strip_prefix('R') {
        right
            .trim()
            .parse()
            .ok()
            .map(|percent: u8| i32::from(percent))
    } else {
        text.parse().ok()
    };
    percent
        .and_then(|percent| Pan::new(percent).ok())
        .ok_or_else(|| {
            format!(
                "“{}” is not a pan: write C for the centre, or L30 or R30, up to 100.",
                written.trim()
            )
        })
}

/// The level that a sample as high as `peak` is, where full scale is 1. `None`
/// for silence.
pub(crate) fn of_peak(peak: f32) -> Option<f32> {
    (peak > 0.0).then(|| 20.0 * peak.log10())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gain_is_read_as_it_is_written() {
        for (hundredths, written) in [(0, "0 dB"), (-350, "-3.5 dB"), (2400, "24 dB")] {
            let of = Gain::new(hundredths).unwrap();
            assert_eq!(gain(of), written);
            assert_eq!(parse_gain(written), Ok(of));
        }
        assert_eq!(
            parse_gain(" -3.5 "),
            Gain::new(-350).map_err(|_| String::new())
        );
        for wrong in ["", "loud", "25", "-60.01", "NaN", "inf"] {
            assert!(parse_gain(wrong).is_err(), "{wrong}");
        }
        assert_eq!(nearest(99.0), Gain::HIGHEST);
        assert_eq!(nearest(-1.234), Gain::new(-123).unwrap());
    }

    #[test]
    fn a_pan_is_read_as_it_is_written() {
        for (percent, written) in [(0, "C"), (-30, "L30"), (100, "R100")] {
            let of = Pan::new(percent).unwrap();
            assert_eq!(pan(of), written);
            assert_eq!(parse_pan(written), Ok(of));
        }
        assert_eq!(parse_pan("l 5"), Pan::new(-5).map_err(|_| String::new()));
        assert_eq!(parse_pan("-5"), Pan::new(-5).map_err(|_| String::new()));
        for wrong in ["", "left", "R101", "L-3"] {
            assert!(parse_pan(wrong).is_err(), "{wrong}");
        }
    }
}
