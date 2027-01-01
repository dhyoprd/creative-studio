//! Which part of a recording a Voice goes by, in seconds: a sound has no Frames
//! to count.

use egui::Ui;
use studio_core::{Rational, TimeRange};

use crate::drafts::{Drafts, Entry};
use crate::inspector;
use crate::snap;

/// `time` as people write seconds, to the millisecond.
pub(super) fn written(time: Rational) -> String {
    let seconds = format!("{:.3}", snap::seconds(time));
    seconds
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

/// What is gone by of a recording of `duration` seconds.
pub(super) fn in_words(range: Option<TimeRange>, duration: Rational) -> String {
    match range {
        None => format!("All of it, {} s", written(duration)),
        Some(TimeRange { start, end }) => {
            format!("From {} s to {} s", written(start), written(end))
        }
    }
}

/// The boxes for where the part starts and ends. Returns the part that one of them
/// makes, which is `None` for all of it, or why it can't be.
pub(super) fn boxes(
    ui: &mut Ui,
    drafts: &mut Drafts,
    range: Option<TimeRange>,
    duration: Rational,
) -> Option<Result<Option<TimeRange>, String>> {
    let now = range.unwrap_or(TimeRange {
        start: Rational::ZERO,
        end: duration,
    });
    let mut out = None;
    ui.columns(2, |columns| {
        for (ui, is_start) in columns.iter_mut().zip([true, false]) {
            let (name, shown) = match is_start {
                true => ("From", now.start),
                false => ("To", now.end),
            };
            ui.label(format!("{name} (seconds)"));
            let id = ui.make_persistent_id(("range", name));
            let label = format!("{name}, in seconds");
            let typed = drafts.text_box(ui, id, &label, &written(shown), Entry::Value);
            if let Some(typed) = typed {
                out = Some(put(now, is_start, duration, &typed));
            }
        }
    });
    out
}

/// `now` with its start, or else its end, where `typed` has it.
fn put(
    now: TimeRange,
    is_start: bool,
    duration: Rational,
    typed: &str,
) -> Result<Option<TimeRange>, String> {
    let (name, least, most) = match is_start {
        true => ("From", Rational::ZERO, now.end),
        false => ("To", now.start, duration),
    };
    let number = typed.trim().trim_end_matches(['s', 'S']).trim_end();
    let wrong = || {
        let (least, most) = (written(least), written(most));
        format!("{name}: “{typed}” is not a time between {least} s and {most} s.")
    };
    let time = inspector::rational(number).ok_or_else(wrong)?;
    // The end is rarely a whole millisecond, and is meant by what is shown for it.
    let time = match !is_start && written(time) == written(duration) {
        true => duration,
        false => time,
    };
    let (start, end) = match is_start {
        true => (time, now.end),
        false => (now.start, time),
    };
    if start < Rational::ZERO || end > duration || start >= end {
        return Err(wrong());
    }
    let is_all = start == Rational::ZERO && end == duration;
    Ok((!is_all).then_some(TimeRange { start, end }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn millis(millis: i64) -> Rational {
        Rational::new(millis, 1000).unwrap()
    }

    #[test]
    fn a_time_is_written_without_what_says_nothing() {
        for (time, said) in [(0, "0"), (6000, "6"), (1500, "1.5"), (12, "0.012")] {
            assert_eq!(written(millis(time)), said);
        }
    }

    #[test]
    fn a_part_is_put_where_it_can_be() {
        // Six seconds and a sample, at 48 kHz.
        let duration = Rational::new(288_001, 48_000).unwrap();
        let all = TimeRange {
            start: Rational::ZERO,
            end: duration,
        };
        let part = TimeRange {
            start: millis(1500),
            end: millis(4000),
        };

        assert_eq!(
            put(all, true, duration, "1.5 s"),
            Ok(Some(TimeRange {
                start: millis(1500),
                ..all
            }))
        );
        assert_eq!(
            put(part, false, duration, "6"),
            Ok(Some(TimeRange {
                end: duration,
                ..part
            }))
        );
        let to_the_end = TimeRange {
            end: duration,
            ..part
        };
        assert_eq!(put(to_the_end, true, duration, "0"), Ok(None));
        for (is_start, typed) in [
            (true, "4"),
            (true, "-1"),
            (true, "soon"),
            (false, "1.5"),
            (false, "7"),
        ] {
            let why = put(part, is_start, duration, typed).unwrap_err();
            assert!(why.contains("is not a time between"), "{why}");
        }
    }
}
