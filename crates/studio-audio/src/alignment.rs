//! The Alignment Node.

use std::collections::{BTreeMap, BTreeSet};

use studio_core::{
    Capability, CostClass, ExecCtx, ExecError, Executor, JobRequest, MediaError, MediaKind,
    MediaRef, NodeTypeDescriptor, NodeTypeId, NodeVersion, ParamValue, PortDecl, PortType,
    Rational, SoundFormat, SoundLayout, SoundLengths, Value, Values,
};

/// A Job Node for `Capability::Alignment`: when each word of its `text` input is
/// said in its `audio` input, on its `words` output. The sound itself goes on to
/// its `audio` output, so that it can be the Output Node: one that was cut or
/// moved after it was spoken is aligned again, last.
pub const ALIGNMENT: &str = "alignment";

const AUDIO: &str = "audio";
const TEXT: &str = "text";
const WORDS: &str = "words";

pub(crate) fn descriptor() -> NodeTypeDescriptor {
    let audio = || PortDecl::new(AUDIO, PortType::Audio);
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(ALIGNMENT),
        version: NodeVersion::Native(1),
        inputs: vec![audio(), PortDecl::new(TEXT, PortType::Text)],
        outputs: vec![audio(), PortDecl::new(WORDS, PortType::Words)],
        params: BTreeMap::new(),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::Alignment),
    }
}

pub(crate) struct Alignment;

impl Executor for Alignment {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let missing = |what| ExecError::failed(format!("the {ALIGNMENT} Node has no {what}"));
        let text = inputs.get(TEXT).and_then(Value::as_text);
        let text = text.filter(|text| !text.trim().is_empty());
        let text = text.ok_or_else(|| missing("text to find in the sound"))?;
        let media = inputs.get(AUDIO).and_then(Value::as_media);
        let request = JobRequest::Alignment {
            audio: sound_alone(ctx, media.ok_or_else(|| missing("sound"))?)?,
            text: text.to_owned(),
        };
        ctx.submit_job(request, &[AUDIO, WORDS].map(str::to_owned))
    }

    fn sound_length(
        &self,
        _: &BTreeMap<String, ParamValue>,
        sounds: &SoundLengths,
    ) -> Result<Option<Rational>, String> {
        Ok(sounds.get(AUDIO).copied().flatten())
    }
}

/// `media` itself if it is a sound, or the sound of it if it is a video, sample
/// for sample.
fn sound_alone(ctx: &ExecCtx<'_>, media: &MediaRef) -> Result<MediaRef, ExecError> {
    let spec = &media.spec;
    let sound = spec.sound().ok_or_else(|| ExecError::silent(spec))?;
    if media.kind() == MediaKind::Audio {
        return Ok(media.clone());
    }
    let format = SoundFormat {
        sample_rate: sound.sample_rate,
        layout: match sound.channels {
            1 => SoundLayout::Mono,
            _ => SoundLayout::Stereo,
        },
    };
    let unreadable =
        |error: MediaError| ExecError::failed(format!("cannot read the sound: {error}"));
    let mut sound = ctx.open_sound(media, format)?;
    ctx.make_sound(format, |block| sound.read(block).map_err(unreadable))
}
