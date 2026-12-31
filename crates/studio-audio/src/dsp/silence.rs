//! The Silence Trim Node.

use studio_core::{
    ExecCtx, ExecError, Executor, Millionths, NodeTypeDescriptor, ParamRange, ParamUnit,
    ParamValue, Rational, Values,
};

use super::gain::factor;
use super::{AUDIO, Input, length, listen, one_to_one, unreadable};

/// Cuts the silence before and after what is heard on its `audio` input, all
/// but a `margin` of so many seconds. What never gets over `threshold` decibels
/// of full scale is silence. Pauses inside stay.
pub const SILENCE_TRIM: &str = "silence_trim";

const THRESHOLD: &str = "threshold";
const MARGIN: &str = "margin";

/// Below what a quiet room is recorded at, in decibels.
const DEFAULT: i32 = -50;
const QUIETEST: i32 = -100;
/// The longest margin, in seconds.
const LONGEST: i32 = 10;

pub(super) fn descriptor() -> NodeTypeDescriptor {
    let threshold = Millionths::from_millionths(i64::from(DEFAULT) * Millionths::ONE.millionths());
    let threshold = ParamValue::Number(threshold.unwrap_or(Millionths::ZERO));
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
        let mut heard = Heard::over(factor(threshold.value()));
        listen(ctx, &input, |block| {
            heard.hear(block, channels);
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
    /// How far from 0 a sample may be and still be silence.
    level: f32,
    /// The first sample that is heard, and the one after the last.
    span: Option<(u64, u64)>,
    /// How many were listened to so far.
    total: u64,
}

impl Heard {
    fn over(level: f32) -> Heard {
        Heard {
            level,
            span: None,
            total: 0,
        }
    }

    fn hear(&mut self, block: &[f32], channels: usize) {
        for sample in block.chunks_exact(channels) {
            if sample.iter().any(|channel| channel.abs() > self.level) {
                let from = self.span.map_or(self.total, |(from, _)| from);
                self.span = Some((from, self.total + 1));
            }
            self.total += 1;
        }
    }

    /// From where to where it is kept with `margin` samples on either side, as
    /// far as there are that many. `None` if nothing is heard.
    fn kept(&self, margin: u64) -> Option<(u64, u64)> {
        let (from, to) = self.span?;
        Some((from.saturating_sub(margin), (to + margin).min(self.total)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(samples: &[f32], channels: usize, margin: u64) -> Option<(u64, u64)> {
        let mut heard = Heard::over(0.1);
        for block in samples.chunks(2 * channels) {
            heard.hear(block, channels);
        }
        heard.kept(margin)
    }

    #[test]
    fn what_is_heard_is_kept_with_the_pauses_in_it_and_a_margin() {
        let samples = [0.0, 0.05, 0.1, -0.5, 0.0, 0.0, 0.2, -0.1, 0.0];

        assert_eq!(kept(&samples, 1, 0), Some((3, 7)));
        assert_eq!(kept(&samples, 1, 2), Some((1, 9)));
        assert_eq!(kept(&samples, 1, 100), Some((0, 9)), "no more than it is");
    }

    #[test]
    fn it_is_heard_on_either_side() {
        let samples = [0.0, 0.0, 0.0, 0.3, 0.0, 0.0, 0.3, 0.0, 0.0, 0.0];

        assert_eq!(kept(&samples, 2, 0), Some((1, 4)));
    }

    #[test]
    fn nothing_is_kept_of_silence() {
        assert_eq!(kept(&[0.1, -0.1, 0.0], 1, 5), None);
        assert_eq!(kept(&[], 1, 5), None);
    }
}
