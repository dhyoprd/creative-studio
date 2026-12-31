//! How well a Cue fits the Shots it is anchored to, in words. The engine says
//! by how much; what is worth a mark is decided here. Nothing offers to retime.

use studio_core::{Clip, CueFit, CueId, EditRate, FitOfCue, Owner, Project, Rational};

use crate::snap;

/// How many seconds sooner than its Shots a Cue may end before it is marked: Narration
/// that stops a moment early is as it should be.
const EARLY: i64 = 1;
/// Lengths under this many seconds are given in frames.
const SHORT: f64 = 0.1;

/// What there is to say of a Cue's fit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Mark {
    /// It ends too late or too soon, which the user should look at.
    Misfit(String),
    /// It ends well, but not all of its Take is heard. That may be a trim the
    /// user made, or a longer Take selected since.
    CutOff(String),
}

impl Mark {
    pub(crate) fn text(&self) -> &str {
        match self {
            Mark::Misfit(text) | Mark::CutOff(text) => text,
        }
    }
}

/// The fit of `cue`, if the engine has said it.
pub(crate) fn of(fits: &[FitOfCue], cue: CueId) -> Option<CueFit> {
    let found = fits.iter().find(|of| of.cue == cue);
    found.map(|of| of.fit)
}

/// What to say of `clip`, if it is the one that a Cue's fit goes by.
pub(crate) fn of_clip(project: &Project, fits: &[FitOfCue], clip: &Clip) -> Option<Mark> {
    let Owner::Cue(cue) = clip.source.take()?.owner else {
        return None;
    };
    let fit = of(fits, cue)?;
    let is_of_it = matches!(fit, CueFit::Known { clip: last, .. } if last == clip.id);
    is_of_it.then(|| mark(fit, project.edit_rate))?
}

/// What to say of `fit` at `rate`, if anything.
pub(crate) fn mark(fit: CueFit, rate: EditRate) -> Option<Mark> {
    let CueFit::Known {
        late_by, unheard, ..
    } = fit
    else {
        return None;
    };
    let frame = Rational::new(i64::from(rate.den()), rate.num()).ok()?;
    if late_by >= frame {
        let by = length(late_by, rate);
        Some(Mark::Misfit(format!("Too long by {by}")))
    } else if unheard >= frame {
        // Played out it would end later, so it is never too short.
        let last = length(unheard, rate);
        Some(Mark::CutOff(format!("Last {last} not heard")))
    } else {
        let early_by = Rational::ZERO.checked_sub(late_by)?;
        let by = length(early_by, rate);
        (early_by >= Rational::whole(EARLY)).then(|| Mark::Misfit(format!("Too short by {by}")))
    }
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

    fn said(late_by: (i64, u32), unheard: (i64, u32)) -> Option<Mark> {
        let time = |(num, den)| Rational::new(num, den).unwrap();
        let fit = CueFit::Known {
            clip: ClipId(2),
            shot_clip: ClipId(1),
            late_by: time(late_by),
            unheard: time(unheard),
        };
        mark(fit, rate())
    }

    fn misfit(text: &str) -> Option<Mark> {
        Some(Mark::Misfit(text.to_owned()))
    }

    #[test]
    fn a_cue_is_too_long_from_a_frame_and_too_short_from_a_second() {
        let none = (0, 1);
        assert_eq!(said((2, 1), none), misfit("Too long by 2.0 s"));
        assert_eq!(said((1, 24), none), misfit("Too long by 1 frame"));
        assert_eq!(said((2, 24), none), misfit("Too long by 2 frames"));
        assert_eq!(said((1, 25), none), None, "less than a frame");
        assert_eq!(said(none, none), None);
        assert_eq!(said((-23, 24), none), None);
        assert_eq!(said((-1, 1), none), misfit("Too short by 1.0 s"));
    }

    #[test]
    fn a_cue_that_is_cut_off_is_never_too_short() {
        let cut_off = Some(Mark::CutOff("Last 2.0 s not heard".to_owned()));
        assert_eq!(said((0, 1), (2, 1)), cut_off);
        assert_eq!(said((-3, 1), (2, 1)), cut_off);
        assert_eq!(said((1, 1), (2, 1)), misfit("Too long by 1.0 s"));
    }

    #[test]
    fn a_fit_that_is_not_known_has_no_mark() {
        let lacks = CueLacks::AnchoredShots;
        assert_eq!(mark(CueFit::Unknown { lacks }, rate()), None);
    }
}
