//! The Node types the studio registers. Only the composition root registers
//! Node types (ADR-0003, ADR-0018).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use studio_core::{
    AssetId, CAMERA_FIT_PARAM, CHARACTERS_PARAM, CameraFit, CameraPath, Capability, ControlKind,
    CostClass, DURATION_PARAM, EDIT_RATE_PARAM, EditRate, ExecCtx, ExecError, Executor,
    FRAME_SIZE_PARAM, Format, FrameRequest, JobNode, JobRequest, MediaKind, MediaRef, NodeRegistry,
    NodeTypeDescriptor, NodeTypeId, NodeVersion, ParamValue, PixelFormat, PortDecl, PortType,
    RESOLUTION_PARAM, Rational, Resolution, ResolutionChoice, Strength, Value, Values,
};

/// A text source Node: its `text` param on its `text` output.
pub const PROMPT: &str = "prompt";
/// A source Node: the imported Asset its `asset` param names, on its `media`
/// output, by reference.
pub const ASSET_SOURCE: &str = "asset_source";
/// A generic Job Node for `Capability::TextToVideo`: video from its
/// `prompt` input, at least `duration` seconds long, at the `resolution`
/// asked for and the frame size and Edit Rate compile resolves. The camera
/// moves as its `camera` input says, if that is connected, and the project's
/// `characters` it names are recognisable.
pub const TEXT_TO_VIDEO: &str = "text_to_video";
/// A generic Job Node for `Capability::TextToImage`: a still from its
/// `prompt` input, on its `image` output, at the `resolution` asked for and
/// the frame size compile resolves, of the project's `characters` it names
/// and in the layout of the Control Maps on its `depth`, `pose` and `edges`
/// inputs.
pub const TEXT_TO_IMAGE: &str = "text_to_image";
/// A generic Job Node for `Capability::ImageToVideo`: video that starts on
/// its `first_image` input and goes on as its `prompt` input says, with the
/// `camera` input and the params of Text to video.
pub const IMAGE_TO_VIDEO: &str = "image_to_video";

/// A generic Job Node for `Capability::DepthEstimation`: the depth Control
/// Map of the image or video on its `media` input, on its `depth` output. It
/// is one of the same kind, brighter where things are nearer.
pub const DEPTH_MAP: &str = "depth_map";

/// A generic Job Node for `Capability::PoseEstimation`: the Pose Track of the
/// image or video on its `media` input, on its `poses` output.
pub const POSE: &str = "pose";

/// A test build's per-frame Node: the media on its `frames` input with red
/// kept and green and blue halved, on its `video` output.
pub const TEST_TINT: &str = "test_tint";

/// The default length of a generated video, in seconds.
const DEFAULT_DURATION_SECONDS: i64 = 4;

/// Every Node type the studio registers. Test Tint comes with the test
/// feature, so a release build has none of it.
pub fn node_types() -> NodeRegistry {
    let mut registry = NodeRegistry::default();
    let mut types: Vec<(NodeTypeDescriptor, Arc<dyn Executor>)> = vec![
        (prompt(), Arc::new(Prompt)),
        (asset_source(), Arc::new(AssetSource)),
        (
            text_to_video(),
            Arc::new(JobNode::new(text_to_video_request, &["video"])),
        ),
        (
            text_to_image(),
            Arc::new(JobNode::new(text_to_image_request, &["image"])),
        ),
        (
            image_to_video(),
            Arc::new(JobNode::new(image_to_video_request, &["video"])),
        ),
        (
            depth_map(),
            Arc::new(JobNode::new(depth_map_request, &["depth"])),
        ),
        (pose(), Arc::new(JobNode::new(pose_request, &["poses"]))),
    ];
    types.extend(studio_audio::node_types());
    types.extend(studio_3d::node_types());
    types.extend(studio_editing::node_types());
    types.extend(studio_vfx::node_types());
    if studio_ml::HAS_TEST_PROVIDER {
        types.push((test_tint(), Arc::new(TestTint)));
    }
    for (descriptor, executor) in types {
        registry
            .register(descriptor, executor)
            .unwrap_or_else(|id| panic!("Node type {id} is registered twice"));
    }
    registry
}

fn prompt() -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(PROMPT),
        version: NodeVersion::Native(1),
        inputs: Vec::new(),
        outputs: vec![PortDecl::new("text", PortType::Text)],
        params: BTreeMap::from([("text".to_owned(), ParamValue::Text(String::new()))]),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Cheap,
        capability: None,
    }
}

fn asset_source() -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(ASSET_SOURCE),
        version: NodeVersion::Native(1),
        inputs: Vec::new(),
        // Compile types it as the media its Asset is.
        outputs: vec![PortDecl::new("media", PortType::Frames)],
        // Compile reports a Node whose Asset is still unset.
        params: BTreeMap::from([("asset".to_owned(), ParamValue::Asset(AssetId::UNSET))]),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Cheap,
        capability: None,
    }
}

fn text_to_video() -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(TEXT_TO_VIDEO),
        version: NodeVersion::Native(1),
        inputs: steered_by(
            PortType::Video,
            vec![
                PortDecl::new("prompt", PortType::Text),
                camera(),
                PortDecl::optional("audio", PortType::Audio),
            ],
        ),
        outputs: vec![PortDecl::new("video", PortType::Video)],
        params: with_strengths([
            default_duration(),
            default_resolution(),
            any_camera_fit(),
            no_characters(),
        ]),
        added_params: added([CAMERA_FIT_PARAM, CHARACTERS_PARAM]),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::TextToVideo),
    }
}

fn text_to_image() -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(TEXT_TO_IMAGE),
        version: NodeVersion::Native(1),
        inputs: steered_by(
            PortType::Image,
            vec![PortDecl::new("prompt", PortType::Text)],
        ),
        outputs: vec![PortDecl::new("image", PortType::Image)],
        params: with_strengths([default_resolution(), no_characters()]),
        added_params: added([CHARACTERS_PARAM]),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::TextToImage),
    }
}

fn image_to_video() -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(IMAGE_TO_VIDEO),
        version: NodeVersion::Native(1),
        inputs: steered_by(
            PortType::Video,
            vec![
                PortDecl::new("first_image", PortType::Image),
                PortDecl::new("prompt", PortType::Text),
                camera(),
                PortDecl::optional("audio", PortType::Audio),
            ],
        ),
        outputs: vec![PortDecl::new("video", PortType::Video)],
        params: with_strengths([
            default_duration(),
            default_resolution(),
            any_camera_fit(),
            no_characters(),
        ]),
        added_params: added([CAMERA_FIT_PARAM, CHARACTERS_PARAM]),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::ImageToVideo),
    }
}

fn depth_map() -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(DEPTH_MAP),
        version: NodeVersion::Native(1),
        inputs: vec![PortDecl::new("media", PortType::Frames)],
        // Compile types it as the image or the video its input is.
        outputs: vec![PortDecl::new("depth", PortType::Frames)],
        params: BTreeMap::new(),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::DepthEstimation),
    }
}

fn pose() -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(POSE),
        version: NodeVersion::Native(1),
        inputs: vec![PortDecl::new("media", PortType::Frames)],
        outputs: vec![PortDecl::new("poses", PortType::PoseTrack)],
        params: BTreeMap::new(),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::PoseEstimation),
    }
}

/// The `camera` input of a Node that generates video.
fn camera() -> PortDecl {
    PortDecl::optional("camera", PortType::Camera)
}

/// The `duration` param of a Node that generates video, with its default.
fn default_duration() -> (String, ParamValue) {
    let seconds = Rational::whole(DEFAULT_DURATION_SECONDS);
    (DURATION_PARAM.to_owned(), ParamValue::Rational(seconds))
}

/// The `resolution` param of a Node that generates pictures, with its default.
fn default_resolution() -> (String, ParamValue) {
    let auto = ParamValue::Resolution(ResolutionChoice::Auto);
    (RESOLUTION_PARAM.to_owned(), auto)
}

/// The `camera_fit` param of a Node with a `camera` input, with its default.
fn any_camera_fit() -> (String, ParamValue) {
    let any = ParamValue::CameraFit(CameraFit::Any);
    (CAMERA_FIT_PARAM.to_owned(), any)
}

/// The `characters` param of a Node that generates pictures, with its default.
fn no_characters() -> (String, ParamValue) {
    let none = ParamValue::Characters(Vec::new());
    (CHARACTERS_PARAM.to_owned(), none)
}

/// `inputs`, and after them those for Control Maps, which are of type `map`.
fn steered_by(map: PortType, inputs: Vec<PortDecl>) -> Vec<PortDecl> {
    let maps = ControlKind::ALL.map(|kind| PortDecl::optional(kind.input(), map));
    inputs.into_iter().chain(maps).collect()
}

/// `params`, and the strength of each Control Map.
fn with_strengths<const N: usize>(
    params: [(String, ParamValue); N],
) -> BTreeMap<String, ParamValue> {
    let auto = |kind: ControlKind| {
        let strength = ParamValue::Strength(Strength::Auto);
        (kind.strength_param().to_owned(), strength)
    };
    params
        .into_iter()
        .chain(ControlKind::ALL.map(auto))
        .collect()
}

/// The params that a generation Node gained since M3: `names`, and the
/// strength of each Control Map.
fn added<const N: usize>(names: [&str; N]) -> BTreeSet<String> {
    let strengths = ControlKind::ALL.map(ControlKind::strength_param);
    let names = names.into_iter().chain(strengths);
    names.map(str::to_owned).collect()
}

fn test_tint() -> NodeTypeDescriptor {
    NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        id: NodeTypeId::new(TEST_TINT),
        version: NodeVersion::Native(1),
        inputs: vec![PortDecl::new("frames", PortType::Frames)],
        outputs: vec![PortDecl::new("video", PortType::Frames)],
        params: BTreeMap::new(),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Cheap,
        capability: None,
    }
}

/// Puts the Prompt Node's `text` param on its `text` output.
struct Prompt;

impl Executor for Prompt {
    fn execute(&self, ctx: &ExecCtx<'_>, _: &Values) -> Result<Values, ExecError> {
        let Some(ParamValue::Text(text)) = ctx.param("text") else {
            return Err(ExecError::failed("the prompt has no text param"));
        };
        Ok(Values::from([(
            "text".to_owned(),
            Value::Text(text.clone()),
        )]))
    }

    fn text(&self, params: &BTreeMap<String, ParamValue>) -> Option<String> {
        match params.get("text") {
            Some(ParamValue::Text(text)) => Some(text.clone()),
            _ => None,
        }
    }
}

/// Puts the Asset its param names on the `media` output.
struct AssetSource;

impl Executor for AssetSource {
    fn execute(&self, ctx: &ExecCtx<'_>, _: &Values) -> Result<Values, ExecError> {
        let media = ctx
            .asset("asset")
            .ok_or_else(|| ExecError::failed("the Asset source has no Asset"))?;
        Ok(Values::from([(
            "media".to_owned(),
            Value::Media(media.clone()),
        )]))
    }
}

/// Tints every Frame of its `frames` input.
struct TestTint;

impl Executor for TestTint {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let input = inputs
            .get("frames")
            .and_then(Value::as_media)
            .ok_or_else(|| ExecError::failed("Test Tint has no frames"))?;
        let rgb = FrameRequest::new(PixelFormat::Rgb8);
        let video = ctx.map_frames(input, rgb, |mut frame| {
            for pixel in frame.data.chunks_exact_mut(3) {
                pixel[1] /= 2;
                pixel[2] /= 2;
            }
            Ok(frame)
        })?;
        Ok(Values::from([("video".to_owned(), Value::Media(video))]))
    }
}

/// The Text-to-video Node's Job: its prompt input, the duration, frame size,
/// resolution and Edit Rate compile resolved, and its seed.
fn text_to_video_request(ctx: &ExecCtx<'_>, inputs: &Values) -> Result<JobRequest, ExecError> {
    let node = Generation { ctx, inputs };
    let duration = node.duration()?;
    Ok(JobRequest::TextToVideo {
        controls: ctx.controls(inputs)?,
        prompt: node.prompt()?,
        duration,
        frame_size: node.frame_size()?,
        resolution: node.resolution(),
        rate: node.rate()?,
        camera: node.camera(),
        characters: node.ctx.characters()?,
        audio: node.driving_audio(duration)?,
        seed: ctx.node.seed,
    })
}

/// The Text-to-image Node's Job: its prompt input, the frame size and
/// resolution compile resolved, and its seed.
fn text_to_image_request(ctx: &ExecCtx<'_>, inputs: &Values) -> Result<JobRequest, ExecError> {
    let node = Generation { ctx, inputs };
    Ok(JobRequest::TextToImage {
        prompt: node.prompt()?,
        frame_size: node.frame_size()?,
        resolution: node.resolution(),
        characters: node.ctx.characters()?,
        controls: ctx.controls(inputs)?,
        seed: ctx.node.seed,
    })
}

/// The Image-to-video Node's Job: its image, by reference, and the rest as
/// the Text-to-video Node's.
fn image_to_video_request(ctx: &ExecCtx<'_>, inputs: &Values) -> Result<JobRequest, ExecError> {
    let node = Generation { ctx, inputs };
    let duration = node.duration()?;
    Ok(JobRequest::ImageToVideo {
        controls: ctx.controls(inputs)?,
        first_image: node.media("first_image", &[MediaKind::Image])?,
        prompt: node.prompt()?,
        duration,
        frame_size: node.frame_size()?,
        resolution: node.resolution(),
        rate: node.rate()?,
        camera: node.camera(),
        characters: node.ctx.characters()?,
        audio: node.driving_audio(duration)?,
        seed: ctx.node.seed,
    })
}

/// The Depth map Node's Job: its image or video, by reference.
fn depth_map_request(ctx: &ExecCtx<'_>, inputs: &Values) -> Result<JobRequest, ExecError> {
    let node = Generation { ctx, inputs };
    Ok(JobRequest::DepthEstimation {
        media: node.media("media", &[MediaKind::Image, MediaKind::Video])?,
    })
}

/// The Pose Node's Job: its image or video, by reference.
fn pose_request(ctx: &ExecCtx<'_>, inputs: &Values) -> Result<JobRequest, ExecError> {
    let node = Generation { ctx, inputs };
    Ok(JobRequest::PoseEstimation {
        media: node.media("media", &[MediaKind::Image, MediaKind::Video])?,
    })
}

/// A generation Node being executed, as its request is read from it.
struct Generation<'a> {
    ctx: &'a ExecCtx<'a>,
    inputs: &'a Values,
}

impl Generation<'_> {
    fn prompt(&self) -> Result<String, ExecError> {
        let prompt = self.inputs.get("prompt").and_then(Value::as_text);
        prompt
            .map(str::to_owned)
            .ok_or_else(|| self.missing("prompt text"))
    }

    /// The media on the input `port`, of one of these `kinds`.
    fn media(&self, port: &str, kinds: &[MediaKind]) -> Result<MediaRef, ExecError> {
        let media = self.inputs.get(port).and_then(Value::as_media);
        let of_a_kind = media.filter(|media| kinds.contains(&media.kind()));
        of_a_kind.cloned().ok_or_else(|| {
            let kinds = match kinds {
                [MediaKind::Image] => "image",
                _ => "image or video",
            };
            self.missing(&format!("{kinds} on its {port} input"))
        })
    }

    /// The Camera Path on the `camera` input, if that is connected.
    fn camera(&self) -> Option<CameraPath> {
        let camera = self.inputs.get("camera").and_then(Value::as_camera);
        camera.cloned()
    }

    /// The driving sound on the `audio` input, filled up to `duration` seconds
    /// if it is connected.
    fn driving_audio(&self, duration: Rational) -> Result<Option<MediaRef>, ExecError> {
        let Some(audio) = self.inputs.get("audio").and_then(Value::as_media) else {
            return Ok(None);
        };
        self.ctx.sound_to_go_with(audio, duration).map(Some)
    }

    fn duration(&self) -> Result<Rational, ExecError> {
        match self.ctx.param(DURATION_PARAM) {
            Some(ParamValue::Rational(duration)) => Ok(*duration),
            _ => Err(self.missing("duration")),
        }
    }

    fn frame_size(&self) -> Result<Format, ExecError> {
        match self.ctx.param(FRAME_SIZE_PARAM) {
            Some(ParamValue::FrameSize(frame_size)) => Ok(*frame_size),
            _ => Err(self.missing("frame size")),
        }
    }

    /// The resolution compile chose, if the Endpoint offers several.
    fn resolution(&self) -> Option<Resolution> {
        match self.ctx.param(RESOLUTION_PARAM) {
            Some(ParamValue::Resolution(ResolutionChoice::Named(chosen))) => Some(*chosen),
            _ => None,
        }
    }

    fn rate(&self) -> Result<EditRate, ExecError> {
        match self.ctx.param(EDIT_RATE_PARAM) {
            Some(ParamValue::EditRate(rate)) => Ok(*rate),
            _ => Err(self.missing("Edit Rate")),
        }
    }

    fn missing(&self, what: &str) -> ExecError {
        let node_type = &self.ctx.node.node_type;
        ExecError::failed(format!("the {node_type} Node has no {what}"))
    }
}
