//! The Gain Node.

use std::collections::BTreeMap;

use studio_core::{
    ExecCtx, ExecError, Executor, Millionths, NodeTypeDescriptor, ParamRange, ParamUnit,
    ParamValue, Rational, SoundLengths, Values,
};

use super::{AUDIO, Input, change_level, one_to_one, same_length};

/// Changes the level of the sound on its `audio` input by `gain` decibels. What
/// that brings over full scale is kept.
pub const GAIN: &str = "gain";

/// How far it goes either way, in decibels. That far down nobody hears it.
pub(super) const FURTHEST: i32 = 60;

pub(super) fn descriptor() -> NodeTypeDescriptor {
    let range = ParamRange::whole(ParamUnit::Decibels, -FURTHEST, FURTHEST);
    one_to_one(GAIN, [(GAIN, ParamValue::Number(Millionths::ZERO), range)])
}

pub(super) struct Gain;

impl Executor for Gain {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let input = Input::of(inputs, AUDIO)?;
        let Some(ParamValue::Number(gain)) = ctx.param(GAIN) else {
            return Err(ExecError::failed("Gain has no gain"));
        };
        let factor = factor(gain.value());
        change_level(ctx, &input, |_| factor)
    }

    fn sound_length(
        &self,
        _: &BTreeMap<String, ParamValue>,
        sounds: &SoundLengths,
    ) -> Result<Option<Rational>, String> {
        Ok(same_length(sounds))
    }
}

/// What a sample is multiplied by to change its level by `decibels`.
pub(super) fn factor(decibels: f64) -> f32 {
    10_f64.powf(decibels / 20.0) as f32
}
