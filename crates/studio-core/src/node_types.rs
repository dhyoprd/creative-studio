//! Node types: what a Node of each type takes, makes and asks for. Only the
//! composition root registers them (ADR-0003, ADR-0018).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::Asset;
use crate::camera::Millionths;
use crate::exec::Executor;
use crate::graph::{Node, ParamKind, ParamValue};
use crate::media::MediaKind;
use crate::providers::Capability;
use crate::time::Rational;

/// A Node type's id, such as `prompt` or `text_to_video`.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct NodeTypeId(pub String);

impl NodeTypeId {
    /// The id `id`, such as `prompt`.
    pub fn new(id: &str) -> NodeTypeId {
        NodeTypeId(id.to_owned())
    }
}

impl fmt::Display for NodeTypeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A Node type's version, part of every cache key (ADR-0006).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NodeVersion {
    /// A built-in type, bumped whenever its outputs for the same inputs change.
    Native(u32),
}

/// What flows along a connection. Media flows by reference (ADR-0015).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PortType {
    Text,
    Image,
    Video,
    Audio,
    /// Video or Image. An input of it takes either, lifted Frame by Frame.
    /// An output of it is media whose type the Node type alone doesn't say:
    /// an Asset source's is its Asset's, and that of a Node with one input of
    /// this type is what that is fed ([`NodeGraph::output_type`]). Until it
    /// is known it may be wired to any media input, and compile checks the
    /// wire once it is.
    ///
    /// [`NodeGraph::output_type`]: crate::NodeGraph::output_type
    Frames,
    /// A Pose Track. It flows by value and is not media, so no Output Node
    /// can deliver it.
    PoseTrack,
    /// A Camera Path. It too flows by value and is not media.
    Camera,
    /// All that there is in a Shot, its camera included, as of compile. It too
    /// flows by value and is not media.
    Set,
    /// Where faces are. No Node type has a port of it: it is what a Job of an
    /// analysis gives.
    Faces,
    /// Whose a face is. No Node type has a port of it either.
    FaceEmbedding,
    /// When each word is said. It flows by value and is not media.
    Words,
    /// A mesh or a splat: the media itself says which. It is media, but no
    /// Output Node can deliver it, as it is seen in a Set only.
    ThreeD,
}

impl PortType {
    /// Whether a value of this type is media.
    pub fn is_media(self) -> bool {
        !matches!(
            self,
            PortType::Text
                | PortType::PoseTrack
                | PortType::Camera
                | PortType::Set
                | PortType::Faces
                | PortType::FaceEmbedding
                | PortType::Words
        )
    }

    /// Whether an Output Node can deliver a value of this type.
    pub fn is_deliverable(self) -> bool {
        self.is_media() && self != PortType::ThreeD
    }

    /// Whether an output of type `from` may feed an input of this type. One
    /// that takes audio takes a video too, and uses its sound.
    pub fn accepts(self, from: PortType) -> bool {
        self.carries(from) || (self == PortType::Audio && from == PortType::Video)
    }

    /// Whether what is of type `from` is what a port of this type carries.
    pub(crate) fn carries(self, from: PortType) -> bool {
        let picture = |ty| matches!(ty, PortType::Video | PortType::Image);
        self == from
            || (self == PortType::Frames && picture(from))
            || (from == PortType::Frames && self.is_media())
    }
}

impl fmt::Display for PortType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PortType::Text => "text",
            PortType::Image => "image",
            PortType::Video => "video",
            PortType::Audio => "audio",
            PortType::Frames => "frames",
            PortType::PoseTrack => "pose track",
            PortType::Camera => "camera",
            PortType::Set => "Set",
            PortType::Faces => "faces",
            PortType::FaceEmbedding => "face embedding",
            PortType::Words => "word timings",
            PortType::ThreeD => "3D",
        })
    }
}

/// One named input or output of a Node type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PortDecl {
    pub name: String,
    pub ty: PortType,
    /// Whether an input of this port may be left unconnected. Its Node then
    /// runs without it, under the key it would have if the input didn't
    /// exist. An output that is optional may be left empty.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
    /// The params that say what to do with what this input is given, in the
    /// order to show them. While nothing is connected to it they stand for
    /// nothing, and are no part of the cache key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<String>,
}

impl PortDecl {
    /// A port named `name` carrying `ty`.
    pub fn new(name: &str, ty: PortType) -> PortDecl {
        PortDecl {
            name: name.to_owned(),
            ty,
            optional: false,
            params: Vec::new(),
        }
    }

    /// An input named `name` that takes `ty`, or nothing, or an output of it
    /// that not every Endpoint fills.
    pub fn optional(name: &str, ty: PortType) -> PortDecl {
        PortDecl {
            optional: true,
            ..PortDecl::new(name, ty)
        }
    }

    /// This input, with `params` that say what to do with what it is given.
    pub fn with_params<const N: usize>(self, params: [&str; N]) -> PortDecl {
        PortDecl {
            params: params.map(str::to_owned).into(),
            ..self
        }
    }
}

/// Where a Node's outputs are cached (ADR-0006).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CostClass {
    /// Recomputed when needed, kept only in memory.
    Cheap,
    /// Provider Jobs and ML inference, kept in the per-user disk cache.
    Expensive,
}

/// What a param is measured in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ParamUnit {
    Decibels,
    /// Loudness by EBU R128.
    Lufs,
    Seconds,
    FramesPerSecond,
    Millimetres,
    Metres,
    /// How many times one thing is another.
    Times,
}

impl fmt::Display for ParamUnit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ParamUnit::Decibels => "dB",
            ParamUnit::Lufs => "LUFS",
            ParamUnit::Seconds => "s",
            ParamUnit::FramesPerSecond => "fps",
            ParamUnit::Millimetres => "mm",
            ParamUnit::Metres => "m",
            ParamUnit::Times => "times",
        })
    }
}

/// What a param is measured in and how far it goes, both ends included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ParamRange {
    pub unit: ParamUnit,
    pub min: Millionths,
    pub max: Millionths,
    /// What 0 stands for, if that isn't none of the unit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zero: Option<String>,
}

impl ParamRange {
    /// From `min` to `max` whole `unit`s.
    pub fn whole(unit: ParamUnit, min: i32, max: i32) -> ParamRange {
        ParamRange {
            unit,
            min: Millionths::whole(min),
            max: Millionths::whole(max),
            zero: None,
        }
    }

    /// What to say beside `value` if it is a 0 that stands for something.
    pub fn zero_note(&self, value: &ParamValue) -> Option<String> {
        let is_zero = match value {
            ParamValue::Rational(value) => *value == Rational::ZERO,
            ParamValue::Number(value) => *value == Millionths::ZERO,
            _ => false,
        };
        let zero = self.zero.as_ref().filter(|_| is_zero)?;
        Some(format!("0 {}: {zero}", self.unit))
    }

    /// Whether `value` is in it, as whatever isn't a number is.
    pub fn holds(&self, value: &ParamValue) -> bool {
        // Exactly: in millionths of the value's denominator.
        let exactly = |seconds: Rational| {
            let one = i128::from(Millionths::ONE.millionths());
            (i128::from(seconds.num()) * one, i128::from(seconds.den()))
        };
        let (millionths, den) = match value {
            ParamValue::Number(number) => (i128::from(number.millionths()), 1),
            ParamValue::Rational(rational) => exactly(*rational),
            ParamValue::Place(place) => exactly(place.seconds()),
            _ => return true,
        };
        let bound = |end: Millionths| i128::from(end.millionths()) * den;
        (bound(self.min)..=bound(self.max)).contains(&millionths)
    }
}

impl fmt::Display for ParamRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (min, max) = (self.min.value(), self.max.value());
        write!(f, "{min} to {max} {}", self.unit)
    }
}

/// A Node type as the compiler sees it, and as a client lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NodeTypeDescriptor {
    pub id: NodeTypeId,
    /// Part of every cache key of a Node of this type.
    pub version: NodeVersion,
    /// Every input that isn't optional must be connected.
    pub inputs: Vec<PortDecl>,
    /// What a Node of this type produces.
    pub outputs: Vec<PortDecl>,
    /// Each param a Node of this type takes, with its default.
    pub params: BTreeMap<String, ParamValue>,
    /// Those of the `params` that the type gained after graphs with Nodes of
    /// it had been Run. At its default such a param is left out of the cache
    /// key, so that what those graphs made is still found.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub added_params: BTreeSet<String>,
    /// Pairs of its number `params` of which the first may not be more than
    /// the second.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ordered_params: Vec<[String; 2]>,
    /// What each of the number, seconds and place `params` that has a range is
    /// measured in, and how far it goes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ranges: BTreeMap<String, ParamRange>,
    /// Whether a Node of this type works from the Set of the Shot whose Node
    /// Graph it is in. Compile gives it that Set as of then, and it is part
    /// of the cache key.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reads_set: bool,
    /// Where a Node of this type's outputs are cached.
    pub cost: CostClass,
    /// The Capability a Node of this type asks for. Set, Routing pins an
    /// Endpoint to the Node at compile, and the Node is a generation Node.
    pub capability: Option<Capability>,
}

impl NodeTypeDescriptor {
    pub(crate) fn input(&self, port: &str) -> Option<PortType> {
        self.inputs.iter().find(|p| p.name == port).map(|p| p.ty)
    }

    pub(crate) fn output(&self, port: &str) -> Option<PortType> {
        self.outputs.iter().find(|p| p.name == port).map(|p| p.ty)
    }

    /// Whether the input `port` takes a Set, of which a Node of this type then makes
    /// pictures.
    pub(crate) fn takes_set(&self, port: &str) -> bool {
        self.input(port) == Some(PortType::Set)
    }

    /// Whether this Node type renders a Set into one or more selectable passes:
    /// only the passes that a Run uses (or all of them if the Run ends here) are
    /// rendered, and newly requested passes are added to the cache entry without
    /// changing the cache key.
    pub fn renders_set(&self) -> bool {
        self.inputs.iter().any(|p| p.ty == PortType::Set)
    }

    /// The param naming the Asset whose media a Node of this type outputs, if
    /// it is an Asset source: a type with no inputs and one Asset param.
    pub fn source_param(&self) -> Option<&str> {
        let mut assets = self
            .params
            .iter()
            .filter(|(_, default)| matches!(default, ParamValue::Asset(_)));
        let (name, _) = assets.next()?;
        (self.inputs.is_empty() && assets.next().is_none()).then_some(name.as_str())
    }

    /// The input whose media a Node of this type gives back in kind, on every
    /// output of [`PortType::Frames`]: its only input of that type.
    pub(crate) fn followed_input(&self) -> Option<&str> {
        let mut either = self.inputs.iter().filter(|p| p.ty == PortType::Frames);
        let input = either.next()?;
        either.next().is_none().then_some(input.name.as_str())
    }

    /// The type of what `node`, a Node of this type, puts on its output
    /// `port`, as far as the Node itself says: the one declared, except that
    /// an Asset source's [`PortType::Frames`] output is as precise as the
    /// Asset of `assets` it names. `None` if the type has no such output.
    pub(crate) fn output_of(&self, node: &Node, port: &str, assets: &[Asset]) -> Option<PortType> {
        let declared = self.output(port)?;
        if declared != PortType::Frames {
            return Some(declared);
        }
        let named = self
            .source_param()
            .and_then(|param| node.params.get(param))
            .and_then(|value| match value {
                ParamValue::Asset(id) => assets.iter().find(|asset| asset.id == *id),
                _ => None,
            });
        Some(named.map_or(declared, |asset| asset_port_type(asset.kind())))
    }

    pub(crate) fn param_kind(&self, param: &str) -> Option<ParamKind> {
        self.params.get(param).map(ParamValue::kind)
    }
}

/// The type of what an Asset source outputs when its Asset is `kind`.
fn asset_port_type(kind: MediaKind) -> PortType {
    match kind {
        MediaKind::Video => PortType::Video,
        MediaKind::Image => PortType::Image,
        MediaKind::Audio => PortType::Audio,
        MediaKind::Mesh | MediaKind::Splat => PortType::ThreeD,
    }
}

/// Every registered Node type and its executor. Compile and Runs read one
/// immutable snapshot of it.
#[derive(Clone, Default)]
pub struct NodeRegistry {
    types: BTreeMap<NodeTypeId, Registered>,
}

#[derive(Clone)]
struct Registered {
    descriptor: NodeTypeDescriptor,
    executor: Arc<dyn Executor>,
}

impl NodeRegistry {
    /// Registers a Node type with the executor that runs its Nodes,
    /// refusing a second type with the same id.
    pub fn register(
        &mut self,
        descriptor: NodeTypeDescriptor,
        executor: Arc<dyn Executor>,
    ) -> Result<(), NodeTypeId> {
        if self.types.contains_key(&descriptor.id) {
            return Err(descriptor.id);
        }
        let id = descriptor.id.clone();
        self.types.insert(
            id,
            Registered {
                descriptor,
                executor,
            },
        );
        Ok(())
    }

    /// The Node type registered as `id`.
    pub fn get(&self, id: &NodeTypeId) -> Option<&NodeTypeDescriptor> {
        self.types.get(id).map(|r| &r.descriptor)
    }

    /// Every registered Node type's descriptor, in id order.
    pub fn descriptors(&self) -> impl Iterator<Item = &NodeTypeDescriptor> {
        self.types.values().map(|r| &r.descriptor)
    }

    /// The executor of the Node type registered as `id`.
    pub fn executor(&self, id: &NodeTypeId) -> Option<&Arc<dyn Executor>> {
        self.types.get(id).map(|r| &r.executor)
    }
}

impl fmt::Debug for NodeRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.types.values().map(|r| &r.descriptor))
            .finish()
    }
}
