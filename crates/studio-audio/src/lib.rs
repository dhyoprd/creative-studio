//! Feature: Cues, Voices and audio Nodes.

mod alignment;
mod dsp;
mod foley;
mod lip_sync;
mod music;
mod talking_video;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use studio_core::{
    Capability, CostClass, DURATION_PARAM, ExecCtx, ExecError, Executor, JobNode, JobRequest,
    LANGUAGE_PARAM, MediaRef, NodeTypeDescriptor, NodeTypeId, NodeVersion, ParamValue, PortDecl,
    PortType, Rational, VOICE_PARAM, Value, Values, WORDS_PARAM, spoken_language, text_length,
};

pub use alignment::ALIGNMENT;
pub use dsp::{FADE, GAIN, LOUDNESS_NORMALIZE, MIX, SILENCE_TRIM, TRIM_PAD_OFFSET};
pub use foley::VIDEO_TO_AUDIO;
pub use lip_sync::LIP_SYNC;
pub use music::TEXT_TO_MUSIC;
pub use talking_video::TALKING_VIDEO;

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
        (
            music::descriptor(),
            Arc::new(JobNode::new(music::request, &["audio"])),
        ),
        (
            foley::descriptor(),
            Arc::new(JobNode::new(foley::request, &["audio"])),
        ),
        (
            lip_sync::descriptor(),
            Arc::new(JobNode::new(lip_sync::request, &["video"])),
        ),
        (
            talking_video::descriptor(),
            Arc::new(JobNode::new(talking_video::request, &["video"])),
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
    let (prompt, duration) = prompt_and_length(SOUND_EFFECT, ctx, inputs)?;
    Ok(JobRequest::TextToSoundEffect {
        prompt,
        duration,
        seed: ctx.node.seed,
    })
}

/// The text on the `prompt` input of a Node of `node_type`, and the seconds
/// that its `duration` param asks for, if it doesn't leave them to the Model.
fn prompt_and_length(
    node_type: &str,
    ctx: &ExecCtx<'_>,
    inputs: &Values,
) -> Result<(String, Option<Rational>), ExecError> {
    let missing = |what| ExecError::failed(format!("the {node_type} Node has no {what}"));
    let prompt = inputs.get("prompt").and_then(Value::as_text);
    let prompt = prompt.ok_or_else(|| missing("prompt text"))?.to_owned();
    let Some(ParamValue::Rational(duration)) = ctx.param(DURATION_PARAM) else {
        return Err(missing("duration"));
    };
    let duration = Some(*duration).filter(|&duration| duration != Rational::ZERO);
    Ok((prompt, duration))
}

/// The media on the input `port` of a Node of `node_type`.
pub(crate) fn media_on<'a>(
    node_type: &str,
    port: &str,
    inputs: &'a Values,
) -> Result<&'a MediaRef, ExecError> {
    let media = inputs.get(port).and_then(Value::as_media);
    media.ok_or_else(|| ExecError::failed(format!("the {node_type} Node has no {port}")))
}

/// The text on the input `port`, if it has any words.
fn words_on<'a>(port: &str, inputs: &'a Values) -> Option<&'a str> {
    let text = inputs.get(port).and_then(Value::as_text);
    text.filter(|text| !text.trim().is_empty())
}

/// The text on the input `port`, if it has any words. One that wasn't known at
/// compile is only now held against what the Endpoint takes.
fn text_taken<'a>(
    port: &str,
    ctx: &ExecCtx<'_>,
    inputs: &'a Values,
) -> Result<Option<&'a str>, ExecError> {
    let text = words_on(port, inputs);
    if let Some(text) = text {
        let length = text_length(text);
        ctx.hold_to_limits(|limits| limits.speech.take_text(length))?;
    }
    Ok(text)
}

/// The Text to speech Node's Job: its text as it is, the Voice compile
/// resolved, its language, if it has one, and its seed.
fn text_to_speech_request(ctx: &ExecCtx<'_>, inputs: &Values) -> Result<JobRequest, ExecError> {
    let missing = |what| ExecError::failed(format!("the {TEXT_TO_SPEECH} Node has no {what}"));
    let text = text_taken("text", ctx, inputs)?.ok_or_else(|| missing("text to speak"))?;
    Ok(JobRequest::TextToSpeech {
        text: text.to_owned(),
        voice: ctx.voice()?,
        language: spoken_language(&ctx.node.params).map(str::to_owned),
        seed: ctx.node.seed,
    })
}
