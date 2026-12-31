//! The Mix Node.

use std::array;
use std::collections::BTreeMap;

use studio_core::{
    ExecCtx, ExecError, Executor, MediaRef, Millionths, NodeTypeDescriptor, ParamRange, ParamUnit,
    ParamValue, Place, PortDecl, PortType, Rational, SampleStream, SoundFormat, SoundLayout,
    SoundLengths, Values,
};

use super::gain::{FURTHEST, factor};
use super::{HOUR, Input, RATE, node_type, samples, samples_from, seconds, unreadable};

/// Lays up to eight sounds out in time and sums them. Each has a gain in
/// decibels, a [`Place`] and a switch that silences it but keeps its time.
/// Nothing is evened out or limited.
pub const MIX: &str = "mix";

const INPUTS: usize = 8;

/// One input, and the names of its params.
struct InputNames {
    input: String,
    gain: String,
    place: String,
    silenced: String,
}

fn names() -> [InputNames; INPUTS] {
    array::from_fn(|index| {
        let input = format!("audio_{}", index + 1);
        InputNames {
            gain: format!("{input}_gain"),
            place: format!("{input}_place"),
            silenced: format!("{input}_silenced"),
            input,
        }
    })
}

pub(super) fn descriptor() -> NodeTypeDescriptor {
    let gain = ParamRange::whole(ParamUnit::Decibels, -FURTHEST, FURTHEST);
    let place = ParamRange::whole(ParamUnit::Seconds, -HOUR, HOUR);
    let (mut inputs, mut params, mut ranges) = (Vec::new(), BTreeMap::new(), BTreeMap::new());
    for of in names() {
        inputs.push(PortDecl::optional(&of.input, PortType::Audio).with_params([
            &of.gain,
            &of.place,
            &of.silenced,
        ]));
        ranges.insert(of.gain.clone(), gain.clone());
        ranges.insert(of.place.clone(), place.clone());
        params.insert(of.gain, ParamValue::Number(Millionths::ZERO));
        params.insert(of.place, ParamValue::Place(Place::START));
        params.insert(of.silenced, ParamValue::Bool(false));
    }
    node_type(MIX, inputs, params, ranges)
}

pub(super) struct Mix;

impl Executor for Mix {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let laid_out = LaidOut::of(&ctx.node.params, inputs)?;
        let format = laid_out.format;
        let channels = format.layout.channels();
        let mut parts = Vec::new();
        for placed in laid_out.heard {
            parts.push(Part {
                sound: ctx.open_sound(placed.media, format)?,
                start: placed.start,
                end: placed.end,
                gain: placed.gain,
            });
        }
        let (mut at, mut scratch) = (0, Vec::new());
        let made = ctx.make_sound(format, |block| {
            let count = ((block.len() / channels) as u64).min(laid_out.ends - at);
            let block = &mut block[..count as usize * channels];
            scratch.resize(block.len(), 0.0);
            block.fill(0.0);
            for part in &mut parts {
                part.add_to(block, at, channels, &mut scratch)?;
            }
            at += count;
            Ok(count as usize)
        })?;
        Ok(Input::output(made))
    }

    fn sound_length(
        &self,
        params: &BTreeMap<String, ParamValue>,
        sounds: &SoundLengths,
    ) -> Result<Option<Rational>, String> {
        let mut placing = Some(Placing::default());
        let mut is_empty = true;
        for names in names() {
            let Some(length) = sounds.get(&names.input) else {
                continue;
            };
            is_empty = false;
            let place = place(params, &names);
            if place.is_before_the_start() {
                return Err(format!("places {} before the start", names.input));
            }
            // One that nobody knows the length of leaves the end open.
            placing = placing.zip(*length).map(|(mut placing, length)| {
                placing.add(place, samples(length));
                placing
            });
        }
        if is_empty {
            return Err("has no sound to mix: connect one".to_owned());
        }
        Ok(placing.and_then(|placing| seconds(placing.ends)))
    }
}

/// Where everything that is mixed is.
struct LaidOut<'a> {
    /// What is written: stereo if any input is, silenced or not.
    format: SoundFormat,
    /// The inputs that aren't silenced.
    heard: Vec<Placed<'a>>,
    /// Where the input that goes on longest ends, silenced or not.
    ends: u64,
}

struct Placed<'a> {
    media: &'a MediaRef,
    start: u64,
    end: u64,
    gain: f32,
}

impl<'a> LaidOut<'a> {
    fn of(
        params: &BTreeMap<String, ParamValue>,
        inputs: &'a Values,
    ) -> Result<LaidOut<'a>, ExecError> {
        let (mut heard, mut placing) = (Vec::new(), Placing::default());
        let mut layout = SoundLayout::Mono;
        for names in names() {
            if !inputs.contains_key(&names.input) {
                continue;
            }
            let input = Input::of(inputs, &names.input)?;
            if input.format.layout == SoundLayout::Stereo {
                layout = SoundLayout::Stereo;
            }
            let (start, end) = placing.add(place(params, &names), input.samples);
            if params.get(&names.silenced) == Some(&ParamValue::Bool(true)) {
                continue;
            }
            let gain = match params.get(&names.gain) {
                Some(ParamValue::Number(gain)) => factor(gain.value()),
                _ => 1.0,
            };
            heard.push(Placed {
                media: input.media,
                start,
                end,
                gain,
            });
        }
        Ok(LaidOut {
            format: SoundFormat {
                sample_rate: RATE,
                layout,
            },
            heard,
            ends: placing.ends,
        })
    }
}

fn place(params: &BTreeMap<String, ParamValue>, names: &InputNames) -> Place {
    match params.get(&names.place) {
        Some(ParamValue::Place(place)) => *place,
        _ => Place::START,
    }
}

/// Places sounds one by one, in samples.
#[derive(Default)]
struct Placing {
    /// Where the last one so far ends.
    last: u64,
    /// Where the one that goes on longest ends.
    ends: u64,
}

impl Placing {
    /// Where one that is `length` long starts and ends. None starts before
    /// the start, however far a gap would take it back.
    fn add(&mut self, place: Place, length: u64) -> (u64, u64) {
        let from = match place {
            Place::At(_) => 0,
            Place::After(_) => self.last,
        };
        let start = from.saturating_add_signed(samples_from(place.seconds()));
        self.last = start + length;
        self.ends = self.ends.max(self.last);
        (start, self.last)
    }
}

/// One sound that is heard.
struct Part {
    sound: Box<dyn SampleStream>,
    /// Where it is, in samples of the mix.
    start: u64,
    end: u64,
    gain: f32,
}

impl Part {
    /// Adds what is heard of it in the `block` that starts `at` a sample of the
    /// mix. It is asked for the blocks in order.
    fn add_to(
        &mut self,
        block: &mut [f32],
        at: u64,
        channels: usize,
        scratch: &mut [f32],
    ) -> Result<(), ExecError> {
        let until = at + (block.len() / channels) as u64;
        let (from, to) = (self.start.max(at), self.end.min(until));
        if from >= to {
            return Ok(());
        }
        let index = |sample: u64| (sample - at) as usize * channels;
        let block = &mut block[index(from)..index(to)];
        let scratch = &mut scratch[..block.len()];
        let read = self.sound.read(scratch).map_err(unreadable)?;
        for (sum, sample) in block.iter_mut().zip(&scratch[..read * channels]) {
            *sum += sample * self.gain;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn laid_out(sounds: &[(Place, u64)]) -> (Vec<(u64, u64)>, u64) {
        let mut placing = Placing::default();
        let places = (sounds.iter())
            .map(|&(place, length)| placing.add(place, length))
            .collect();
        (places, placing.ends)
    }

    fn millis(value: i64) -> Rational {
        Rational::new(value, 1000).unwrap()
    }

    #[test]
    fn a_sound_follows_the_one_before_it_with_a_gap_or_an_overlap() {
        let (places, ends) = laid_out(&[
            (Place::After(millis(10)), 1000),
            (Place::After(millis(10)), 500),
            (Place::After(millis(-5)), 100),
        ]);

        assert_eq!(places, [(480, 1480), (1960, 2460), (2220, 2320)]);
        assert_eq!(ends, 2460, "the one before goes on for longer");
    }

    #[test]
    fn no_gap_takes_a_sound_to_before_the_start() {
        let (places, _) = laid_out(&[(Place::START, 48), (Place::After(millis(-10)), 48)]);

        assert_eq!(places, [(0, 48), (0, 48)]);
    }

    #[test]
    fn one_from_the_start_is_where_it_says_whatever_is_before_it() {
        let (places, ends) = laid_out(&[
            (Place::At(millis(20)), 100),
            (Place::START, 48),
            (Place::After(Rational::ZERO), 48),
        ]);

        assert_eq!(places, [(960, 1060), (0, 48), (48, 96)]);
        assert_eq!(ends, 1060);
    }
}
