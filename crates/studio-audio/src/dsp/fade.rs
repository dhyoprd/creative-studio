//! The Fade Node.

use std::collections::BTreeMap;

use studio_core::{
    ExecCtx, ExecError, Executor, NodeTypeDescriptor, ParamRange, ParamUnit, ParamValue, Rational,
    SoundLengths, Values,
};

use super::{HOUR, Input, input_samples, length, one_to_one, seconds, unreadable};

/// Fades the sound on its `audio` input in from silence over `fade_in` seconds,
/// and out to silence over its last `fade_out`. Both rise and fall evenly, and
/// where they overlap both count.
pub const FADE: &str = "fade";

const FADE_IN: &str = "fade_in";
const FADE_OUT: &str = "fade_out";

pub(super) fn descriptor() -> NodeTypeDescriptor {
    let none = ParamValue::Rational(Rational::ZERO);
    let range = ParamRange::whole(ParamUnit::Seconds, 0, HOUR);
    one_to_one(
        FADE,
        [
            (FADE_IN, none.clone(), range.clone()),
            (FADE_OUT, none, range),
        ],
    )
}

pub(super) struct Fade;

impl Executor for Fade {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let input = Input::of(inputs)?;
        let curve = Curve {
            rises: length(&ctx.node.params, FADE_IN),
            falls: length(&ctx.node.params, FADE_OUT),
            ends: input.samples,
        };
        let channels = input.format.layout.channels();
        let mut sound = ctx.open_sound(input.media, input.format)?;
        let mut at = 0;
        let made = ctx.make_sound(input.format, |block| {
            let count = sound.read(block).map_err(unreadable)?;
            for sample in block[..count * channels].chunks_exact_mut(channels) {
                let level = curve.level(at);
                sample.iter_mut().for_each(|channel| *channel *= level);
                at += 1;
            }
            Ok(count)
        })?;
        Ok(Input::output(made))
    }

    fn sound_length(
        &self,
        _: &BTreeMap<String, ParamValue>,
        sounds: &SoundLengths,
    ) -> Result<Option<Rational>, String> {
        Ok(input_samples(sounds).and_then(seconds))
    }
}

/// How loud a faded sound is over time, in samples.
struct Curve {
    /// How long it takes from silence to full.
    rises: u64,
    /// How long it takes back to silence, which is where it `ends`.
    falls: u64,
    ends: u64,
}

impl Curve {
    /// What the sample `at` is multiplied by.
    fn level(&self, at: u64) -> f32 {
        let part = |of: u64, whole: u64| match whole {
            0 => 1.0,
            whole => (of as f64 / whole as f64).min(1.0),
        };
        let rising = part(at, self.rises);
        let falling = part(self.ends.saturating_sub(at), self.falls);
        (rising * falling) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(curve: &Curve) -> Vec<f32> {
        (0..curve.ends).map(|at| curve.level(at)).collect()
    }

    #[test]
    fn it_rises_and_falls_evenly_from_and_to_silence() {
        let curve = Curve {
            rises: 4,
            falls: 2,
            ends: 8,
        };

        assert_eq!(levels(&curve), [0.0, 0.25, 0.5, 0.75, 1.0, 1.0, 1.0, 0.5]);
    }

    #[test]
    fn without_fades_nothing_changes() {
        let curve = Curve {
            rises: 0,
            falls: 0,
            ends: 3,
        };

        assert_eq!(levels(&curve), [1.0; 3]);
    }

    #[test]
    fn fades_longer_than_the_sound_never_reach_full_and_both_count() {
        let curve = Curve {
            rises: 8,
            falls: 4,
            ends: 4,
        };

        assert_eq!(levels(&curve), [0.0, 0.09375, 0.125, 0.09375]);
    }
}
