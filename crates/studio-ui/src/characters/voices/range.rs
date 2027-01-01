//! Which part of a recording a Voice goes by.

use egui::Ui;
use studio_core::{Rational, TimeRange};

use crate::drafts::{Drafts, Entry};
use crate::inspector;
use crate::words::{part, seconds, sentence};

/// What is gone by of a recording of `duration` seconds.
pub(super) fn in_words(range: Option<TimeRange>, duration: Rational) -> String {
    match range {
        None => format!("All of it, {} s", seconds(duration)),
        Some(range) => sentence(&part(range)).trim_end_matches('.').to_owned(),
    }
}

/// An end of a part, which has a box of its own.
#[derive(Debug, Clone, Copy)]
enum End {
    From,
    To,
}

impl End {
    fn name(self) -> &'static str {
        match self {
            End::From => "From",
            End::To => "To",
        }
    }

    fn of(self, range: TimeRange) -> Rational {
        match self {
            End::From => range.start,
            End::To => range.end,
        }
    }

    /// The times this end of `range` may have, in a recording of `duration`
    /// seconds.
    fn limits(self, range: TimeRange, duration: Rational) -> [Rational; 2] {
        match self {
            End::From => [Rational::ZERO, range.end],
            End::To => [range.start, duration],
        }
    }

    /// `range` with this end at `time`.
    fn put(self, range: TimeRange, time: Rational) -> TimeRange {
        match self {
            End::From => TimeRange {
                start: time,
                ..range
            },
            End::To => TimeRange { end: time, ..range },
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
        for (ui, end) in columns.iter_mut().zip([End::From, End::To]) {
            let name = end.name();
            ui.label(format!("{name} (seconds)"));
            let id = ui.make_persistent_id(("range", name));
            let label = format!("{name}, in seconds");
            let shown = seconds(end.of(now));
            if let Some(typed) = drafts.text_box(ui, id, &label, &shown, Entry::Value) {
                out = Some(moved(now, end, duration, &typed));
            }
        }
    });
    out
}

/// `now` with `end` where `typed` has it.
fn moved(
    now: TimeRange,
    end: End,
    duration: Rational,
    typed: &str,
) -> Result<Option<TimeRange>, String> {
    let wrong = || {
        let [least, most] = end.limits(now, duration).map(seconds);
        let name = end.name();
        format!("{name}: “{typed}” is not a time between {least} s and {most} s.")
    };
    let number = typed.trim().trim_end_matches(['s', 'S']).trim_end();
    let time = inspector::rational(number).ok_or_else(wrong)?;
    // A recording rarely ends on a whole millisecond, and its end is meant by what
    // is shown for it.
    let time = match seconds(time) == seconds(duration) {
        true => duration,
        false => time,
    };
    let part = end.put(now, time);
    let is_within = part.start >= Rational::ZERO && part.end <= duration;
    // What reads as nothing is hardly more.
    let is_nothing = part.start >= part.end || seconds(part.start) == seconds(part.end);
    if !is_within || is_nothing {
        return Err(wrong());
    }
    let is_all = part.start == Rational::ZERO && part.end == duration;
    Ok((!is_all).then_some(part))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn millis(millis: i64) -> Rational {
        Rational::new(millis, 1000).unwrap()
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
        let to_the_end = TimeRange {
            end: duration,
            ..part
        };

        assert_eq!(
            moved(all, End::From, duration, "1.5 s"),
            Ok(Some(to_the_end))
        );
        assert_eq!(moved(part, End::To, duration, "6"), Ok(Some(to_the_end)));
        assert_eq!(moved(to_the_end, End::From, duration, "0"), Ok(None));
        for (now, end, typed) in [
            (part, End::From, "4"),
            (part, End::From, "-1"),
            (part, End::From, "soon"),
            (part, End::To, "1.5"),
            (part, End::To, "7"),
            (all, End::From, "6"),
        ] {
            let why = moved(now, end, duration, typed).unwrap_err();
            assert!(why.contains("is not a time between"), "{why}");
        }
    }
}
