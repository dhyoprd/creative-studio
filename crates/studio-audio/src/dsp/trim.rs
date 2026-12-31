//! The Trim/Pad/Offset Node.

use std::collections::BTreeMap;

use studio_core::{
    ExecCtx, ExecError, Executor, NodeTypeDescriptor, ParamRange, ParamUnit, ParamValue, Rational,
    SoundLengths, Values,
};

use super::{AUDIO, HOUR, Input, input_samples, length, one_to_one, seconds, unreadable};

/// Keeps the sound on its `audio` input from `in_point` to `out_point`, starts
/// that `offset` seconds later, and fills up with silence to `length`.
pub const TRIM_PAD_OFFSET: &str = "trim_pad_offset";

const IN_POINT: &str = "in_point";
/// 0 is the end of the sound.
const OUT_POINT: &str = "out_point";
const OFFSET: &str = "offset";
/// The least the result lasts. It never cuts anything off.
const LENGTH: &str = "length";

/// The furthest into a sound that a point may be, in seconds.
const DAY: i32 = 24 * HOUR;

pub(super) fn descriptor() -> NodeTypeDescriptor {
    let none = || ParamValue::Rational(Rational::ZERO);
    let up_to = |max| ParamRange::whole(ParamUnit::Seconds, 0, max);
    let out_point = ParamRange {
        zero: Some("the end of the sound".to_owned()),
        ..up_to(DAY)
    };
    let length = ParamRange {
        zero: Some("no longer than what is kept".to_owned()),
        ..up_to(HOUR)
    };
    one_to_one(
        TRIM_PAD_OFFSET,
        [
            (IN_POINT, none(), up_to(DAY)),
            (OUT_POINT, none(), out_point),
            (OFFSET, none(), up_to(HOUR)),
            (LENGTH, none(), length),
        ],
    )
}

pub(super) struct Trim;

impl Executor for Trim {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let input = Input::of(inputs, AUDIO)?;
        let plan = Plan::of(&ctx.node.params);
        let kept = plan.keeps(input.samples).map_err(ExecError::failed)?;
        let total = plan.total(kept);
        let channels = input.format.layout.channels();
        let mut sound = ctx.open_sound(input.media, input.format)?;
        sound.seek(plan.from).map_err(unreadable)?;
        let mut at = 0;
        let made = ctx.make_sound(input.format, |block| {
            let room = (block.len() / channels) as u64;
            // Up to where the sound starts, where it ends, or the end.
            let ends = [plan.offset, plan.offset + kept, total];
            let Some(end) = ends.into_iter().find(|&end| end > at) else {
                return Ok(0);
            };
            let count = room.min(end - at) as usize;
            let block = &mut block[..count * channels];
            let is_sound = at >= plan.offset && at < plan.offset + kept;
            let read = if is_sound {
                sound.read(block).map_err(unreadable)?
            } else {
                0
            };
            block[read * channels..].fill(0.0);
            at += count as u64;
            Ok(count)
        })?;
        Ok(Input::output(made))
    }

    fn sound_length(
        &self,
        params: &BTreeMap<String, ParamValue>,
        sounds: &SoundLengths,
    ) -> Result<Option<Rational>, String> {
        let plan = Plan::of(params);
        let Some(given) = input_samples(sounds) else {
            // The points alone may say that nothing is kept.
            return plan.keeps(u64::MAX).map(|_| None);
        };
        let kept = plan.keeps(given)?;
        Ok(seconds(plan.total(kept)))
    }
}

/// What a Node is set to, in samples.
struct Plan {
    from: u64,
    /// `None` for the end of the sound.
    to: Option<u64>,
    offset: u64,
    length: u64,
}

impl Plan {
    fn of(params: &BTreeMap<String, ParamValue>) -> Plan {
        Plan {
            from: length(params, IN_POINT),
            to: (params.get(OUT_POINT) != Some(&ParamValue::Rational(Rational::ZERO)))
                .then(|| length(params, OUT_POINT)),
            offset: length(params, OFFSET),
            length: length(params, LENGTH),
        }
    }

    /// How much is kept of a sound that is `given` long, or why nothing is.
    fn keeps(&self, given: u64) -> Result<u64, String> {
        if self.to.is_some_and(|to| to <= self.from) {
            return Err("keeps nothing: its out point isn't after its in point".to_owned());
        }
        let end = self.to.unwrap_or(given).min(given);
        match end.checked_sub(self.from) {
            None | Some(0) => Err("keeps nothing: the sound ends before its in point".to_owned()),
            Some(kept) => Ok(kept),
        }
    }

    fn total(&self, kept: u64) -> u64 {
        (self.offset + kept).max(self.length)
    }
}
