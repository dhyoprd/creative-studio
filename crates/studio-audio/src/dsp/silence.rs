//! The Silence Trim Node.

use studio_core::{
    ExecCtx, ExecError, Executor, Millionths, NodeTypeDescriptor, ParamRange, ParamUnit,
    ParamValue, Rational, Values,
};

use super::gain::factor;
use super::{AUDIO, Input, RATE, length, listen, one_to_one, unreadable};

/// Cuts the silence before and after what is heard on its `audio` input, all
/// but a `margin` of so many seconds. Silence is what carries no more energy
/// than a steady level of `threshold` decibels of full scale does, by the
/// hundredth of a second. Pauses inside stay.
pub const SILENCE_TRIM: &str = "silence_trim";

const THRESHOLD: &str = "threshold";
const MARGIN: &str = "margin";

/// Below what a quiet room is recorded at, in decibels.
const DEFAULT: i32 = -50;
const QUIETEST: i32 = -100;
/// The longest margin, in seconds.
const LONGEST: i32 = 10;
/// How much is listened to at a time, in samples: long enough that one click
/// is not a sound.
const WINDOW: u64 = RATE as u64 / 100;

pub(super) fn descriptor() -> NodeTypeDescriptor {
    let threshold = ParamValue::Number(Millionths::whole(DEFAULT));
    let margin = Rational::new(1, 10).unwrap_or(Rational::ZERO);
    one_to_one(
        SILENCE_TRIM,
        [
            (
                THRESHOLD,
                threshold,
                ParamRange::whole(ParamUnit::Decibels, QUIETEST, 0),
            ),
            (
                MARGIN,
                ParamValue::Rational(margin),
                ParamRange::whole(ParamUnit::Seconds, 0, LONGEST),
            ),
        ],
    )
}

pub(super) struct SilenceTrim;

/// How long the result is depends on what is heard, so compile doesn't know.
impl Executor for SilenceTrim {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let input = Input::of(inputs, AUDIO)?;
        let Some(ParamValue::Number(threshold)) = ctx.param(THRESHOLD) else {
            return Err(ExecError::failed("Silence Trim has no threshold"));
        };
        let channels = input.format.layout.channels();
        let mut heard = Heard::over(factor(threshold.value()), channels);
        listen(ctx, &input, |block| {
            heard.hear(block);
            Ok(())
        })?;
        let margin = length(&ctx.node.params, MARGIN);
        let Some((from, to)) = heard.kept(margin) else {
            let threshold = threshold.value();
            return Err(ExecError::failed(format!(
                "the sound is all silence: nothing in it is over {threshold} dB"
            )));
        };
        let mut sound = ctx.open_sound(input.media, input.format)?;
        sound.seek(from).map_err(unreadable)?;
        let mut left = to - from;
        let made = ctx.make_sound(input.format, |block| {
            let room = ((block.len() / channels) as u64).min(left) as usize;
            let count = sound.read(&mut block[..room * channels]);
            let count = count.map_err(unreadable)?;
            left -= count as u64;
            Ok(count)
        })?;
        Ok(Input::output(made))
    }
}

/// Where something is heard, in samples.
struct Heard {
    /// The energy a sample of silence has at most, over a window.
    most: f64,
    /// The energy of each channel in the window so far, and how many samples
    /// that is.
    window: Vec<f64>,
    in_window: u64,
    /// Where the first window starts that is heard, and where the last ends.
    span: Option<(u64, u64)>,
    /// How many were listened to so far.
    total: u64,
}

impl Heard {
    fn over(level: f32, channels: usize) -> Heard {
        Heard {
            most: f64::from(level).powi(2),
            window: vec![0.0; channels],
            in_window: 0,
            span: None,
            total: 0,
        }
    }

    fn hear(&mut self, block: &[f32]) {
        for sample in block.chunks_exact(self.window.len()) {
            for (energy, channel) in self.window.iter_mut().zip(sample) {
                *energy += f64::from(*channel).powi(2);
            }
            self.total += 1;
            self.in_window += 1;
            if self.in_window == WINDOW {
                self.end_window();
            }
        }
    }

    fn end_window(&mut self) {
        let most = self.most * self.in_window as f64;
        if self.window.iter().any(|&energy| energy > most) {
            let start = self.total - self.in_window;
            let from = self.span.map_or(start, |(from, _)| from);
            self.span = Some((from, self.total));
        }
        self.window.fill(0.0);
        self.in_window = 0;
    }

    /// From where to where it is kept with `margin` samples on either side, as
    /// far as there are that many. `None` if nothing is heard.
    fn kept(mut self, margin: u64) -> Option<(u64, u64)> {
        self.end_window();
        let (from, to) = self.span?;
        Some((from.saturating_sub(margin), (to + margin).min(self.total)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is kept of windows that are each this loud throughout, over a
    /// threshold of 0.1.
    fn kept(windows: &[f32], margin: u64) -> Option<(u64, u64)> {
        let mut heard = Heard::over(0.1, 1);
        for &level in windows {
            // Not in step with the blocks it comes in.
            let (first, rest) = (vec![level; 100], vec![-level; WINDOW as usize - 100]);
            heard.hear(&first);
            heard.hear(&rest);
        }
        heard.kept(margin)
    }

    #[test]
    fn what_is_heard_is_kept_with_the_pauses_in_it_and_a_margin() {
        let windows = [0.0, 0.09, 0.5, 0.0, 0.0, 0.2, 0.0];
        let at = |windows: u64| windows * WINDOW;

        assert_eq!(kept(&windows, 0), Some((at(2), at(6))));
        assert_eq!(kept(&windows, 7), Some((at(2) - 7, at(6) + 7)));
        let all = Some((0, at(7)));
        assert_eq!(kept(&windows, 48_000), all, "no more than there is");
    }

    #[test]
    fn a_click_is_not_a_sound_and_a_short_end_may_be() {
        let mut heard = Heard::over(0.1, 1);
        heard.hear(&[0.9]);
        heard.hear(&vec![0.0; WINDOW as usize * 2 - 1]);
        heard.hear(&[0.2; 5]);

        assert_eq!(heard.kept(0), Some((WINDOW * 2, WINDOW * 2 + 5)));
    }

    #[test]
    fn it_is_heard_on_either_side() {
        let mut heard = Heard::over(0.1, 2);
        heard.hear(&vec![0.0; WINDOW as usize * 2]);
        heard.hear(&[0.0, 0.3].repeat(WINDOW as usize));

        assert_eq!(heard.kept(0), Some((WINDOW, WINDOW * 2)));
    }

    #[test]
    fn nothing_is_kept_of_silence() {
        assert_eq!(kept(&[0.09, 0.0], 5), None);
        assert_eq!(kept(&[], 5), None);
    }
}
