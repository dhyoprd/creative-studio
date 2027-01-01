//! Feature: Cues, Voices and audio Nodes.

mod alignment;
mod dsp;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use studio_core::{
    Capability, CostClass, DURATION_PARAM, ExecCtx, ExecError, Executor, JobNode, JobRequest,
    LANGUAGE_PARAM, NodeTypeDescriptor, NodeTypeId, NodeVersion, ParamValue, PortDecl, PortType,
    Rational, VOICE_PARAM, Value, Values, WORDS_PARAM, spoken_language, text_length,
};

pub use alignment::ALIGNMENT;
pub use dsp::{FADE, GAIN, LOUDNESS_NORMALIZE, MIX, SILENCE_TRIM, TRIM_PAD_OFFSET};

/// A generic Job Node for `Capability::TextToSoundEffect`: a sound effect
/// from its `prompt` input, on its `audio` output. It is at least `duration`
/// seconds long, or as long as the Model finds right if that is 0.
pub const SOUND_EFFECT: &str = "sound_effect";

/// A generic Job Node for `Capability::TextToSpeech`: the text on its `text`
/// input, said on its `audio` output in the Voice that its `voice` param
/// names, or that the Character has whom it names. It speaks the `language`
/// asked for, or the one the Model hears in the text if that is blank. When each
/// word is said is on its `words` output, if the Endpoint gives that, and always
/// if its `word_timings` param insists on it.
pub const TEXT_TO_SPEECH: &str = "text_to_speech";

/// This crate's Node types, for `studio-app` to register.
pub fn node_types() -> Vec<(NodeTypeDescriptor, Arc<dyn Executor>)> {
    let mut types: Vec<(NodeTypeDescriptor, Arc<dyn Executor>)> = vec![
        (
            sound_effect(),
            Arc::new(JobNode::new(sound_effect_request, &["audio"])),
        ),
        (
            text_to_speech(),
            Arc::new(JobNode::new(text_to_speech_request, &["audio", "words"])),
        ),
        (alignment::descriptor(), Arc::new(alignment::Alignment)),
    ];
    types.extend(dsp::node_types());
    types
}

fn sound_effect() -> NodeTypeDescriptor {
    let any_length = ParamValue::Rational(Rational::ZERO);
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(SOUND_EFFECT),
        version: NodeVersion::Native(1),
        inputs: vec![PortDecl::new("prompt", PortType::Text)],
        outputs: vec![PortDecl::new("audio", PortType::Audio)],
        params: BTreeMap::from([(DURATION_PARAM.to_owned(), any_length)]),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::TextToSoundEffect),
    }
}

fn text_to_speech() -> NodeTypeDescriptor {
    let params = [
        (VOICE_PARAM, ParamValue::Voice(None)),
        (LANGUAGE_PARAM, ParamValue::Text(String::new())),
        (WORDS_PARAM, ParamValue::Bool(false)),
    ];
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(TEXT_TO_SPEECH),
        version: NodeVersion::Native(1),
        inputs: vec![PortDecl::new("text", PortType::Text)],
        outputs: vec![
            PortDecl::new("audio", PortType::Audio),
            PortDecl::optional("words", PortType::Words),
        ],
        params: params.map(|(name, value)| (name.to_owned(), value)).into(),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::TextToSpeech),
    }
}

/// The Sound effect Node's Job: its prompt input, the duration compile
/// resolved, if it asks for one, and its seed.
fn sound_effect_request(ctx: &ExecCtx<'_>, inputs: &Values) -> Result<JobRequest, ExecError> {
    let missing = |what| ExecError::failed(format!("the {SOUND_EFFECT} Node has no {what}"));
    let prompt = inputs.get("prompt").and_then(Value::as_text);
    let Some(ParamValue::Rational(duration)) = ctx.param(DURATION_PARAM) else {
        return Err(missing("duration"));
    };
    Ok(JobRequest::TextToSoundEffect {
        prompt: prompt.ok_or_else(|| missing("prompt text"))?.to_owned(),
        duration: Some(*duration).filter(|&duration| duration != Rational::ZERO),
        seed: ctx.node.seed,
    })
}

/// The text on the `text` input, if it has any words. One that wasn't known at
/// compile is only now held against what the Endpoint takes.
fn text_taken<'a>(ctx: &ExecCtx<'_>, inputs: &'a Values) -> Result<Option<&'a str>, ExecError> {
    let text = inputs.get("text").and_then(Value::as_text);
    let text = text.filter(|text| !text.trim().is_empty());
    if let Some((text, endpoint)) = text.zip(ctx.node.endpoint.as_ref()) {
        let taken = endpoint.limits.speech.take_text(text_length(text));
        taken.map_err(|unmet| ExecError::failed(format!("{}: {unmet}", endpoint.id)))?;
    }
    Ok(text)
}

/// The Text to speech Node's Job: its text as it is, the Voice compile
/// resolved, its language, if it has one, and its seed.
fn text_to_speech_request(ctx: &ExecCtx<'_>, inputs: &Values) -> Result<JobRequest, ExecError> {
    let missing = |what| ExecError::failed(format!("the {TEXT_TO_SPEECH} Node has no {what}"));
    let text = text_taken(ctx, inputs)?.ok_or_else(|| missing("text to speak"))?;
    Ok(JobRequest::TextToSpeech {
        text: text.to_owned(),
        voice: ctx.voice()?,
        language: spoken_language(&ctx.node.params).map(str::to_owned),
        seed: ctx.node.seed,
    })
}
