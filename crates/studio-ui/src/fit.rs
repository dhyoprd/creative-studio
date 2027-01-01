//! How well a Cue fits the Shots it is anchored to, in words. The engine says
//! by how much; what is worth a mark is decided here. Nothing offers to retime.

use egui::{Color32, Visuals};
use studio_core::{Clip, CueFit, CueId, EditRate, FitOfCue, Rational};

use crate::{legible, snap};

/// How many seconds sooner than its Shots a Cue may end before it is marked: Narration
/// that stops a moment early is as it should be.
const EARLY: i64 = 1;
/// Lengths under this many seconds are given in frames.
const SHORT: f64 = 0.1;

/// What there is to say of a Cue's fit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Said {
    /// That it ends too late or too soon, which is the mark on it.
    pub(crate) misfit: Option<String>,
    /// How much of the end of its Take the Clip leaves out: the user trimmed it,
    /// or selected a longer Take since. It is no fault, and is only noted.
    pub(crate) cut_off: Option<String>,
}

/// The colour of a misfit, on a selected row or Clip or on another.
pub(crate) fn colour(visuals: &Visuals, is_selected: bool) -> Color32 {
    match is_selected {
        // A warning can hardly be read there.
        true => visuals.selection.stroke.color,
        false => legible::warning(visuals),
    }
}

/// What to say of `cue`.
pub(crate) fn of_cue(fits: &[FitOfCue], cue: CueId, rate: EditRate) -> Said {
    let found = fits.iter().find(|of| of.cue == cue);
    found.map_or_else(Said::default, |of| said(of.fit, rate))
}

/// What to say of `clip`, if it is the one that a Cue's fit goes by.
pub(crate) fn of_clip(fits: &[FitOfCue], clip: &Clip, rate: EditRate) -> Said {
    let is_of_it =
        |of: &&FitOfCue| matches!(of.fit, CueFit::Known { clip: last, .. } if last == clip.id);
    let found = fits.iter().find(is_of_it);
    found.map_or_else(Said::default, |of| said(of.fit, rate))
}

fn said(fit: CueFit, rate: EditRate) -> Said {
    let CueFit::Known {
        late_by, unheard, ..
    } = fit
    else {
        return Said::default();
    };
    let frame = Rational::new(i64::from(rate.den()), rate.num());
    let is_a_frame = |time: Rational| frame.as_ref().is_ok_and(|&frame| time >= frame);
    let early_by = Rational::ZERO.checked_sub(late_by);
    let early_by = early_by.filter(|&by| by >= Rational::whole(EARLY));
    let misfit = if is_a_frame(late_by) {
        Some(format!("Too long by {}", length(late_by, rate)))
    } else {
        early_by.map(|by| format!("Too short by {}", length(by, rate)))
    };
    let cut_off = is_a_frame(unheard).then(|| format!("Last {} not heard", length(unheard, rate)));
    Said { misfit, cut_off }
}

fn length(time: Rational, rate: EditRate) -> String {
    let seconds = snap::seconds(time);
    if seconds >= SHORT {
        return format!("{seconds:.1} s");
    }
    match (seconds / snap::frame_length(rate)).round() {
        1.0 => "1 frame".to_owned(),
        frames => format!("{frames} frames"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_core::{ClipId, CueLacks};

    fn rate() -> EditRate {
        EditRate::new(24, 1).unwrap()
    }

    /// The misfit and what is cut off of a Cue that ends `late_by` with `unheard`
    /// left.
    fn told(late_by: (i64, u32), unheard: (i64, u32)) -> [Option<String>; 2] {
        let time = |(num, den)| Rational::new(num, den).unwrap();
        let fit = CueFit::Known {
            clip: ClipId(2),
            shot_clip: ClipId(1),
            late_by: time(late_by),
            unheard: time(unheard),
        };
        let Said { misfit, cut_off } = said(fit, rate());
        [misfit, cut_off]
    }

    fn is(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    #[test]
    fn a_cue_is_too_long_from_a_frame_and_too_short_from_a_second() {
        let misfit = |late_by| told(late_by, (0, 1))[0].clone();
        assert_eq!(misfit((2, 1)), is("Too long by 2.0 s"));
        assert_eq!(misfit((1, 24)), is("Too long by 1 frame"));
        assert_eq!(misfit((2, 24)), is("Too long by 2 frames"));
        assert_eq!(misfit((1, 25)), None, "less than a frame");
        assert_eq!(misfit((0, 1)), None);
        assert_eq!(misfit((-23, 24)), None);
        assert_eq!(misfit((-1, 1)), is("Too short by 1.0 s"));
    }

    #[test]
    fn what_is_cut_off_is_noted_beside_a_misfit_and_hides_none() {
        let cut_off = is("Last 2.0 s not heard");
        assert_eq!(told((0, 1), (2, 1)), [None, cut_off.clone()]);
        assert_eq!(told((1, 1), (2, 1)), [is("Too long by 1.0 s"), cut_off]);
        let trimmed = [is("Too short by 6.0 s"), is("Last 1 frame not heard")];
        assert_eq!(told((-6, 1), (1, 24)), trimmed);
    }

    #[test]
    fn a_fit_that_is_not_known_has_nothing_to_say() {
        let lacks = CueLacks::AnchoredShots;
        assert_eq!(said(CueFit::Unknown { lacks }, rate()), Said::default());
    }
}
