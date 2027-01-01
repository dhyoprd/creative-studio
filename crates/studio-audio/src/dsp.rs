//! The DSP Nodes (ADR-0027): what finishes a sound inside a Node Graph. They
//! are Cheap Nodes in pure Rust, read any sound, a video's too, and write
//! 48 kHz float. A mono sound stays mono, and any other becomes stereo.

mod fade;
mod gain;
mod loudness;
mod mix;
mod silence;
mod trim;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub use fade::FADE;
pub use gain::GAIN;
pub use loudness::LOUDNESS_NORMALIZE;
pub use mix::MIX;
pub use silence::SILENCE_TRIM;
use studio_core::{
    AudioSpec, CostClass, ExecCtx, ExecError, Executor, MediaError, MediaRef, NodeTypeDescriptor,
    NodeTypeId, NodeVersion, ParamRange, ParamValue, PortDecl, PortType, Rational, SoundFormat,
    SoundLayout, SoundLengths, Value, Values,
};
pub use trim::TRIM_PAD_OFFSET;

/// The one output of them all, and the one input of those that change a sound.
const AUDIO: &str = "audio";
/// The rate they all write, in samples a second.
const RATE: u32 = SoundFormat::PROJECT.sample_rate;
/// The samples of each channel that are listened to at a time.
const BLOCK: usize = 8192;
/// The longest a length that is asked for may be, in seconds.
const HOUR: i32 = 3600;

pub(crate) fn node_types() -> Vec<(NodeTypeDescriptor, Arc<dyn Executor>)> {
    vec![
        (gain::descriptor(), Arc::new(gain::Gain)),
        (fade::descriptor(), Arc::new(fade::Fade)),
        (trim::descriptor(), Arc::new(trim::Trim)),
        (mix::descriptor(), Arc::new(mix::Mix)),
        (loudness::descriptor(), Arc::new(loudness::Normalize)),
        (silence::descriptor(), Arc::new(silence::SilenceTrim)),
    ]
}

/// A DSP Node type that makes one sound of one, and whose `params` each have a
/// default and a range.
fn one_to_one<const N: usize>(
    id: &str,
    params: [(&str, ParamValue, ParamRange); N],
) -> NodeTypeDescriptor {
    let names = params.into_iter().map(|(name, default, range)| {
        let name = name.to_owned();
        ((name.clone(), default), (name, range))
    });
    let (params, ranges) = names.unzip();
    node_type(
        id,
        vec![PortDecl::new(AUDIO, PortType::Audio)],
        params,
        ranges,
    )
}

/// A DSP Node type that makes one sound of what is on its `inputs`.
fn node_type(
    id: &str,
    inputs: Vec<PortDecl>,
    params: BTreeMap<String, ParamValue>,
    ranges: BTreeMap<String, ParamRange>,
) -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        id: NodeTypeId::new(id),
        version: NodeVersion::Native(1),
        inputs,
        outputs: vec![PortDecl::new(AUDIO, PortType::Audio)],
        params,
        added_params: BTreeSet::new(),
        ordered_params: Vec::new(),
        ranges,
        reads_set: false,
        cost: CostClass::Cheap,
        capability: None,
    }
}

/// The sound on an input, what it is read and written as if it is the only
/// one, and how many samples each channel of it has then.
struct Input<'a> {
    media: &'a MediaRef,
    format: SoundFormat,
    samples: u64,
}

impl<'a> Input<'a> {
    fn of(inputs: &'a Values, port: &str) -> Result<Input<'a>, ExecError> {
        let media = inputs.get(port).and_then(Value::as_media);
        let media = media.ok_or_else(|| ExecError::failed("there is no sound to work on"))?;
        let sound = (media.spec.sound()).ok_or_else(|| ExecError::silent(&media.spec))?;
        Ok(Input {
            media,
            format: SoundFormat {
                sample_rate: RATE,
                layout: layout_of(sound),
            },
            samples: samples(sound.duration),
        })
    }

    /// The one output, `made`.
    fn output(made: MediaRef) -> Values {
        Values::from([(AUDIO.to_owned(), Value::Media(made))])
    }
}

/// Gives `hear` the whole sound on the one input, block by block. Stops between
/// blocks once cancelled.
fn listen(
    ctx: &ExecCtx<'_>,
    input: &Input<'_>,
    mut hear: impl FnMut(&[f32]) -> Result<(), ExecError>,
) -> Result<(), ExecError> {
    let channels = input.format.layout.channels();
    let mut sound = ctx.open_sound(input.media, input.format)?;
    let mut block = vec![0.0; BLOCK * channels];
    loop {
        if ctx.is_cancelled() {
            return Err(ExecError::Cancelled);
        }
        let count = sound.read(&mut block).map_err(unreadable)?;
        if count == 0 {
            return Ok(());
        }
        hear(&block[..count * channels])?;
    }
}

/// Makes the sound on the one input again with each sample multiplied by what
/// `level` says for its place in the sound.
fn change_level(
    ctx: &ExecCtx<'_>,
    input: &Input<'_>,
    level: impl Fn(u64) -> f32,
) -> Result<Values, ExecError> {
    let channels = input.format.layout.channels();
    let mut sound = ctx.open_sound(input.media, input.format)?;
    let mut at = 0;
    let made = ctx.make_sound(input.format, |block| {
        let count = sound.read(block).map_err(unreadable)?;
        for sample in block[..count * channels].chunks_exact_mut(channels) {
            let level = level(at);
            sample.iter_mut().for_each(|channel| *channel *= level);
            at += 1;
        }
        Ok(count)
    })?;
    Ok(Input::output(made))
}

/// As many channels as `sound` has, or two if it has more.
pub(crate) fn layout_of(sound: &AudioSpec) -> SoundLayout {
    match sound.channels {
        1 => SoundLayout::Mono,
        _ => SoundLayout::Stereo,
    }
}

pub(crate) fn unreadable(error: MediaError) -> ExecError {
    ExecError::failed(format!("cannot read the sound: {error}"))
}

/// How many samples there are in `seconds`, to the nearest one.
fn samples(seconds: Rational) -> u64 {
    u64::try_from(samples_from(seconds)).unwrap_or(0)
}

/// How many samples it is to `seconds` from now, less than 0 if that is past.
fn samples_from(seconds: Rational) -> i64 {
    let den = i128::from(seconds.den());
    let samples = i128::from(seconds.num()) * i128::from(RATE);
    i64::try_from((samples + den / 2).div_euclid(den)).unwrap_or(0)
}

/// How long `samples` play, in seconds.
fn seconds(samples: u64) -> Option<Rational> {
    Rational::new(i64::try_from(samples).ok()?, RATE).ok()
}

/// How long the sound on the one input is as it is read, if that is known.
fn input_samples(sounds: &SoundLengths) -> Option<u64> {
    sounds.get(AUDIO).copied().flatten().map(samples)
}

/// How long what a Node makes is, if that is as long as what it is given.
fn same_length(sounds: &SoundLengths) -> Option<Rational> {
    input_samples(sounds).and_then(seconds)
}

/// The param `name` of `params`, which compile has made sure is a length.
fn length(params: &BTreeMap<String, ParamValue>, name: &str) -> u64 {
    match params.get(name) {
        Some(ParamValue::Rational(length)) => samples(*length),
        _ => 0,
    }
}
