//! The Gain Node.

use std::collections::BTreeMap;

use studio_core::{
    ExecCtx, ExecError, Executor, Millionths, NodeTypeDescriptor, ParamRange, ParamUnit,
    ParamValue, Rational, SoundLengths, Values,
};

use super::{Input, input_samples, one_to_one, seconds, unreadable};

/// Changes the level of the sound on its `audio` input by `gain` decibels. What
/// that brings over full scale is kept.
pub const GAIN: &str = "gain";

/// How far it goes either way, in decibels. That far down nobody hears it.
const FURTHEST: i32 = 60;

pub(super) fn descriptor() -> NodeTypeDescriptor {
    let range = ParamRange::whole(ParamUnit::Decibels, -FURTHEST, FURTHEST);
    one_to_one(GAIN, [(GAIN, ParamValue::Number(Millionths::ZERO), range)])
}

pub(super) struct Gain;

impl Executor for Gain {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let input = Input::of(inputs)?;
        let Some(ParamValue::Number(gain)) = ctx.param(GAIN) else {
            return Err(ExecError::failed("Gain has no gain"));
        };
        let factor = factor(gain.value());
        let mut sound = ctx.open_sound(input.media, input.format)?;
        let made = ctx.make_sound(input.format, |block| {
            let count = sound.read(block).map_err(unreadable)?;
            block.iter_mut().for_each(|sample| *sample *= factor);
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

/// What a sample is multiplied by to change its level by `decibels`.
fn factor(decibels: f64) -> f32 {
    10_f64.powf(decibels / 20.0) as f32
}
