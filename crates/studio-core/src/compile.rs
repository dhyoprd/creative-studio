//! Compile: a Shot's or a Cue's Node Graph becomes an immutable Execution DAG, with
//! every Capability Routed to an Endpoint and the Run's cost estimated
//! before anything runs (ADR-0004).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::{Asset, AssetId};
use crate::blobs::BlobHash;
use crate::camera::{Camera, CameraPath, Millionths, Sensor};
use crate::camera_fit::{CameraFit, CameraForm, CameraLoss, CameraWish};
use crate::character::{Character, CharacterId, Crop};
use crate::character_lock::{self, DagCharacter, DagReference};
use crate::cloning::CloneGap;
use crate::control::{ControlKind, ControlWish, Strength, is_short};
use crate::date::Date;
use crate::error::Error;
use crate::exec::{MediaRef, SoundLengths};
use crate::fallback::{self, Ask, Asks};
use crate::fitting::{
    Aspect, Fitted, LimitUnmet, ResolutionChoice, SoundWish, Wishes, scaled_down, seconds,
};
use crate::graph::{Node, NodeGraph, NodeId, NodePin, ParamKind, ParamValue, PortRef};
use crate::image_to_3d::{SideView, ThreeDWish};
use crate::ledger::LastResult;
use crate::made_with::{self, MadeWith};
use crate::media::{MediaKind, MediaSpec, VideoSound, VideoSpec};
use crate::model::{Format, Project, Revision};
use crate::money::Usd;
use crate::node_types::{
    NodeRegistry, NodeTypeDescriptor, NodeTypeId, NodeVersion, ParamRange, PortDecl, PortType,
};
use crate::owner::Owner;
use crate::pricing::{Estimate, Extent};
use crate::providers::{Capability, EndpointDescriptor, EndpointId, ModelId, ProviderId, Quote};
use crate::routing::{
    Circumstances, EndpointChoice, ModelChoice, Rejection, RejectionReason, Routed, Router,
    RoutingError,
};
use crate::sets::{KeyedSet, ResolvedSet};
use crate::sound_fill::{outlasts, outlasts_message};
use crate::speech::{
    DagVoice, SpeechWish, ToldVoice, VoiceChoice, VoiceOnOffer, insists_on_words, spoken_language,
    text_length,
};
use crate::time::{Rational, TimeRange};
use crate::voice::{ProviderVoice, VoiceId};
use crate::weights::size_in_words;

/// The param that says how many Frames per second a Node makes that renders a Set.
pub const FRAME_RATE_PARAM: &str = "frame_rate";
/// The resolved param compile gives each generation Node: the frame size its
/// Endpoint renders, in the aspect and at the resolution chosen. It is the
/// primary Format's unless the Endpoint's limits, or a resolution the Node
/// names, make it another. A Node that renders a Set has it too.
pub const FRAME_SIZE_PARAM: &str = "frame_size";
/// The param with which a generation Node asks for a
/// [`ResolutionChoice`]. Compile resolves it to the one chosen of those the
/// Endpoint offers, or takes it away if it offers none: the frame size then
/// says it all. A Node that renders a Set makes the primary Format's size
/// unless this is smaller.
pub const RESOLUTION_PARAM: &str = "resolution";
/// The param with which a generation Node asks for a length in seconds.
/// Compile resolves it to the one the Endpoint makes.
///
/// A sound effect may ask for 0, which leaves its length to the Model.
/// Compile then keeps the 0.
pub const DURATION_PARAM: &str = "duration";
/// The param of a Node with a camera that says how much of it an Endpoint may
/// lose, as a [`CameraFit`].
pub const CAMERA_FIT_PARAM: &str = "camera_fit";
/// The param with which a generation Node names the project's Characters that
/// are to be recognisable in what it makes, in order. Compile resolves it to
/// the Node's [`DagNode::characters`].
pub const CHARACTERS_PARAM: &str = "characters";
/// The param with which a Node that speaks names a Voice, or a Character whose
/// Voice it uses. Compile resolves it to the Node's [`DagNode::voice`].
pub const VOICE_PARAM: &str = "voice";
/// The param with the language that a Node speaks, as a tag such as `en`. Blank
/// leaves it to the Model.
pub const LANGUAGE_PARAM: &str = "language";
/// The param with which a Node that speaks insists on Word Timings, which rules
/// out the Endpoints that give none. Without it they come when they are given.
pub const WORDS_PARAM: &str = "word_timings";
/// The param of a Node that makes music that says whether nobody may sing in
/// it: a [`ParamValue::Bool`].
pub const INSTRUMENTAL_PARAM: &str = "instrumental";
/// The number param with the focal length, in millimetres before a 36×24 mm
/// sensor, that a Node takes a picture to be made with. Compile resolves 0 to
/// that of the Shot's camera at its first key, or of a new camera in a Cue.
pub const FOCAL_LENGTH_PARAM: &str = "focal_length";
/// The number param with how far away, in metres, the subject of a picture is.
/// Compile resolves 0 to how far that camera is focused.
pub const SUBJECT_DISTANCE_PARAM: &str = "subject_distance";
/// The resolved param compile gives each generation Node that makes video:
/// the Edit Rate.
pub const EDIT_RATE_PARAM: &str = "edit_rate";

/// The compiled form of one Shot's or Cue's Node Graph at one revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExecutionDag {
    /// The Shot or Cue whose Node Graph this is.
    #[serde(flatten)]
    pub owner: Owner,
    /// The project revision the Node Graph was compiled at.
    pub revision: Revision,
    /// Every Node, each after the Nodes it takes inputs from.
    pub nodes: Vec<DagNode>,
    /// The full cost: what a Run of the whole DAG would cost if nothing were
    /// cached, the sum of its Nodes' costs.
    pub cost: Estimate,
    /// `cost` as the nearest `f32`, for clients that knew it as one.
    pub est_cost_usd: f32,
}

impl ExecutionDag {
    /// Warns on each Node whose Endpoint isn't the one its `last` result came
    /// from. A result the Node would still find, because it was made for this
    /// very Node by an Endpoint that stood in, is left be: nothing runs again
    /// for it. `asks` says what each Node takes.
    pub(crate) fn warn_of_reroutes(&mut self, last: &BTreeMap<NodeId, LastResult>, asks: &Asks) {
        for node in &mut self.nodes {
            if let (Some(endpoint), Some(cost), Some(last)) =
                (&node.endpoint, node.cost, last.get(&node.id))
                && endpoint.id != last.ran_on
                && !(node.key == last.key && asks.take(&last.fallbacks))
            {
                node.warnings.push(CompileWarning::Rerouted {
                    last: last.ran_on.clone(),
                    cost,
                });
            }
        }
    }

    /// The Nodes that are `wanted` and every Node that feeds them, in the
    /// DAG's order.
    pub(crate) fn behind(
        &self,
        wanted: impl Fn(&DagNode) -> bool,
    ) -> impl Iterator<Item = &DagNode> {
        // Every Node comes after those that feed it.
        let mut feeding = BTreeSet::new();
        for node in self.nodes.iter().rev() {
            if wanted(node) || feeding.contains(&node.id) {
                feeding.extend(node.inputs.iter().map(|input| input.from.node));
                feeding.insert(node.id);
            }
        }
        (self.nodes.iter()).filter(move |node| feeding.contains(&node.id))
    }

    /// What a Run of `targets` executes: them and every Node that feeds
    /// them, or without `targets` the whole DAG. Fails with
    /// [`Error::NodeNotFound`] for a target the DAG doesn't have.
    pub(crate) fn plan(mut self, targets: Option<&[NodeId]>) -> Result<RunPlan, Error> {
        let Some(targets) = targets else {
            return Ok(RunPlan {
                dag: self,
                yields_take: true,
            });
        };
        if let Some(&node) = targets
            .iter()
            .find(|&&target| !self.nodes.iter().any(|n| n.id == target))
        {
            return Err(Error::NodeNotFound { node });
        }
        let mut wanted: BTreeSet<NodeId> = targets.iter().copied().collect();
        // Each Node comes after the ones feeding it, so backwards every
        // wanted Node is met before them.
        for node in self.nodes.iter().rev() {
            if wanted.contains(&node.id) {
                wanted.extend(node.inputs.iter().map(|input| input.from.node));
            }
        }
        let yields_take = self
            .nodes
            .iter()
            .all(|node| !node.output || wanted.contains(&node.id));
        self.nodes.retain(|node| wanted.contains(&node.id));
        self.cost = full_cost(&self.nodes);
        self.est_cost_usd = self.cost.usd.as_f32();
        Ok(RunPlan {
            dag: self,
            yields_take,
        })
    }
}

/// The part of an Execution DAG one Run executes.
#[derive(Debug)]
pub(crate) struct RunPlan {
    pub(crate) dag: ExecutionDag,
    /// Whether it completes the graph's Output Nodes, so yields a Take.
    pub(crate) yields_take: bool,
}

/// What running `nodes` costs if nothing is cached.
fn full_cost(nodes: &[DagNode]) -> Estimate {
    nodes.iter().filter_map(|node| node.cost).sum()
}

/// A Node output's content address (ADR-0006): a BLAKE3 hash over the
/// Node's type and version, params, seed, routed Endpoint and its model
/// hash, and the keys of the outputs that feed it. Equal keys mean equal
/// inputs, so an output already made under a key can be reused.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct CacheKey(pub BlobHash);

impl CacheKey {
    /// That of what `keyed` holds.
    pub(crate) fn of(keyed: &impl Serialize) -> CacheKey {
        let bytes = serde_json::to_vec(keyed).expect("the keyed fields always serialise");
        CacheKey(BlobHash::of(&bytes))
    }
}

impl fmt::Display for CacheKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// One Node of an Execution DAG.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DagNode {
    pub id: NodeId,
    pub node_type: NodeTypeId,
    /// The Node type's version at compile.
    pub version: NodeVersion,
    /// Every param the Node runs with: those set on it, its type's defaults
    /// for the rest, and for a generation Node the frame size and, if it
    /// makes video, the Edit Rate. A generation Node's frame size, resolution
    /// and duration are those its Endpoint will be asked for.
    pub params: BTreeMap<String, ParamValue>,
    /// The media of each Asset param, by param name, as of compile.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub assets: BTreeMap<String, MediaRef>,
    /// The Shot's resolved Set as of compile, for a Node whose type reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set: Option<ResolvedSet>,
    /// The Node's seed.
    pub seed: u64,
    /// The Endpoint Routing chose, for a Node that asks for a Capability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<EndpointDescriptor>,
    /// What its Job costs, for a Node that asks for a Capability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Estimate>,
    /// The form in which its Endpoint takes the camera wired into it. `None`
    /// without one, or if that never moves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<CameraForm>,
    /// The Characters of its `characters` param as of compile, in order, each
    /// with the references its Endpoint is sent and those it isn't.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub characters: Vec<DagCharacter>,
    /// The Voice it speaks in as of compile, with what its Endpoint is told
    /// of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<DagVoice>,
    /// Whether it works from the user's media: images, video or audio they
    /// imported, or that was made from such. If its Endpoint isn't on this
    /// machine, running it sends that there. Text isn't media, whatever it
    /// was made from.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub takes_user_media: bool,
    /// Whether what it makes derives from the user's media, over however many
    /// Nodes and Takes, text between them included.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub makes_user_media: bool,
    /// What the Assets were made with that it works from, its references
    /// included.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub made_from: Vec<MadeWith>,
    /// What the user should know before it runs. None of it stops a Run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<CompileWarning>,
    /// The Endpoints that offer the Capability it asks for but were ruled
    /// out, by id, each with the filter that did. Any that is neither here
    /// nor its `endpoint` was eligible, and ranked lower. A pin narrows that
    /// to what it covers: of a Node pinned to a Model they are that Model's,
    /// unless it goes to another, and one pinned to an Endpoint has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rejected: Vec<Rejection>,
    /// How long the sound it makes is, in seconds, if that is known before it
    /// runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound_length: Option<Rational>,
    /// Each input with the output that feeds it. An optional input that
    /// nothing feeds is left out, and the Node runs without it.
    pub inputs: Vec<DagInput>,
    /// Whether this is an Output Node.
    pub output: bool,
    /// Its outputs' content address.
    pub key: CacheKey,
}

impl DagNode {
    /// A Node that no Node Graph has, for a Job outside any Run: Run acceptance
    /// and the Job layer know Jobs by a Node.
    pub(crate) fn outside_a_graph(
        does: &str,
        endpoint: EndpointDescriptor,
        cost: Estimate,
        key: CacheKey,
    ) -> DagNode {
        DagNode {
            id: NodeId::NONE,
            node_type: NodeTypeId::new(does),
            version: NodeVersion::Native(1),
            params: BTreeMap::new(),
            assets: BTreeMap::new(),
            set: None,
            seed: 0,
            endpoint: Some(endpoint),
            cost: Some(cost),
            camera: None,
            characters: Vec::new(),
            voice: None,
            takes_user_media: false,
            makes_user_media: false,
            made_from: Vec::new(),
            warnings: Vec::new(),
            rejected: Vec::new(),
            sound_length: None,
            inputs: Vec::new(),
            output: false,
            key,
        }
    }

    /// The key over everything that determines this Node's outputs, given
    /// its type and the keys of the outputs feeding it. What the type gained
    /// since it was first Run counts only where the Node makes use of it: an
    /// optional input once it is connected, and an added param once it isn't
    /// at its default.
    fn content_key(&self, node_type: Option<&NodeTypeDescriptor>, upstream: &Keys) -> CacheKey {
        /// An image of a Character, and the part of it that is sent.
        type Shown<'a> = (&'a BlobHash, Option<&'a Crop>);
        /// What an Endpoint is told of a Voice.
        #[derive(Serialize)]
        #[serde(rename_all = "snake_case")]
        enum Told<'a> {
            Bound(&'a ProviderVoice),
            References(Vec<(&'a BlobHash, Option<&'a TimeRange>)>),
        }
        /// What the key hashes, in a stable serde form.
        #[derive(Serialize)]
        struct Keyed<'a> {
            node_type: &'a NodeTypeId,
            version: NodeVersion,
            params: BTreeMap<&'a str, &'a ParamValue>,
            seed: u64,
            endpoint: Option<(&'a EndpointId, &'a str)>,
            inputs: Vec<(&'a str, Option<&'a CacheKey>, &'a str)>,
            /// An Asset param counts by its bytes, not by its id, which
            /// means other bytes in another project.
            #[serde(skip_serializing_if = "Vec::is_empty")]
            assets: Vec<(&'a str, &'a BlobHash)>,
            #[serde(skip_serializing_if = "Option::is_none")]
            set: Option<KeyedSet<'a>>,
            /// A Character counts by its name and the images that are sent,
            /// which is all an Endpoint learns of it.
            #[serde(skip_serializing_if = "Vec::is_empty")]
            characters: Vec<(&'a str, Vec<Shown<'a>>)>,
            /// A Voice counts by what is told of it, and its name isn't.
            #[serde(skip_serializing_if = "Option::is_none")]
            voice: Option<Told<'a>>,
        }
        let is_unused = |name: &String, value: &ParamValue| {
            node_type.is_some_and(|node_type| {
                node_type.added_params.contains(name) && node_type.params.get(name) == Some(value)
            })
        };
        let keyed = Keyed {
            node_type: &self.node_type,
            version: self.version,
            params: self
                .params
                .iter()
                .filter(|(_, value)| {
                    // Ids, which stand for what is keyed below.
                    !matches!(
                        value,
                        ParamValue::Asset(_) | ParamValue::Characters(_) | ParamValue::Voice(_)
                    )
                })
                .filter(|(name, value)| !is_unused(name, value))
                // What a result lacks is seen in the result. One that has them
                // isn't paid for again once the Node insists on them.
                .filter(|(name, _)| *name != WORDS_PARAM)
                .map(|(name, value)| (name.as_str(), value))
                .collect(),
            seed: self.seed,
            endpoint: self
                .endpoint
                .as_ref()
                .map(|e| (&e.id, e.model_hash.as_str())),
            inputs: self
                .inputs
                .iter()
                .map(|i| (i.port.as_str(), upstream.of(&i.from), i.from.port.as_str()))
                .collect(),
            assets: self
                .assets
                .iter()
                .map(|(name, media)| (name.as_str(), &media.blob))
                .collect(),
            set: self.set.as_ref().map(ResolvedSet::keyed),
            characters: self
                .characters
                .iter()
                .map(|character| {
                    let sent = character.sent.iter();
                    let images = sent.map(|sent| (&sent.media.blob, sent.crop.as_ref()));
                    (character.name.as_str(), images.collect())
                })
                .collect(),
            voice: self.voice.as_ref().map(|voice| match &voice.told {
                ToldVoice::Bound { bound_to } => Told::Bound(bound_to),
                ToldVoice::References { sent, .. } => {
                    let sent = sent.iter();
                    let sounds = sent.map(|sent| (&sent.media.blob, sent.range.as_ref()));
                    Told::References(sounds.collect())
                }
            }),
        };
        let bytes = serde_json::to_vec(&keyed).expect("the keyed fields always serialise");
        CacheKey(BlobHash::of(&bytes))
    }
}

/// One input of a [`DagNode`] and the upstream output feeding it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DagInput {
    /// The input's name.
    pub port: String,
    /// The upstream Node's output that feeds it.
    pub from: PortRef,
}

/// Something about a compiled Node that its author may not expect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "warning", rename_all = "snake_case")]
pub enum CompileWarning {
    /// The Endpoint can't make the primary Format's shape, so it makes the
    /// nearest wider one. Nothing is cropped: the Take is shown letterboxed.
    WiderAspect { asked: Aspect, made: Aspect },
    /// The Endpoint can't make a length as short as asked, in seconds. The
    /// Take is as long as `made`, and so is what is billed.
    LongerDuration { asked: Rational, made: Rational },
    /// The Node's pin goes against this `rule` of the project's Routing
    /// Policy, which would have ruled its Endpoint out, and wins.
    PinAgainstPolicy { rule: RejectionReason },
    /// Without its pin, the Node would go to `best`, whose Job costs `cost`.
    PinAgainstScore { best: EndpointId, cost: Estimate },
    /// The Endpoint its pin keeps the Node to takes no more Jobs from the day
    /// `on`, which is soon. From then on a pin to it doesn't compile.
    PinRetiresSoon {
        on: Date,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replacement: Option<EndpointId>,
    },
    /// None of the pinned Model's Endpoints is eligible, for the reasons in
    /// the Node's `rejected`. The Node allows other Models, so it goes to one
    /// of another.
    OtherModel { pinned: ModelId },
    /// The last Job of the Node that made something ran on the Endpoint
    /// `last`, not on the one chosen now, whose Job costs `cost`. So a new
    /// result may look different. If `last` only stood in for the one chosen
    /// now, and nothing about the Node has changed since, there is no such
    /// warning: a Run finds that result, and makes no new one.
    Rerouted { last: EndpointId, cost: Estimate },
    /// The Endpoint's weights, `size` bytes in all, aren't on this machine. A
    /// new result needs them first.
    FirstDownload { size: u64 },
    /// `provider` lists so much more for the Endpoint than was known that it
    /// may be a mistake. By that the Job would cost `listed`, and not `known`,
    /// so its cost is only a minimum.
    PriceInDoubt {
        provider: ProviderId,
        known: Usd,
        listed: Usd,
    },
    /// The Endpoint makes nothing of this part of the camera wired in.
    CameraLoss { loss: CameraLoss },
    /// The Endpoint takes fewer images than this Character has. It is sent
    /// the first `sent` of them, and not the `left_out` after those.
    ReferencesLeftOut {
        character: CharacterId,
        name: String,
        sent: u32,
        left_out: u32,
    },
    /// The Endpoint takes fewer sounds than this Voice has. It is sent the
    /// first `sent` of them, and not the `left_out` after those.
    VoiceReferencesLeftOut {
        voice: VoiceId,
        name: String,
        sent: u32,
        left_out: u32,
    },
    /// The Voice is bound to a Provider's voice, and the Endpoint can't speak
    /// in that. It goes by the sounds of it, and may sound unlike the lines
    /// that are spoken as it is bound.
    VoiceNotAsBound { voice: VoiceId, name: String },
    /// The Voice is bound to `clone`, which can't be used now. The Endpoint goes
    /// by the sounds of it instead.
    CloneAbsent {
        voice: VoiceId,
        name: String,
        clone: ProviderVoice,
        #[serde(flatten)]
        gap: CloneGap,
    },
    /// The Endpoint takes no seed, so that of the Node has no effect. Another
    /// one still makes a new Take.
    SeedWithoutEffect,
}

/// That `provider` lists more than was known, for a Job that would cost
/// `listed` by that.
pub(crate) fn price_in_doubt(provider: &ProviderId, known: Usd, listed: Usd) -> String {
    format!(
        "{} lists a far higher price than this app knows: the Job would cost ${listed}, \
         not ${known}",
        provider.0
    )
}

impl CompileWarning {
    /// Whether it is good to know and no reason to worry: a result is as good
    /// with it as without.
    pub fn is_a_remark(&self) -> bool {
        matches!(
            self,
            CompileWarning::PinAgainstScore { .. } | CompileWarning::SeedWithoutEffect
        )
    }
}

impl fmt::Display for CompileWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CompileWarning::WiderAspect { asked, made } => write!(
                f,
                "the Endpoint makes {made}, not {asked}: the Take will be letterboxed"
            ),
            CompileWarning::LongerDuration { asked, made } => write!(
                f,
                "the Endpoint makes {}, not {}: the Take will be longer",
                seconds(*made),
                seconds(*asked)
            ),
            CompileWarning::SeedWithoutEffect => {
                f.write_str("the Endpoint takes no seed: the Node's has no effect")
            }
            CompileWarning::PinAgainstPolicy { rule } => {
                write!(f, "the pin goes against the Routing Policy: {rule}")
            }
            CompileWarning::PinAgainstScore { best, cost } => {
                write!(f, "without the pin, {best} would be chosen, for {cost}")
            }
            CompileWarning::PinRetiresSoon { on, replacement } => {
                write!(f, "the pinned Endpoint retires on {on}")?;
                match replacement {
                    Some(replacement) => write!(f, ", replaced by {replacement}"),
                    None => Ok(()),
                }
            }
            CompileWarning::OtherModel { pinned } => write!(
                f,
                "no Endpoint of the pinned Model {} is eligible: another Model is used",
                pinned.0
            ),
            CompileWarning::Rerouted { last, cost } => write!(
                f,
                "its last result came from {last}, not from the Endpoint chosen now, \
                 whose Job costs {cost}"
            ),
            CompileWarning::FirstDownload { size } => write!(
                f,
                "a new result needs the Model first, a download of {}",
                size_in_words(*size)
            ),
            CompileWarning::CameraLoss { loss } => {
                write!(f, "the Endpoint loses this of the camera: {loss}")
            }
            CompileWarning::ReferencesLeftOut {
                name,
                sent,
                left_out,
                ..
            } => write!(
                f,
                "the Endpoint takes only the first {sent} of the images of {name}: \
                 {left_out} left out"
            ),
            CompileWarning::VoiceReferencesLeftOut {
                name,
                sent,
                left_out,
                ..
            } => write!(
                f,
                "the Endpoint takes only the first {sent} of the sounds of the Voice {name}: \
                 {left_out} left out"
            ),
            CompileWarning::VoiceNotAsBound { name, .. } => write!(
                f,
                "the Endpoint goes by the sounds of the Voice {name} and not by the voice it is \
                 bound to, so it may sound unlike it does elsewhere"
            ),
            CompileWarning::CloneAbsent {
                name, clone, gap, ..
            } => write!(
                f,
                "the Voice {name} won't sound like its clone with {}, which can't be used: {gap}",
                clone.provider.0
            ),
            CompileWarning::PriceInDoubt {
                provider,
                known,
                listed,
            } => f.write_str(&price_in_doubt(provider, *known, *listed)),
        }
    }
}

/// One reason a Node Graph doesn't compile. Compile reports all of them at once.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "problem", rename_all = "snake_case")]
pub enum CompileError {
    /// These Nodes feed each other in a cycle.
    #[error("Nodes {} form a cycle", list(nodes))]
    Cycle { nodes: Vec<NodeId> },

    /// No registered Node type has this id.
    #[error("Node {node} has the unknown Node type {node_type:?}")]
    UnknownNodeType { node: NodeId, node_type: NodeTypeId },

    /// A connection feeds an input the Node's type doesn't have.
    #[error("Node {node} has no input {port:?}")]
    UnknownInput { node: NodeId, port: String },

    /// A connection comes from an output the Node's type doesn't have.
    #[error("Node {node} has no output {port:?}")]
    UnknownOutput { node: NodeId, port: String },

    /// An input that isn't optional has no connection.
    #[error("Node {node}'s input {port:?} is not connected")]
    UnconnectedInput { node: NodeId, port: String },

    /// A connection feeds an input from an output of another type.
    #[error("{from} ({from_type}) can't feed {to} ({to_type})")]
    MistypedConnection {
        from: PortRef,
        from_type: PortType,
        to: PortRef,
        to_type: PortType,
    },

    /// A Node is marked as an Output Node, but its type outputs no media.
    #[error("Node {node} is an Output Node but produces no media")]
    OutputNodeNotMedia { node: NodeId },

    /// A Node is marked as an Output Node, but makes a mesh or a splat, which
    /// a Take can't hold.
    #[error(
        "Node {node} is an Output Node but makes 3D media, which is placed in a Set and is no Take"
    )]
    OutputNodeIsThreeD { node: NodeId },

    /// An Output Node of a Cue makes a picture, and a Cue is only heard.
    #[error("Node {node} is an Output Node that makes a picture, and a Cue is audio only")]
    PictureInCue { node: NodeId },

    /// A Node of a Cue reads the Set, which only a Shot has.
    #[error("Node {node} reads a Shot's Set, and a Cue has none")]
    SetInCue { node: NodeId },

    /// A Node makes pictures of a Set that has no visible Set Pieces.
    #[error("Node {node} renders the Shot's Set, and there is nothing in that to be seen")]
    NothingInSet { node: NodeId },

    /// A param is set that the Node's type doesn't take.
    #[error("Node {node} has no param {param:?}")]
    UnknownParam { node: NodeId, param: String },

    /// A param is set to a value of the wrong type.
    #[error("Node {node}'s param {param:?} must be {expected}, not {actual}")]
    MistypedParam {
        node: NodeId,
        param: String,
        expected: ParamKind,
        actual: ParamKind,
    },

    /// Of two params, the one that may not be more than the other is.
    #[error("Node {node}'s param {low:?} is more than its {high:?}")]
    ParamsOutOfOrder {
        node: NodeId,
        low: String,
        high: String,
    },

    /// A param is set to less or more than it may be.
    #[error("Node {node}'s param {param:?} must be {range}")]
    ParamOutOfRange {
        node: NodeId,
        param: String,
        range: ParamRange,
    },

    /// An input that takes audio is fed a video that has no sound, or for the
    /// reason in `note` none that can be read.
    #[error("Node {node}'s input {port:?} is given a video {}", without_sound(note.as_deref()))]
    NoSound {
        node: NodeId,
        port: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },

    /// The Node can't make any sound of what it is given.
    #[error("Node {node} {reason}")]
    NothingToHear { node: NodeId, reason: String },

    /// An Asset param is not set.
    #[error("Node {node}'s param {param:?} names no Asset")]
    NoAsset { node: NodeId, param: String },

    /// A param names an Asset the project doesn't have.
    #[error("Node {node} uses the unknown Asset {asset}")]
    UnknownAsset { node: NodeId, asset: AssetId },
    /// A Node asks for a Character the project doesn't have, such as one that
    /// was deleted.
    #[error("Node {node} uses Character {character}, which does not exist")]
    UnknownCharacter {
        node: NodeId,
        character: CharacterId,
    },
    /// A Node asks for a Character that has no image to recognise it by.
    #[error("Node {node} uses the Character {name}, which has no references")]
    CharacterWithoutReferences {
        node: NodeId,
        character: CharacterId,
        name: String,
    },
    /// A Node that speaks names neither a Voice nor a Character.
    #[error("Node {node} has nobody to speak: choose a Voice or a Character")]
    NoVoiceChosen { node: NodeId },
    /// A Node speaks in a Voice the project doesn't have, such as one that was
    /// deleted.
    #[error("Node {node} speaks in Voice {voice}, which does not exist")]
    UnknownVoice { node: NodeId, voice: VoiceId },
    /// A Node speaks in the Voice of a Character that has none.
    #[error("Node {node} speaks as the Character {name}, which has no Voice")]
    CharacterWithoutVoice {
        node: NodeId,
        character: CharacterId,
        name: String,
    },
    /// A Node speaks in a Voice that no Endpoint could speak in: it has at most
    /// a description.
    #[error(
        "Node {node} speaks in the Voice {name}, which nothing says the sound of: choose a \
         ready-made voice for it or add a recording"
    )]
    VoiceWithoutSound {
        node: NodeId,
        voice: VoiceId,
        name: String,
    },
    /// A video on one of a Node's Control Map inputs ends before the video it
    /// is to steer does.
    #[error("the {kind} map of Node {node} is {}, and the video it is to steer is {}", seconds(*given), seconds(*asked))]
    ControlTooShort {
        node: NodeId,
        kind: ControlKind,
        given: Rational,
        asked: Rational,
    },

    /// The sound that is to go with a video goes on after the video has ended.
    #[error("Node {node} can't use its sound: {}", outlasts_message(*sound, *video))]
    SoundOutlastsVideo {
        node: NodeId,
        sound: Rational,
        video: Rational,
    },

    /// No Endpoint can fulfil the Capability the Node asks for: either none
    /// offers it, or every one that does was ruled out.
    #[error("{}", no_eligible_endpoint(*node, *capability, rejected))]
    NoEligibleEndpoint {
        node: NodeId,
        capability: Capability,
        /// Every Endpoint that offers it, by id, each with the filter that
        /// ruled it out.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rejected: Vec<Rejection>,
    },

    /// The Node is pinned to a Model and allows no other, and none of that
    /// Model's Endpoints can fulfil the Capability it asks for: either none
    /// offers it, or every one that does was ruled out.
    #[error("{}", pinned_model_ruled_out(*node, model, *capability, rejected))]
    PinnedModelRuledOut {
        node: NodeId,
        model: ModelId,
        capability: Capability,
        /// The Model's Endpoints that offer it, by id, each with the filter
        /// that ruled it out.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rejected: Vec<Rejection>,
    },

    /// The Node is pinned to an Endpoint that isn't registered, such as one
    /// that retired long ago.
    #[error("Node {node} is pinned to the unknown Endpoint {endpoint}")]
    UnknownEndpoint { node: NodeId, endpoint: EndpointId },

    /// The Node is pinned to an Endpoint that doesn't offer its Capability.
    #[error("Node {node} is pinned to {endpoint}, which doesn't offer {capability}")]
    PinLacksCapability {
        node: NodeId,
        endpoint: EndpointId,
        capability: Capability,
    },

    /// The Node is pinned to an Endpoint that can't be used, for a reason no
    /// pin wins over. A limit has its own problem, `limit_unmet`.
    #[error("Node {node} is pinned to {endpoint}, which can't be used: {reason}")]
    PinRuledOut {
        node: NodeId,
        endpoint: EndpointId,
        reason: RejectionReason,
    },

    /// The Endpoint chosen for the Node, before it was known how long what it
    /// works from is, can't be used for that. No other is chosen for it, as the
    /// same graph has to ask for the same whether or not that was made before.
    #[error(
        "Node {node} was to use {endpoint}, and what feeds it has been made since: {reason}. {}",
        reason.way_out()
    )]
    ChosenRuledOut {
        node: NodeId,
        endpoint: EndpointId,
        reason: RejectionReason,
    },

    /// Something takes the Word Timings of a Node, and the Endpoint chosen for
    /// it gives none.
    #[error(
        "the word timings of Node {node} are connected, and {endpoint} gives none: \
         have the Node insist on them, or take them from an Alignment Node"
    )]
    NoWordTimings { node: NodeId, endpoint: EndpointId },

    /// The Node is pinned, but its type asks for no Capability.
    #[error("Node {node} is pinned to {endpoint}, but it asks for no Capability")]
    PinWithoutCapability { node: NodeId, endpoint: EndpointId },

    /// The Node is pinned to a Model, but its type asks for no Capability.
    #[error("Node {node} is pinned to the Model {}, but it asks for no Capability", model.0)]
    ModelPinWithoutCapability { node: NodeId, model: ModelId },

    /// Several Endpoints offer the Capability and nothing ranks them. No
    /// longer produced: Routing now ranks them. It stays for clients that
    /// know it.
    #[error(
        "several Endpoints offer {capability} for Node {node}: pin it to one of {}",
        list(endpoints)
    )]
    AmbiguousRouting {
        node: NodeId,
        capability: Capability,
        endpoints: Vec<EndpointId>,
    },

    /// What the Node asks for goes past a limit of the Endpoint it is
    /// pinned to.
    #[error("Node {node} can't use {endpoint}: {unmet}")]
    LimitUnmet {
        node: NodeId,
        endpoint: EndpointId,
        unmet: LimitUnmet,
    },
}

impl CompileError {
    /// The Nodes this problem is about, each once and in id order: where a
    /// client attaches it. A problem that names none is about the Node Graph
    /// as a whole.
    pub fn nodes(&self) -> Vec<NodeId> {
        let mut nodes = match self {
            CompileError::Cycle { nodes } => nodes.clone(),
            CompileError::MistypedConnection { from, to, .. } => vec![from.node, to.node],
            CompileError::UnknownNodeType { node, .. }
            | CompileError::UnknownInput { node, .. }
            | CompileError::UnknownOutput { node, .. }
            | CompileError::UnconnectedInput { node, .. }
            | CompileError::OutputNodeNotMedia { node }
            | CompileError::OutputNodeIsThreeD { node }
            | CompileError::PictureInCue { node }
            | CompileError::SetInCue { node }
            | CompileError::NothingInSet { node }
            | CompileError::UnknownParam { node, .. }
            | CompileError::MistypedParam { node, .. }
            | CompileError::ParamsOutOfOrder { node, .. }
            | CompileError::ParamOutOfRange { node, .. }
            | CompileError::NoSound { node, .. }
            | CompileError::NothingToHear { node, .. }
            | CompileError::NoAsset { node, .. }
            | CompileError::UnknownAsset { node, .. }
            | CompileError::UnknownCharacter { node, .. }
            | CompileError::CharacterWithoutReferences { node, .. }
            | CompileError::NoVoiceChosen { node }
            | CompileError::UnknownVoice { node, .. }
            | CompileError::CharacterWithoutVoice { node, .. }
            | CompileError::VoiceWithoutSound { node, .. }
            | CompileError::ControlTooShort { node, .. }
            | CompileError::SoundOutlastsVideo { node, .. }
            | CompileError::NoEligibleEndpoint { node, .. }
            | CompileError::UnknownEndpoint { node, .. }
            | CompileError::PinLacksCapability { node, .. }
            | CompileError::PinnedModelRuledOut { node, .. }
            | CompileError::PinRuledOut { node, .. }
            | CompileError::ChosenRuledOut { node, .. }
            | CompileError::NoWordTimings { node, .. }
            | CompileError::PinWithoutCapability { node, .. }
            | CompileError::ModelPinWithoutCapability { node, .. }
            | CompileError::AmbiguousRouting { node, .. }
            | CompileError::LimitUnmet { node, .. } => vec![*node],
        };
        nodes.sort();
        nodes.dedup();
        nodes
    }

    /// The Endpoints that were ruled out, if this problem lists them.
    pub fn rejected(&self) -> &[Rejection] {
        match self {
            CompileError::NoEligibleEndpoint { rejected, .. }
            | CompileError::PinnedModelRuledOut { rejected, .. } => rejected,
            _ => &[],
        }
    }

    /// The problem in one sentence, without the Endpoints that were ruled
    /// out, for a client that lists [`CompileError::rejected`] itself.
    pub fn in_short(&self) -> String {
        match self {
            CompileError::NoEligibleEndpoint {
                node, capability, ..
            } if !self.rejected().is_empty() => all_ruled_out(*node, *capability),
            CompileError::PinnedModelRuledOut { node, model, .. }
                if !self.rejected().is_empty() =>
            {
                model_all_ruled_out(*node, model)
            }
            other => other.to_string(),
        }
    }
}

fn all_ruled_out(node: NodeId, capability: Capability) -> String {
    format!("every Endpoint that offers {capability} is ruled out for Node {node}")
}

fn model_all_ruled_out(node: NodeId, model: &ModelId) -> String {
    let model = &model.0;
    format!("Node {node} is pinned to the Model {model}, whose Endpoints are all ruled out")
}

fn no_eligible_endpoint(node: NodeId, capability: Capability, rejected: &[Rejection]) -> String {
    if rejected.is_empty() {
        return format!("no Endpoint offers {capability} for Node {node}");
    }
    let short = all_ruled_out(node, capability);
    format!("{short}: {}", reasons(rejected))
}

fn pinned_model_ruled_out(
    node: NodeId,
    model: &ModelId,
    capability: Capability,
    rejected: &[Rejection],
) -> String {
    if rejected.is_empty() {
        return format!(
            "Node {node} is pinned to the Model {}, of which no Endpoint offers {capability}",
            model.0
        );
    }
    let short = model_all_ruled_out(node, model);
    format!("{short}: {}", reasons(rejected))
}

/// Why each of `rejected` was ruled out, in words.
pub(crate) fn reasons(rejected: &[Rejection]) -> String {
    let reasons: Vec<String> = rejected.iter().map(ToString::to_string).collect();
    reasons.join("; ")
}

fn list(items: &[impl fmt::Display]) -> String {
    items
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Compiles the Node Graph of `owner` in `project`, as of `revision`, routed
/// by the project's Routing Policy under `circumstances`. Fails with
/// [`Error::GraphInvalid`] listing every problem, or if there is no such `owner`.
/// Runs nothing.
pub fn compile(
    project: &Project,
    owner: Owner,
    revision: Revision,
    node_types: &NodeRegistry,
    endpoints: &[EndpointDescriptor],
    circumstances: &Circumstances,
) -> Result<ExecutionDag, Error> {
    compile_asking(
        project,
        owner,
        revision,
        node_types,
        endpoints,
        circumstances,
        &|_, _| None,
    )
    .map(|(dag, _)| dag)
}

/// What a Node made before.
pub(crate) struct Earlier {
    /// What its media is like, if it made any.
    pub(crate) media: Option<MediaSpec>,
}

/// Finds what a Node made before under its key, if that may still be taken for
/// what the Nodes now ask Routing for.
pub(crate) type MadeBefore<'a> = &'a dyn Fn(&DagNode, &Asks) -> Option<Earlier>;

/// [`compile`], with what each Node asked Routing for, to ask it again once
/// the Endpoint chosen has failed.
///
/// A length that only what was `made_before` tells changes what Jobs cost and
/// whether they can be done at all. It changes no key, no request and no choice
/// of an Endpoint: those are the same whether or not a cache has it.
pub(crate) fn compile_asking(
    project: &Project,
    owner: Owner,
    revision: Revision,
    node_types: &NodeRegistry,
    endpoints: &[EndpointDescriptor],
    circumstances: &Circumstances,
    made_before: MadeBefore<'_>,
) -> Result<(ExecutionDag, Asks), Error> {
    let compiler = || Compiler::new(project, owner, node_types, endpoints, circumstances);
    let Pass {
        mut nodes,
        mut asks,
        open,
    } = compiler()?.pass()?;
    let known = Known::of(&nodes, &asks, &open, made_before);
    if !known.measured.is_empty() {
        let again = compiler()?.knowing(known).pass()?;
        for (node, again) in nodes.iter_mut().zip(again.nodes) {
            debug_assert_eq!(node.key, again.key, "what is cached decides no key");
            (node.cost, node.sound_length) = (again.cost, again.sound_length);
        }
        asks = again.asks;
    }
    let cost = full_cost(&nodes);
    let dag = ExecutionDag {
        owner,
        revision,
        nodes,
        cost,
        est_cost_usd: cost.usd.as_f32(),
    };
    Ok((dag, asks))
}

/// What compiling every Node of a graph once comes to.
struct Pass {
    nodes: Vec<DagNode>,
    asks: Asks,
    /// Those that feed a sound, a picture of an unknown size, or a video of an
    /// unknown length or whose sound nothing is known of, to another.
    open: BTreeSet<NodeId>,
}

/// What a first [`Pass`] leaves for a second.
#[derive(Default)]
struct Known {
    /// What the Nodes it left open made before.
    measured: BTreeMap<NodeId, MediaSpec>,
    /// The Endpoint chosen for each Node that has a Job. It stays.
    settled: BTreeMap<NodeId, Settled>,
}

/// An Endpoint that a first [`Pass`] chose for a Node.
struct Settled {
    endpoint: EndpointDescriptor,
    /// Whether what the Node makes is there already, so that there is nothing
    /// left to pay for.
    is_made: bool,
}

impl Known {
    fn of(
        nodes: &[DagNode],
        asks: &Asks,
        open: &BTreeSet<NodeId>,
        made_before: MadeBefore<'_>,
    ) -> Known {
        let open = nodes.iter().filter(|node| open.contains(&node.id));
        let measured = open.filter_map(|node| Some((node.id, made_before(node, asks)?.media?)));
        let measured: BTreeMap<NodeId, MediaSpec> = measured.collect();
        if measured.is_empty() {
            return Known::default();
        }
        let settled = nodes.iter().filter_map(|node| {
            let settled = Settled {
                endpoint: node.endpoint.clone()?,
                is_made: made_before(node, asks).is_some(),
            };
            Some((node.id, settled))
        });
        Known {
            settled: settled.collect(),
            measured,
        }
    }
}

/// What `node` of `owner` may be pinned to, given all it asks for: how long, at
/// what resolution and of which inputs. It need not compile, and neither need
/// the rest of the graph: what can't be known for that is left open. A Node
/// that asks for no Capability has nothing to be pinned to. What the Nodes that
/// feed it have `made_before` says how long that is, if nothing else does.
pub(crate) fn choices(
    project: &Project,
    owner: Owner,
    node: NodeId,
    node_types: &NodeRegistry,
    endpoints: &[EndpointDescriptor],
    circumstances: &Circumstances,
    made_before: MadeBefore<'_>,
) -> Result<(Vec<EndpointChoice>, Vec<ModelChoice>), Error> {
    let new = || Compiler::new(project, owner, node_types, endpoints, circumstances);
    // Without a key for every Node there is nothing to look up.
    let known = match new()?.pass() {
        Ok(pass) => Known::of(&pass.nodes, &pass.asks, &pass.open, made_before),
        Err(_) => Known::default(),
    };
    let mut compiler = new()?.knowing(known);
    let graph = compiler.graph;
    let asking = graph.node(node).ok_or(Error::NodeNotFound { node })?;
    let node_type = node_types.get(&asking.node_type);
    let Some((node_type, capability)) = node_type.and_then(|t| Some((t, t.capability?))) else {
        return Ok(Default::default());
    };
    // What feeds the Node decides how large and long its inputs are.
    let before = topological_order(graph).unwrap_or_default().into_iter();
    for id in before.take_while(|id| *id != node) {
        graph.node(id).and_then(|node| compiler.node(node));
    }
    let inputs = compiler.inputs(asking, node_type);
    let params = compiler.params(asking, node_type, &inputs);
    let characters = compiler.characters(node, &params);
    let voice = compiler.voice(node, &params);
    let heard = compiler.heard(node, node_type, &inputs);
    let media = Fed {
        inputs: &inputs,
        heard: &heard,
    };
    let mut wishes = compiler.wishes(capability, &params, media, &characters, voice.as_ref());
    // Whatever gives none is no choice, as it wouldn't compile.
    compiler.insist_if_taken(node, node_type, &mut wishes);
    Ok(compiler.router.choices(capability, &wishes))
}

/// Compiles one Node at a time, each after the Nodes that feed it, collecting
/// every problem it finds.
struct Compiler<'a> {
    project: &'a Project,
    owner: Owner,
    graph: &'a NodeGraph,
    /// The Shot's resolved Set, for the Nodes that read it. A Cue has no Set.
    set: Option<ResolvedSet>,
    /// The Shot's virtual camera.
    camera: Option<&'a CameraPath>,
    node_types: &'a NodeRegistry,
    router: Router<'a>,
    /// How large and long what each Node so far makes is, where that is
    /// known: an Asset source's is its Asset's, and a generation Node's is
    /// what its Endpoint will be asked for. Any other Node may change what
    /// it is given, so only what its Executor says of a sound is known. In a
    /// second pass, what a Node made before comes first.
    made: BTreeMap<NodeId, Extent>,
    /// What is known of the sound that each Node so far makes, or made before
    /// if this is a second pass. That of a video has a length of its own.
    sounds: BTreeMap<NodeId, KnownSound>,
    /// The text that each Node so far puts out, where that is known.
    texts: BTreeMap<NodeId, String>,
    /// The Nodes so far whose outputs derive from the user's media.
    user_media: BTreeSet<NodeId>,
    /// What each Node so far asked Routing for.
    asks: Asks,
    /// What an earlier pass found out.
    known: Known,
    errors: Vec<CompileError>,
}

/// What the cache knows the outputs of the Nodes so far by.
#[derive(Debug, Default)]
struct Keys {
    nodes: BTreeMap<NodeId, CacheKey>,
    /// Those of outputs that hold less than their Node is keyed by.
    outputs: BTreeMap<PortRef, CacheKey>,
}

impl Keys {
    /// Adds the keys of `node`, which has its own by now.
    ///
    /// The camera of a Set is keyed without the rest of the Set, so that what
    /// was made by the camera alone isn't paid for again once something else
    /// in the Set changes (ADR-0024).
    fn insert(&mut self, node: &DagNode, node_type: Option<&NodeTypeDescriptor>) {
        self.nodes.insert(node.id, node.key);
        let (Some(set), Some(node_type)) = (&node.set, node_type) else {
            return;
        };
        let by_camera = DagNode {
            set: Some(set.camera_only()),
            ..node.clone()
        };
        let key = by_camera.content_key(Some(node_type), self);
        let cameras = node_type
            .outputs
            .iter()
            .filter(|p| p.ty == PortType::Camera);
        let cameras = cameras.map(|port| (PortRef::new(node.id, &port.name), key));
        self.outputs.extend(cameras);
    }

    fn of(&self, output: &PortRef) -> Option<&CacheKey> {
        (self.outputs.get(output)).or_else(|| self.nodes.get(&output.node))
    }
}

/// What a Node is fed.
#[derive(Clone, Copy)]
struct Fed<'a> {
    inputs: &'a [DagInput],
    /// How long the sound is on those that take audio.
    heard: &'a SoundLengths,
}

/// What is known of a sound before it is made.
#[derive(Debug, Clone, PartialEq, Eq)]
enum KnownSound {
    /// A video that has none, or for the reason in `note` none that can be
    /// read.
    Silent { note: Option<String> },
    /// This many seconds of it.
    Lasts(Rational),
}

impl KnownSound {
    /// That of media which exists.
    fn of(spec: &MediaSpec) -> Option<KnownSound> {
        match spec {
            MediaSpec::Video(VideoSpec {
                sound: Some(VideoSound::Silent { note }),
                ..
            }) => Some(KnownSound::Silent { note: note.clone() }),
            spec => Some(KnownSound::Lasts(spec.sound()?.duration)),
        }
    }
}

impl<'a> Compiler<'a> {
    fn new(
        project: &'a Project,
        owner: Owner,
        node_types: &'a NodeRegistry,
        endpoints: &'a [EndpointDescriptor],
        circumstances: &'a Circumstances,
    ) -> Result<Compiler<'a>, Error> {
        let owned = project.owned(owner)?;
        Ok(Compiler {
            project,
            owner,
            graph: owned.graph,
            set: owner
                .shot()
                .map(|shot| project.resolved_set(shot))
                .transpose()?,
            camera: owned.set.map(|set| &set.camera),
            node_types,
            router: Router {
                policy: &project.routing_policy,
                endpoints,
                circumstances,
            },
            made: BTreeMap::new(),
            sounds: BTreeMap::new(),
            texts: BTreeMap::new(),
            user_media: BTreeSet::new(),
            asks: Asks::default(),
            known: Known::default(),
            errors: Vec::new(),
        })
    }

    fn knowing(self, known: Known) -> Compiler<'a> {
        Compiler { known, ..self }
    }

    /// Compiles every Node, and fails with all that is wrong with the graph.
    fn pass(mut self) -> Result<Pass, Error> {
        let (graph, node_types) = (self.graph, self.node_types);
        let (order, cycles) = match topological_order(graph) {
            Ok(order) => (order, Vec::new()),
            // In any order: it won't compile, but what else is wrong is said
            // too.
            Err(cycles) => (graph.nodes.iter().map(|node| node.id).collect(), cycles),
        };
        let mut nodes: Vec<DagNode> = order
            .into_iter()
            .filter_map(|id| self.node(graph.node(id)?))
            .collect();
        let open = self.open();
        let Compiler {
            mut asks,
            mut errors,
            project,
            owner,
            ..
        } = self;
        errors.extend(connection_errors(graph, node_types, &project.assets));
        errors.extend(
            cycles
                .into_iter()
                .map(|nodes| CompileError::Cycle { nodes }),
        );
        if !errors.is_empty() {
            return Err(Error::GraphInvalid { owner, errors });
        }
        let mut keys = Keys::default();
        for node in &mut nodes {
            // Topological order: every upstream key is already known.
            let node_type = node_types.get(&node.node_type);
            node.key = node.content_key(node_type, &keys);
            keys.insert(node, node_type);
            if let Some(ask) = asks.0.get_mut(&node.id) {
                ask.key = node.key;
            }
        }
        Ok(Pass { nodes, asks, open })
    }

    /// The Nodes that [`Pass::open`] says.
    fn open(&self) -> BTreeSet<NodeId> {
        let is_open = |from: &PortRef| {
            let made = self.made.get(&from.node);
            match self.output_type(from) {
                Some(PortType::Audio) => {
                    made.and_then(|made| made.duration).is_none()
                        || !self.sounds.contains_key(&from.node)
                }
                Some(PortType::Video) => {
                    made.and_then(|made| made.duration).is_none()
                        || made.and_then(|made| made.frame_size).is_none()
                        || !self.sounds.contains_key(&from.node)
                }
                Some(PortType::Image) => made.and_then(|made| made.frame_size).is_none(),
                _ => false,
            }
        };
        let fed = self.graph.connections.iter().map(|c| &c.from);
        fed.filter(|from| is_open(from))
            .map(|from| from.node)
            .collect()
    }

    /// The Node's DAG form, or `None` if its type is unknown. Its other
    /// problems are recorded, and its DAG form is then never used.
    fn node(&mut self, node: &Node) -> Option<DagNode> {
        let Some(node_type) = self.node_types.get(&node.node_type) else {
            self.errors.push(CompileError::UnknownNodeType {
                node: node.id,
                node_type: node.node_type.clone(),
            });
            return None;
        };
        if node.output {
            let is_deliverable = |port: &PortDecl| {
                let made = self.output_type(&PortRef::new(node.id, &port.name));
                made.is_some_and(PortType::is_deliverable)
            };
            if !node_type.outputs.iter().any(|p| p.ty.is_media()) {
                self.errors
                    .push(CompileError::OutputNodeNotMedia { node: node.id });
            } else if !node_type.outputs.iter().any(is_deliverable) {
                self.errors
                    .push(CompileError::OutputNodeIsThreeD { node: node.id });
            }
        }
        if self.owner.cue().is_some() {
            let has_picture = |port: &PortDecl| {
                let made = self.output_type(&PortRef::new(node.id, &port.name));
                made.and_then(kind).is_some_and(MediaKind::has_picture)
            };
            if node.output && node_type.outputs.iter().any(has_picture) {
                self.errors
                    .push(CompileError::PictureInCue { node: node.id });
            }
            if node_type.reads_set {
                self.errors.push(CompileError::SetInCue { node: node.id });
            }
        }
        let inputs = self.inputs(node, node_type);
        let mut params = self.params(node, node_type, &inputs);
        let assets = self.assets(node.id, &params);
        if let Some(param) = node_type.source_param() {
            if let Some(source) = assets.get(param) {
                self.made.insert(node.id, Extent::of(&source.spec));
                let sound = KnownSound::of(&source.spec);
                self.sounds.extend(sound.map(|sound| (node.id, sound)));
            }
        } else if node_type.outputs.iter().any(|p| p.ty == PortType::Frames) {
            // Drawn frame by frame, so nothing is heard on it.
            let silent = KnownSound::Silent { note: None };
            self.sounds.insert(node.id, silent);
        }
        self.look_through_the_camera(&mut params);
        // The Set that it renders, whose media it then works from.
        let rendered = inputs.iter().any(|input| node_type.takes_set(&input.port));
        let rendered = self.set.clone().filter(|_| rendered);
        if let Some(set) = &rendered {
            self.render(node, node_type, set, &mut params);
        }
        let heard = self.heard(node.id, node_type, &inputs);
        let mut characters = self.characters(node.id, &params);
        let offered = self.voice(node.id, &params);
        let mut voice = None;
        let derived = |input: &&DagInput| self.user_media.contains(&input.from.node);
        let is_media = |input: &DagInput| {
            let port = node_type.input(&input.port);
            port.is_some_and(PortType::is_media)
        };
        let mut takes_user_media = inputs.iter().filter(derived).any(is_media);
        let mut makes_user_media = inputs.iter().any(|input| derived(&input));
        let (mut endpoint, mut cost, mut camera) = (None, None, None);
        let (mut warnings, mut rejected) = (Vec::new(), Vec::new());
        let mut wished = None;
        if let Some(capability) = node_type.capability {
            let media = Fed {
                inputs: &inputs,
                heard: &heard,
            };
            let mut wishes = self.wishes(capability, &params, media, &characters, offered.as_ref());
            self.check_lengths(node.id, &mut wishes);
            if capability == Capability::LipSync {
                self.check_sound(node.id, &heard, wishes.source.duration);
            }
            self.check_text(node.id, capability, &inputs);
            if capability == Capability::TextToSpeech {
                // As it is sent, so that the key tells no two apart that
                // aren't.
                let language = spoken_language(&params).unwrap_or_default().to_owned();
                params.insert(LANGUAGE_PARAM.to_owned(), ParamValue::Text(language));
            }
            wished = Some((capability, wishes));
        }
        if let Some((capability, mut wishes)) = wished {
            if let Some(routed) = self.choose(node, capability, &wishes) {
                if wishes.driving_audio {
                    self.check_sound(node.id, &heard, routed.quote.fitted.duration);
                }
                // Only now, so that the user is told of it, and still before a
                // fallback is sought, which has to give them too.
                if self.insist_if_taken(node.id, node_type, &mut wishes) {
                    if !routed.endpoint.limits.speech.words {
                        self.errors.push(CompileError::NoWordTimings {
                            node: node.id,
                            endpoint: routed.endpoint.id.clone(),
                        });
                    }
                    params.insert(WORDS_PARAM.to_owned(), ParamValue::Bool(true));
                }
                character_lock::send(&mut characters, &routed.quote.fitted.references);
                let fitted = routed.quote.fitted.voice.as_ref();
                let told = offered.zip(fitted);
                let told = told.map(|(offered, fitted)| offered.told(fitted));
                let (told, of_voice) = told.unzip();
                voice = told;
                self.ask(node, capability, wishes, &routed.quote, &inputs);
                self.made.insert(node.id, routed.quote.made);
                self.resolve(capability, &routed.quote.fitted, &mut params);
                let seedless = capability.goes_by_seed() && !routed.endpoint.takes_seed;
                endpoint = Some(routed.endpoint);
                cost = Some(routed.quote.cost);
                camera = routed.quote.fitted.camera;
                warnings = routed.quote.fitted.warnings;
                warnings.extend(of_voice.into_iter().flatten());
                warnings.extend(seedless.then_some(CompileWarning::SeedWithoutEffect));
                warnings.extend(routed.warnings);
                rejected = routed.rejected;
            } else if wishes.driving_audio {
                self.check_sound(node.id, &heard, wishes.duration);
            }
        }
        if let Some(executor) = self.node_types.executor(&node.node_type) {
            let text = executor.text(&params);
            self.texts.extend(text.map(|text| (node.id, text)));
            match executor.sound_length(&params, &heard) {
                Ok(Some(length)) => {
                    self.sounds.insert(node.id, KnownSound::Lasts(length));
                    let made = self.made.entry(node.id).or_default();
                    made.duration = Some(length);
                }
                Ok(None) => {}
                Err(reason) => self.errors.push(CompileError::NothingToHear {
                    node: node.id,
                    reason,
                }),
            }
        }
        self.measure(node.id);
        let given = self.given(&params, &characters, voice.as_ref(), rendered.as_ref());
        let made_from = made_with::each_once(given.iter().flat_map(|asset| &asset.made_with));
        if given.iter().any(|asset| asset.user_media) {
            (takes_user_media, makes_user_media) = (true, true);
        }
        if makes_user_media {
            self.user_media.insert(node.id);
        }
        if let (None, Some(pin)) = (node_type.capability, &node.pin) {
            let (node, pin) = (node.id, pin.clone());
            self.errors.push(match pin {
                NodePin::Endpoint(endpoint) => {
                    CompileError::PinWithoutCapability { node, endpoint }
                }
                NodePin::Model { model } => CompileError::ModelPinWithoutCapability { node, model },
            });
        }
        Some(DagNode {
            id: node.id,
            node_type: node.node_type.clone(),
            version: node_type.version,
            params,
            assets,
            set: self.set.clone().filter(|_| node_type.reads_set),
            seed: node.seed,
            endpoint,
            cost,
            camera,
            characters,
            voice,
            takes_user_media,
            makes_user_media,
            made_from,
            warnings,
            rejected,
            sound_length: match self.sounds.get(&node.id) {
                Some(KnownSound::Lasts(length)) => Some(*length),
                Some(KnownSound::Silent { .. }) | None => None,
            },
            inputs,
            output: node.output,
            // Set once every upstream key is known.
            key: CacheKey(BlobHash::of(&[])),
        })
    }

    /// Puts the lens and the focus of the camera in those of `params` that leave them
    /// to it. Of another sensor than a 36×24 mm one it is the focal length that sees as
    /// much of the world in the primary Format.
    fn look_through_the_camera(&self, params: &mut BTreeMap<String, ParamValue>) {
        let first = self.camera.and_then(|path| path.keys().first());
        let camera = first.map(|key| key.camera).unwrap_or_default();
        let usual = Camera {
            sensor: Sensor::FULL_FRAME,
            ..camera
        };
        let framed = |camera: Camera| camera.framed(self.project.primary_format)[0];
        let larger = framed(usual) / framed(camera);
        let focal_length = Millionths::new(camera.focal_length.value() * larger);
        let automatic = [
            (FOCAL_LENGTH_PARAM, focal_length.unwrap_or(Millionths::MAX)),
            (SUBJECT_DISTANCE_PARAM, camera.focus_distance),
        ];
        for (name, value) in automatic {
            if let Some(ParamValue::Number(number)) = params.get_mut(name)
                && *number == Millionths::ZERO
            {
                *number = value;
            }
        }
    }

    /// Settles how large and long what `node` makes of `set` is, by its `params`. They
    /// then say the frame size, and not what was chosen for it.
    fn render(
        &mut self,
        node: &Node,
        node_type: &NodeTypeDescriptor,
        set: &ResolvedSet,
        params: &mut BTreeMap<String, ParamValue>,
    ) {
        let mut used: BTreeSet<&str> = self
            .graph
            .connections
            .iter()
            .filter(|wire| wire.from.node == node.id)
            .map(|wire| wire.from.port.as_str())
            .collect();
        if node.output || used.is_empty() {
            used.extend(node_type.outputs.iter().map(|port| port.name.as_str()));
        }
        let needs_pieces = used.iter().any(|&port| port != "guide");
        let empty = set.set_pieces.is_empty() && (needs_pieces || set.environment.is_none());
        if empty {
            self.errors
                .push(CompileError::NothingInSet { node: node.id });
        }
        let choice = match params.remove(RESOLUTION_PARAM) {
            Some(ParamValue::Resolution(choice)) => choice,
            _ => ResolutionChoice::Auto,
        };
        let size = scaled_down(self.project.primary_format, choice);
        params.insert(FRAME_SIZE_PARAM.to_owned(), ParamValue::FrameSize(size));
        let number = |name| match params.get(name) {
            Some(ParamValue::Rational(number)) => Some(*number),
            _ => None,
        };
        let (asked, rate) = (number(DURATION_PARAM), number(FRAME_RATE_PARAM));
        let frames = asked
            .zip(rate)
            .and_then(|(asked, rate)| asked.frames_at(rate));
        let frame = rate.and_then(Rational::recip);
        let length = |frames: u32| frame?.checked_mul(Rational::whole(frames.into()));
        let made = Extent {
            frame_size: Some(size),
            duration: frames.and_then(length),
            frames: frames.map(u64::from),
            ..Extent::default()
        };
        self.made.insert(node.id, made);
        let silent = KnownSound::Silent { note: None };
        self.sounds.insert(node.id, silent);
    }

    /// How long the sound on each of `inputs` that take audio is, as far as
    /// known. One fed a video that has none is recorded.
    fn heard(
        &mut self,
        node: NodeId,
        node_type: &NodeTypeDescriptor,
        inputs: &[DagInput],
    ) -> SoundLengths {
        let mut heard = SoundLengths::new();
        for input in inputs {
            if node_type.input(&input.port) != Some(PortType::Audio) {
                continue;
            }
            let length = match self.sounds.get(&input.from.node) {
                Some(KnownSound::Lasts(length)) => Some(*length),
                // A still that is given instead is an error already.
                Some(KnownSound::Silent { note }) if self.is_video(&input.from) => {
                    self.errors.push(CompileError::NoSound {
                        node,
                        port: input.port.clone(),
                        note: note.clone(),
                    });
                    None
                }
                Some(KnownSound::Silent { .. }) => None,
                None => None,
            };
            heard.insert(input.port.clone(), length);
        }
        heard
    }

    /// Has the `wishes` of `node`, if it speaks, insist on the Word Timings that
    /// something takes from it. Returns whether something does.
    fn insist_if_taken(
        &self,
        node: NodeId,
        node_type: &NodeTypeDescriptor,
        wishes: &mut Wishes,
    ) -> bool {
        let Some(speech) = &mut wishes.speech else {
            return false;
        };
        let mut from = self.graph.connections.iter().map(|c| &c.from);
        let taken = from
            .any(|from| from.node == node && node_type.output(&from.port) == Some(PortType::Words));
        speech.words |= taken;
        taken
    }

    fn is_video(&self, output: &PortRef) -> bool {
        self.output_type(output) == Some(PortType::Video)
    }

    /// [`NodeGraph::output_type`] among the types and Assets there are.
    fn output_type(&self, output: &PortRef) -> Option<PortType> {
        let types = |id: &NodeTypeId| self.node_types.get(id);
        (self.graph).output_type(output, types, &self.project.assets)
    }

    /// The type's defaults, overlaid with the params set on the Node, but none
    /// of an input that isn't among the `inputs` connected.
    fn params(
        &mut self,
        node: &Node,
        node_type: &NodeTypeDescriptor,
        inputs: &[DagInput],
    ) -> BTreeMap<String, ParamValue> {
        let mut params = node_type.params.clone();
        for (param, value) in &node.params {
            match node_type.param_kind(param) {
                None => self.errors.push(CompileError::UnknownParam {
                    node: node.id,
                    param: param.clone(),
                }),
                Some(expected) if expected != value.kind() => {
                    // Its default stands for nothing to check further.
                    if expected == ParamKind::Asset {
                        params.remove(param);
                    }
                    self.errors.push(CompileError::MistypedParam {
                        node: node.id,
                        param: param.clone(),
                        expected,
                        actual: value.kind(),
                    })
                }
                Some(_) => {
                    params.insert(param.clone(), value.clone());
                }
            }
        }
        for port in &node_type.inputs {
            if !inputs.iter().any(|input| input.port == port.name) {
                params.retain(|name, _| !port.params.contains(name));
            }
        }
        for (param, range) in &node_type.ranges {
            if params.get(param).is_some_and(|value| !range.holds(value)) {
                self.errors.push(CompileError::ParamOutOfRange {
                    node: node.id,
                    param: param.clone(),
                    range: range.clone(),
                });
            }
        }
        for [low, high] in &node_type.ordered_params {
            if let (Some(ParamValue::Number(first)), Some(ParamValue::Number(second))) =
                (params.get(low), params.get(high))
                && first > second
            {
                self.errors.push(CompileError::ParamsOutOfOrder {
                    node: node.id,
                    low: low.clone(),
                    high: high.clone(),
                });
            }
        }
        params
    }

    /// Takes what `node` made before for how large and long that is, as the
    /// Nodes it feeds are given that very media. It may be a little longer than
    /// was asked for.
    fn measure(&mut self, node: NodeId) {
        let Some(spec) = self.known.measured.get(&node) else {
            return;
        };
        let measured = Extent::of(spec);
        let made = self.made.entry(node).or_default();
        made.frame_size = measured.frame_size.or(made.frame_size);
        made.duration = measured.duration.or(made.duration);
        made.frames = measured.frames.or(made.frames);
        let sound = KnownSound::of(spec);
        self.sounds.extend(sound.map(|sound| (node, sound)));
    }

    /// The Endpoint that an earlier pass chose for `node`, or else the one that
    /// Routing chooses.
    fn choose(&mut self, node: &Node, capability: Capability, wishes: &Wishes) -> Option<Routed> {
        let Some(settled) = self.known.settled.get(&node.id) else {
            return self.route(node, capability, wishes);
        };
        let Settled { endpoint, is_made } = settled;
        // The project's cap is on what Jobs cost, and this one is over.
        let accepted = *is_made || node.pin.as_ref().is_some_and(|pin| pin.covers(endpoint));
        let routed = self.router.hold(endpoint, accepted, wishes);
        routed
            .map_err(|reason| {
                let (node, endpoint) = (node.id, endpoint.id.clone());
                self.errors.push(CompileError::ChosenRuledOut {
                    node,
                    endpoint,
                    reason,
                });
            })
            .ok()
    }

    /// The Endpoint Routing chooses for `node`, which asks for `capability`.
    /// Why there is none is recorded.
    fn route(&mut self, node: &Node, capability: Capability, wishes: &Wishes) -> Option<Routed> {
        let (pin, others) = (node.pin.as_ref(), node.allow_other_models);
        let routed = self.router.route(capability, pin, others, wishes);
        routed
            .map_err(|error| {
                self.errors.push(routing_error(node.id, capability, error));
            })
            .ok()
    }

    /// Notes what `node` asked for with `wishes` and got a `quote` for, and
    /// that the Nodes that feed its `inputs` settled that, as far as they did.
    /// Its key covers the images of its Characters that are sent and no
    /// others, and only what is told of its Voice, so another Endpoint is asked
    /// with those alone.
    fn ask(
        &mut self,
        node: &Node,
        capability: Capability,
        mut wishes: Wishes,
        quote: &Quote,
        inputs: &[DagInput],
    ) {
        for (wish, &sent) in wishes.characters.iter_mut().zip(&quote.fitted.references) {
            wish.images = wish.images.map(|_| sent);
        }
        let voice = wishes
            .speech
            .as_mut()
            .and_then(|speech| speech.voice.as_mut());
        if let Some((wish, chosen)) = voice.zip(quote.fitted.voice.as_ref()) {
            wish.settle(chosen);
        }
        let source = wishes.source;
        // What is made in 3D has no size in pixels to take from its pictures.
        let is_as_large = wishes.frame_size.is_none()
            && wishes.three_d.is_none()
            && (source.frame_size.is_some() || !wishes.pictures.is_empty());
        let is_as_long = wishes.duration.is_none() && source.duration.is_some();
        if is_as_large || is_as_long {
            let node_type = self.node_types.get(&node.node_type);
            let is_sound = |input: &DagInput| {
                let port = node_type.and_then(|node_type| node_type.input(&input.port));
                port == Some(PortType::Audio)
            };
            for input in inputs {
                let sound = is_sound(input);
                if capability.fills_up_its_sound() && sound {
                    continue;
                }
                let by_picture = is_as_large && !sound;
                if !by_picture && !is_as_long {
                    continue;
                }
                if let Some(ask) = self.asks.0.get_mut(&input.from.node) {
                    let fed = fallback::Fed {
                        node: node.id,
                        by_picture,
                    };
                    let known = ask.feeds.get_or_insert(fed);
                    if fed.by_picture && !known.by_picture {
                        *known = fed;
                    }
                }
            }
        }
        let ask = Ask {
            // Set once every upstream key is known.
            key: CacheKey(BlobHash::of(&[])),
            capability,
            pin: node.pin.clone(),
            allow_other_models: node.allow_other_models,
            wishes,
            made: quote.made,
            feeds: None,
        };
        self.asks.0.insert(node.id, ask);
    }

    /// Replaces what a generation Node's `params` ask for with what was
    /// `fitted` to its Endpoint, so that its cache key says what it makes. So
    /// does the Edit Rate of a Node that makes video. A still has no rate, so
    /// its key has none: projects of any Edit Rate share it.
    fn resolve(
        &self,
        capability: Capability,
        fitted: &Fitted,
        params: &mut BTreeMap<String, ParamValue>,
    ) {
        resolve_fitted(fitted, params);
        let edit_rate = match capability {
            Capability::TextToVideo | Capability::ImageToVideo => Some(self.project.edit_rate),
            Capability::TextToImage
            | Capability::TextToSoundEffect
            | Capability::TextToMusic
            | Capability::VideoToAudio
            | Capability::LipSync
            | Capability::TalkingVideo
            | Capability::ImageTo3D
            | Capability::TextToSpeech
            | Capability::VoiceClone
            | Capability::Alignment
            | Capability::DepthEstimation
            | Capability::FaceDetection
            | Capability::FaceEmbedding
            | Capability::PoseEstimation => None,
        };
        let edit_rate = edit_rate.map(ParamValue::EditRate);
        params.extend(edit_rate.map(|rate| (EDIT_RATE_PARAM.to_owned(), rate)));
    }

    /// What a Node that asks for `capability` wants of its Endpoint, by its
    /// `params`, by what feeds its `inputs`, by its `characters` and by its
    /// `voice`.
    fn wishes(
        &self,
        capability: Capability,
        params: &BTreeMap<String, ParamValue>,
        Fed { inputs, heard }: Fed<'_>,
        characters: &[DagCharacter],
        voice: Option<&VoiceOnOffer>,
    ) -> Wishes {
        let is_a_map = |input: &&DagInput| ControlKind::of_input(&input.port).is_some();
        let (maps, others): (Vec<_>, Vec<_>) = inputs.iter().partition(is_a_map);
        let media: Vec<(PortType, Extent)> = others
            .into_iter()
            .filter_map(|input| {
                if let Some(&duration) = heard.get(&input.port) {
                    // Of a video only the sound is used.
                    let sound = Extent {
                        duration,
                        ..Extent::default()
                    };
                    return Some((PortType::Audio, sound));
                }
                let types = |id: &NodeTypeId| self.node_types.get(id);
                let port = (self.graph).output_type(&input.from, types, &self.project.assets)?;
                let made = self.made.get(&input.from.node).copied();
                let made = made.unwrap_or_default();
                port.is_media().then_some((port, made))
            })
            .collect();
        let controls = maps.into_iter().filter_map(|input| {
            let kind = ControlKind::of_input(&input.port)?;
            let strength = match params.get(kind.strength_param()) {
                Some(ParamValue::Strength(strength)) => *strength,
                _ => Strength::Auto,
            };
            let is_still = capability == Capability::TextToImage;
            let made = self.made.get(&input.from.node);
            Some(ControlWish {
                kind,
                media: match is_still {
                    true => MediaKind::Image,
                    false => MediaKind::Video,
                },
                strength,
                length: made.and_then(|made| made.duration).filter(|_| !is_still),
            })
        });
        let driving_audio = capability.takes_driving_audio() && !heard.is_empty();
        let (source, pictures, sound) =
            source_and_sound(capability, &media, self.text(inputs).map(text_length));
        let duration = match params.get(DURATION_PARAM) {
            Some(ParamValue::Rational(duration)) => Some(*duration),
            _ => None,
        };
        let camera = self.camera(inputs).map(|path| CameraWish {
            path: path.clone(),
            fit: match params.get(CAMERA_FIT_PARAM) {
                Some(ParamValue::CameraFit(fit)) => *fit,
                _ => CameraFit::Any,
            },
            opens_on_an_image: capability == Capability::ImageToVideo,
        });
        let any_duration = capability.leaves_length_open() && duration == Some(Rational::ZERO);
        Wishes {
            frame_size: asked_size(self.project, capability),
            resolution: match params.get(RESOLUTION_PARAM) {
                Some(ParamValue::Resolution(choice)) => *choice,
                _ => ResolutionChoice::Auto,
            },
            duration: duration.filter(|_| !any_duration),
            any_duration,
            rate: (duration.is_some() && !any_duration).then_some(self.project.edit_rate),
            inputs: media
                .iter()
                .filter(|(port, _)| !(driving_audio && *port == PortType::Audio))
                .filter_map(|(port, _)| kind(*port))
                .collect(),
            sound,
            source,
            camera,
            characters: characters.iter().map(DagCharacter::wish).collect(),
            first_image: capability == Capability::ImageToVideo,
            pictures,
            controls: controls.collect(),
            speech: (capability == Capability::TextToSpeech).then(|| SpeechWish {
                voice: voice.map(VoiceOnOffer::wish),
                language: spoken_language(params).map(str::to_owned),
                words: insists_on_words(params),
            }),
            instrumental: params.get(INSTRUMENTAL_PARAM) == Some(&ParamValue::Bool(true)),
            driving_audio,
            three_d: (capability == Capability::ImageTo3D).then(|| three_d_wish(params, inputs)),
        }
    }

    /// The text on the first of `inputs` that is given one, where that is
    /// known.
    fn text(&self, inputs: &[DagInput]) -> Option<&str> {
        let mut texts = inputs
            .iter()
            .filter(|input| self.output_type(&input.from) == Some(PortType::Text));
        self.texts.get(&texts.next()?.from.node).map(String::as_str)
    }

    /// Records that the text on the `inputs` of `node`, which asks for
    /// `capability`, has no words, if it is to be heard.
    fn check_text(&mut self, node: NodeId, capability: Capability, inputs: &[DagInput]) {
        let reason = match capability {
            Capability::TextToSpeech => "has no text to speak",
            Capability::Alignment => "has no text to find in the sound",
            Capability::TextToMusic => "has no text to make music from",
            _ => return,
        };
        if self.text(inputs).is_some_and(|text| text.trim().is_empty()) {
            self.errors.push(CompileError::NothingToHear {
                node,
                reason: reason.to_owned(),
            });
        }
    }

    /// Records each Control Map in the `wishes` of `node` that is shorter than
    /// what it asks for, whichever Endpoint makes it. Its length is then left
    /// open, as it would rule out every Endpoint too.
    fn check_lengths(&mut self, node: NodeId, wishes: &mut Wishes) {
        let Some(asked) = wishes.duration else {
            return;
        };
        for wish in &mut wishes.controls {
            let kind = wish.kind;
            if let Some(given) = wish.length.take_if(|given| is_short(*given, asked)) {
                self.errors.push(CompileError::ControlTooShort {
                    node,
                    kind,
                    given,
                    asked,
                });
            }
        }
    }

    /// Records that the sound `heard` by `node` goes on after its `video` has
    /// ended, where both lengths are known.
    fn check_sound(&mut self, node: NodeId, heard: &SoundLengths, video: Option<Rational>) {
        let sound = heard.values().copied().flatten().next();
        if let (Some(sound), Some(video)) = (sound, video)
            && outlasts(sound, video)
        {
            self.errors
                .push(CompileError::SoundOutlastsVideo { node, sound, video });
        }
    }

    /// The Camera Path that one of `inputs` takes, if one takes any.
    fn camera(&self, inputs: &[DagInput]) -> Option<&'a CameraPath> {
        let types = |id: &NodeTypeId| self.node_types.get(id);
        let is_from_the_set = |input: &DagInput| {
            let source = self.graph.node(input.from.node)?;
            let port = types(&source.node_type)?;
            let is_camera = port.output(&input.from.port)? == PortType::Camera;
            Some(port.reads_set && is_camera)
        };
        let has_it = inputs.iter().any(|i| is_from_the_set(i) == Some(true));
        self.camera.filter(|_| has_it)
    }

    /// The Assets that a Node works from: those its Asset params name, the
    /// references that are sent of its `characters` and of its `voice`, and all that
    /// is to be seen in the Set that it `rendered`.
    fn given(
        &self,
        params: &BTreeMap<String, ParamValue>,
        characters: &[DagCharacter],
        voice: Option<&DagVoice>,
        rendered: Option<&ResolvedSet>,
    ) -> Vec<&'a Asset> {
        let assets = params.values().filter_map(|value| match value {
            ParamValue::Asset(asset) => Some(*asset),
            _ => None,
        });
        let sent = characters.iter().flat_map(|character| &character.sent);
        let shown = sent.map(|sent| sent.asset);
        let heard = voice
            .into_iter()
            .flat_map(DagVoice::sent)
            .map(|sent| sent.asset);
        let seen = rendered.into_iter().flat_map(ResolvedSet::assets);
        let named = assets.chain(shown).chain(heard).chain(seen);
        let named: BTreeSet<AssetId> = named.collect();
        let given = self.project.assets.iter();
        given.filter(|asset| named.contains(&asset.id)).collect()
    }

    /// The Characters that the `characters` param of `node` names, each once,
    /// with all their references to send: none for one that something is wrong
    /// with.
    fn characters(
        &mut self,
        node: NodeId,
        params: &BTreeMap<String, ParamValue>,
    ) -> Vec<DagCharacter> {
        let Some(ParamValue::Characters(named)) = params.get(CHARACTERS_PARAM) else {
            return Vec::new();
        };
        let mut characters: Vec<DagCharacter> = Vec::new();
        for &character in named {
            if characters.iter().any(|known| known.character == character) {
                continue;
            }
            let found = self.project.characters.iter().find(|c| c.id == character);
            let name = found.map_or_else(|| character.to_string(), |found| found.name.clone());
            characters.push(DagCharacter {
                character,
                sent: self.references(node, character, found),
                name,
                left_out: Vec::new(),
            });
        }
        characters
    }

    /// The references of `character`, which was `found` in the project or
    /// not. None at all if something is wrong with them, which is recorded.
    fn references(
        &mut self,
        node: NodeId,
        character: CharacterId,
        found: Option<&Character>,
    ) -> Vec<DagReference> {
        let Some(found) = found else {
            let unknown = CompileError::UnknownCharacter { node, character };
            self.errors.push(unknown);
            return Vec::new();
        };
        if found.references.is_empty() {
            self.errors.push(CompileError::CharacterWithoutReferences {
                node,
                character,
                name: found.name.clone(),
            });
        }
        let shown = found.references.iter().map(|reference| {
            let asset = reference.asset;
            let media = self.media(asset);
            let media = media.ok_or(CompileError::UnknownAsset { node, asset })?;
            let crop = reference.crop;
            Ok(DagReference { asset, crop, media })
        });
        let shown: Result<Vec<DagReference>, CompileError> = shown.collect();
        shown.unwrap_or_else(|error| {
            self.errors.push(error);
            Vec::new()
        })
    }

    /// The Voice that the `voice` param of `node` comes to, with all there is
    /// to tell an Endpoint. `None` if it has no such param, or something is
    /// wrong with it, which is recorded.
    fn voice(
        &mut self,
        node: NodeId,
        params: &BTreeMap<String, ParamValue>,
    ) -> Option<VoiceOnOffer> {
        let Some(ParamValue::Voice(choice)) = params.get(VOICE_PARAM) else {
            return None;
        };
        let offered = self.chosen_voice(node, *choice);
        offered.map_err(|error| self.errors.push(error)).ok()
    }

    fn chosen_voice(
        &self,
        node: NodeId,
        choice: Option<VoiceChoice>,
    ) -> Result<VoiceOnOffer, CompileError> {
        let (voice, character) = match choice.ok_or(CompileError::NoVoiceChosen { node })? {
            VoiceChoice::Voice(voice) => (voice, None),
            VoiceChoice::Character(character) => {
                let found = self.project.characters.iter().find(|c| c.id == character);
                let found = found.ok_or(CompileError::UnknownCharacter { node, character })?;
                let voice = found
                    .voice
                    .ok_or_else(|| CompileError::CharacterWithoutVoice {
                        node,
                        character,
                        name: found.name.clone(),
                    })?;
                (voice, Some(character))
            }
        };
        let found = self.project.voice(voice);
        let found = found.map_err(|_| CompileError::UnknownVoice { node, voice })?;
        if found.bindings.is_empty() && found.references.is_empty() {
            return Err(CompileError::VoiceWithoutSound {
                node,
                voice,
                name: found.name.clone(),
            });
        }
        let offered = (self.project).voice_on_offer(found, &self.router.circumstances.accounts);
        let offered = offered.map_err(|asset| CompileError::UnknownAsset { node, asset })?;
        Ok(VoiceOnOffer {
            character,
            ..offered
        })
    }

    /// The media of one of the project's Assets.
    fn media(&self, asset: AssetId) -> Option<MediaRef> {
        let found = self.project.assets.iter().find(|a| a.id == asset)?;
        Some(found.media())
    }

    /// The media of each Asset param.
    fn assets(
        &mut self,
        node: NodeId,
        params: &BTreeMap<String, ParamValue>,
    ) -> BTreeMap<String, MediaRef> {
        let mut assets = BTreeMap::new();
        for (name, value) in params {
            let ParamValue::Asset(asset) = *value else {
                continue;
            };
            if asset == AssetId::UNSET {
                self.errors.push(CompileError::NoAsset {
                    node,
                    param: name.clone(),
                });
                continue;
            }
            match self.media(asset) {
                Some(media) => {
                    assets.insert(name.clone(), media);
                }
                None => self.errors.push(CompileError::UnknownAsset { node, asset }),
            }
        }
        assets
    }

    /// Each of the type's inputs with the output that feeds it, but for the
    /// optional ones that nothing feeds.
    fn inputs(&mut self, node: &Node, node_type: &NodeTypeDescriptor) -> Vec<DagInput> {
        let mut inputs = Vec::new();
        for input in &node_type.inputs {
            let feeding = self
                .graph
                .connections
                .iter()
                .find(|c| c.to.node == node.id && c.to.port == input.name);
            match feeding {
                Some(c) => inputs.push(DagInput {
                    port: input.name.clone(),
                    from: c.from.clone(),
                }),
                None if input.optional => {}
                None => self.errors.push(CompileError::UnconnectedInput {
                    node: node.id,
                    port: input.name.clone(),
                }),
            }
        }
        inputs
    }
}

/// Replaces the size, resolution, length and strengths that `params` ask for
/// with those `fitted` to an Endpoint. The strength of a Control Map that
/// isn't there, or can't be set, is left out.
pub(crate) fn resolve_fitted(fitted: &Fitted, params: &mut BTreeMap<String, ParamValue>) {
    params.remove(RESOLUTION_PARAM);
    let resolution = fitted.resolution.map(ResolutionChoice::Named);
    let resolved = [
        (
            FRAME_SIZE_PARAM,
            fitted.frame_size.map(ParamValue::FrameSize),
        ),
        (RESOLUTION_PARAM, resolution.map(ParamValue::Resolution)),
        (DURATION_PARAM, fitted.duration.map(ParamValue::Rational)),
    ];
    for (name, value) in resolved {
        params.extend(value.map(|value| (name.to_owned(), value)));
    }
    params.retain(|name, _| ControlKind::of_strength_param(name).is_none());
    params.extend(fitted.controls.iter().filter_map(|control| {
        let name = control.kind.strength_param().to_owned();
        Some((name, ParamValue::Number(control.strength?)))
    }));
}

/// What an Image to 3D Node with these `params` and `inputs` asks for.
fn three_d_wish(params: &BTreeMap<String, ParamValue>, inputs: &[DagInput]) -> ThreeDWish {
    let views = inputs
        .iter()
        .filter_map(|input| SideView::of_input(&input.port));
    let views = BTreeSet::from_iter(views);
    ThreeDWish::of(params, views.into_iter().collect())
}

/// The media extent, picture sizes and sound wish a Node asking for `capability`
/// derives from its media inputs and `text_length`.
fn source_and_sound(
    capability: Capability,
    media: &[(PortType, Extent)],
    text_length: Option<u32>,
) -> (Extent, Vec<Format>, Option<SoundWish>) {
    let has_picture = |port| !matches!(port, PortType::Audio | PortType::ThreeD);
    let picture = media.iter().find(|(port, _)| has_picture(*port));
    let fills_up = capability.fills_up_its_sound();
    let timed = media.iter().filter(|(port, _)| match port {
        PortType::Image | PortType::ThreeD => false,
        // It is as long as the video, whatever its sound is.
        PortType::Audio => !fills_up && !capability.takes_driving_audio(),
        _ => true,
    });
    // Unknown as soon as one of them is.
    let lengths: Option<Vec<Rational>> = timed.map(|(_, made)| made.duration).collect();
    let mut source = Extent {
        frame_size: picture.and_then(|(_, made)| made.frame_size),
        duration: lengths.and_then(|lengths| lengths.into_iter().max()),
        frames: media.iter().filter_map(|(_, made)| made.frames).max(),
        text_length,
    };
    let sound_input = media
        .iter()
        .find(|(port, _)| *port == PortType::Audio)
        .and_then(|(_, made)| made.duration);
    match capability {
        Capability::VideoToAudio => {
            // It makes no picture, whatever that of its video is like.
            (source.frame_size, source.frames) = (None, None);
            (source, Vec::new(), None)
        }
        Capability::ImageTo3D => {
            // It makes no picture, and every view has to be one that is taken.
            let pictures = media.iter().filter_map(|(_, made)| made.frame_size);
            source.frame_size = None;
            (source, pictures.collect(), None)
        }
        Capability::TalkingVideo => {
            // What is made has a size of its own.
            let picture = source.frame_size.take();
            let sound = source.duration.map(SoundWish::Lasts);
            (source, Vec::from_iter(picture), sound)
        }
        _ if fills_up => {
            // What lip-sync makes is as large as what it works from.
            let picture = source.frame_size;
            // It is filled up to the end of the video before it is sent.
            let sound = match (source.duration, sound_input) {
                (Some(video), _) => Some(SoundWish::Lasts(video)),
                (None, sound) => sound.map(SoundWish::AtLeast),
            };
            (source, Vec::from_iter(picture), sound)
        }
        _ => (source, Vec::new(), None),
    }
}

/// The size and shape a Node that asks for `capability` wants its picture
/// in, if it makes one.
fn asked_size(project: &Project, capability: Capability) -> Option<Format> {
    match capability {
        Capability::TextToVideo | Capability::TextToImage | Capability::ImageToVideo => {
            Some(project.primary_format)
        }
        Capability::TextToSoundEffect
        | Capability::TextToMusic
        | Capability::VideoToAudio
        | Capability::TextToSpeech
        | Capability::VoiceClone
        | Capability::Alignment
        | Capability::ImageTo3D => None,
        // In the shape of the image it is of, at a size of its own.
        Capability::TalkingVideo => None,
        // As large as the media it is of.
        Capability::DepthEstimation | Capability::LipSync => None,
        // They make no picture.
        Capability::FaceDetection | Capability::FaceEmbedding | Capability::PoseEstimation => None,
    }
}

/// Which of the `endpoints` that offer `capability` are ruled out in
/// `project` for a Node that asks for nothing beyond the primary Format, by
/// id.
pub(crate) fn rejected(
    project: &Project,
    capability: Capability,
    endpoints: &[EndpointDescriptor],
    circumstances: &Circumstances,
) -> Vec<Rejection> {
    let router = Router {
        policy: &project.routing_policy,
        endpoints,
        circumstances,
    };
    let wishes = Wishes {
        frame_size: asked_size(project, capability),
        ..Wishes::default()
    };
    router.rejected(capability, &wishes)
}

/// The kind of media an output of type `port` puts out, if that is known.
fn kind(port: PortType) -> Option<MediaKind> {
    match port {
        PortType::Image => Some(MediaKind::Image),
        PortType::Video => Some(MediaKind::Video),
        PortType::Audio => Some(MediaKind::Audio),
        PortType::Text
        | PortType::ThreeD
        | PortType::Frames
        | PortType::PoseTrack
        | PortType::Camera
        | PortType::Set
        | PortType::Faces
        | PortType::FaceEmbedding
        | PortType::Words => None,
    }
}

fn routing_error(node: NodeId, capability: Capability, error: RoutingError) -> CompileError {
    match error {
        RoutingError::UnknownEndpoint(endpoint) => CompileError::UnknownEndpoint { node, endpoint },
        RoutingError::PinLacksCapability(endpoint) => CompileError::PinLacksCapability {
            node,
            endpoint,
            capability,
        },
        RoutingError::PinRuledOut(endpoint, RejectionReason::LimitUnmet { unmet }) => {
            CompileError::LimitUnmet {
                node,
                endpoint,
                unmet,
            }
        }
        RoutingError::PinRuledOut(endpoint, reason) => CompileError::PinRuledOut {
            node,
            endpoint,
            reason,
        },
        RoutingError::PinnedModelRuledOut(model, rejected) => CompileError::PinnedModelRuledOut {
            node,
            model,
            capability,
            rejected,
        },
        RoutingError::NoEligibleEndpoint(rejected) => CompileError::NoEligibleEndpoint {
            node,
            capability,
            rejected,
        },
    }
}

/// Every connection to or from a port its Node's type lacks, or between
/// ports of types that don't fit. Nodes of unknown type are reported once, elsewhere.
fn connection_errors(
    graph: &NodeGraph,
    node_types: &NodeRegistry,
    assets: &[Asset],
) -> Vec<CompileError> {
    let typed = |node: NodeId| node_types.get(&graph.node(node)?.node_type);
    let mut errors = Vec::new();
    for c in &graph.connections {
        let from_type = typed(c.from.node).and_then(|_| {
            let port = graph.output_type(&c.from, |id| node_types.get(id), assets);
            if port.is_none() {
                errors.push(CompileError::UnknownOutput {
                    node: c.from.node,
                    port: c.from.port.clone(),
                });
            }
            port
        });
        let to_type = typed(c.to.node).and_then(|t| {
            let port = t.input(&c.to.port);
            if port.is_none() {
                errors.push(CompileError::UnknownInput {
                    node: c.to.node,
                    port: c.to.port.clone(),
                });
            }
            port
        });
        if let (Some(from_type), Some(to_type)) = (from_type, to_type)
            && !to_type.accepts(from_type)
        {
            errors.push(CompileError::MistypedConnection {
                from: c.from.clone(),
                from_type,
                to: c.to.clone(),
                to_type,
            });
        }
    }
    errors
}

/// The Nodes with each after every Node that feeds it, ties broken by the
/// order they were added; or, if the graph has cycles, the Nodes of each
/// cycle in id order.
fn topological_order(graph: &NodeGraph) -> Result<Vec<NodeId>, Vec<Vec<NodeId>>> {
    let index: BTreeMap<NodeId, usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id, i))
        .collect();
    let mut downstream = vec![Vec::new(); graph.nodes.len()];
    let mut feeding = vec![0usize; graph.nodes.len()];
    for c in &graph.connections {
        if let (Some(&from), Some(&to)) = (index.get(&c.from.node), index.get(&c.to.node)) {
            downstream[from].push(to);
            feeding[to] += 1;
        }
    }
    let mut ready: BTreeSet<usize> = (0..graph.nodes.len())
        .filter(|&i| feeding[i] == 0)
        .collect();
    let mut order = Vec::with_capacity(graph.nodes.len());
    while let Some(next) = ready.pop_first() {
        order.push(graph.nodes[next].id);
        for &to in &downstream[next] {
            feeding[to] -= 1;
            if feeding[to] == 0 {
                ready.insert(to);
            }
        }
    }
    if order.len() == graph.nodes.len() {
        return Ok(order);
    }
    let cycles = strongly_connected(&downstream)
        .into_iter()
        .filter(|scc| scc.len() > 1 || downstream[scc[0]].contains(&scc[0]))
        .map(|scc| {
            let mut nodes: Vec<NodeId> = scc.into_iter().map(|i| graph.nodes[i].id).collect();
            nodes.sort();
            nodes
        });
    let mut cycles: Vec<_> = cycles.collect();
    cycles.sort();
    Err(cycles)
}

/// Tarjan's strongly connected components of the graph `edges[from] = [to…]`.
fn strongly_connected(edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    struct Tarjan<'a> {
        edges: &'a [Vec<usize>],
        index: Vec<Option<usize>>,
        low: Vec<usize>,
        on_stack: Vec<bool>,
        stack: Vec<usize>,
        next: usize,
        components: Vec<Vec<usize>>,
    }
    impl Tarjan<'_> {
        fn visit(&mut self, v: usize) {
            self.index[v] = Some(self.next);
            self.low[v] = self.next;
            self.next += 1;
            self.stack.push(v);
            self.on_stack[v] = true;
            for &w in &self.edges[v] {
                match self.index[w] {
                    None => {
                        self.visit(w);
                        self.low[v] = self.low[v].min(self.low[w]);
                    }
                    Some(w_index) if self.on_stack[w] => {
                        self.low[v] = self.low[v].min(w_index);
                    }
                    Some(_) => {}
                }
            }
            if Some(self.low[v]) == self.index[v] {
                let mut component = Vec::new();
                while let Some(w) = self.stack.pop() {
                    self.on_stack[w] = false;
                    component.push(w);
                    if w == v {
                        break;
                    }
                }
                self.components.push(component);
            }
        }
    }
    let n = edges.len();
    let mut tarjan = Tarjan {
        edges,
        index: vec![None; n],
        low: vec![0; n],
        on_stack: vec![false; n],
        stack: Vec::new(),
        next: 0,
        components: Vec::new(),
    };
    for v in 0..n {
        if tarjan.index[v].is_none() {
            tarjan.visit(v);
        }
    }
    tarjan.components
}

/// What a video that nothing can be heard on is like, by the `note` on why.
fn without_sound(note: Option<&str>) -> String {
    match note {
        Some(note) => format!("whose sound can't be read: {note}"),
        None => "without sound".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Millionths;
    use crate::character::CharacterReference;
    use crate::character_lock::CharacterLimits;
    use crate::date::Date;
    use crate::exec::{ExecCtx, ExecError, Executor, Values};
    use crate::fitting::{Durations, Limits};
    use crate::graph::Connection;
    use crate::image_to_3d::{KIND_PARAM, PBR_MATERIALS_PARAM, ThreeDKind};
    use crate::media::{
        AudioSpec, BoundingBox, ImageSpec, MediaSpec, MeshSpec, SplatSpec, VideoSpec,
    };
    use crate::model::{EditRate, Format, Resolution};
    use crate::money::Usd;
    use crate::node_types::{CostClass, PortDecl};
    use crate::pricing::{Price, PriceUnit};
    use crate::providers::{ProviderId, Retirement};
    use crate::routing::tests::{circumstances, endpoint};
    use crate::routing::{
        KeyGap, NoDownload, Reach, RejectionReason, RoutingPolicy, RoutingPreset,
    };
    use crate::speech::{SpeechLimits, VoiceGap, VoiceSet};
    use crate::storyboard::{Shot, ShotId, Slot, Storyboard};
    use crate::time::Rational;
    use crate::voice::{Voice, VoiceBinding, VoiceMade, VoiceReference};
    use crate::weights::EndpointWeights;

    const SHOT_ID: ShotId = ShotId(7);
    const SHOT: Owner = Owner::Shot(SHOT_ID);

    #[test]
    fn every_compile_error_names_the_nodes_it_is_about() {
        let (a, b) = (NodeId(1), NodeId(2));
        let from = PortRef::new(a, "video");
        let to = PortRef::new(b, "prompt");

        assert_eq!(CompileError::Cycle { nodes: vec![a, b] }.nodes(), [a, b]);
        assert_eq!(
            CompileError::UnconnectedInput {
                node: b,
                port: "prompt".to_owned()
            }
            .nodes(),
            [b]
        );
        assert_eq!(
            CompileError::MistypedConnection {
                from,
                from_type: PortType::Video,
                to,
                to_type: PortType::Text,
            }
            .nodes(),
            [a, b],
            "a wire is about both its ends"
        );
        assert_eq!(CompileError::Cycle { nodes: vec![] }.nodes(), []);
    }
    const T2V: Capability = Capability::TextToVideo;

    fn node_type(
        id: &str,
        inputs: &[(&str, PortType)],
        outputs: &[(&str, PortType)],
        params: &[(&str, ParamValue)],
        capability: Option<Capability>,
    ) -> NodeTypeDescriptor {
        let ports =
            |ports: &[(&str, PortType)]| ports.iter().map(|(n, t)| PortDecl::new(n, *t)).collect();
        NodeTypeDescriptor {
            ordered_params: Vec::new(),
            ranges: BTreeMap::new(),
            id: NodeTypeId::new(id),
            version: NodeVersion::Native(1),
            inputs: ports(inputs),
            outputs: ports(outputs),
            params: params
                .iter()
                .map(|(n, v)| ((*n).to_owned(), v.clone()))
                .collect(),
            added_params: BTreeSet::new(),
            reads_set: false,
            cost: if capability.is_some() {
                CostClass::Expensive
            } else {
                CostClass::Cheap
            },
            capability,
        }
    }

    fn registry() -> NodeRegistry {
        let mut registry = NodeRegistry::default();
        let text = |s: &str| ParamValue::Text(s.to_owned());
        for descriptor in [
            node_type(
                "prompt",
                &[],
                &[("text", PortType::Text)],
                &[("text", text(""))],
                None,
            ),
            node_type(
                "text_to_video",
                &[("prompt", PortType::Text)],
                &[("video", PortType::Video)],
                &[("duration", ParamValue::Rational(Rational::whole(4)))],
                Some(T2V),
            ),
            node_type(
                "caption",
                &[("text", PortType::Text)],
                &[("text", PortType::Text)],
                &[],
                None,
            ),
            node_type(
                "source",
                &[],
                &[("media", PortType::Frames)],
                &[("asset", ParamValue::Asset(AssetId(0)))],
                None,
            ),
            node_type(
                "tint",
                &[("frames", PortType::Frames)],
                &[("video", PortType::Video)],
                &[],
                None,
            ),
            node_type(
                "text_to_image",
                &[("prompt", PortType::Text)],
                &[("image", PortType::Image)],
                &[],
                Some(Capability::TextToImage),
            ),
            node_type(
                "animate",
                &[("first_image", PortType::Image)],
                &[("video", PortType::Video)],
                &[],
                None,
            ),
            node_type(
                "sized_video",
                &[("prompt", PortType::Text)],
                &[("video", PortType::Video)],
                &[
                    ("duration", ParamValue::Rational(Rational::whole(4))),
                    ("resolution", ParamValue::Resolution(ResolutionChoice::Auto)),
                ],
                Some(T2V),
            ),
            // As long as the video it is given: it has no duration of its own.
            node_type(
                "restyle",
                &[("video", PortType::Frames)],
                &[("video", PortType::Video)],
                &[],
                Some(Capability::ImageToVideo),
            ),
            // Of the kind of media it is given.
            node_type(
                "depth",
                &[("media", PortType::Frames)],
                &[("depth", PortType::Frames)],
                &[],
                Some(Capability::DepthEstimation),
            ),
            node_type(
                "sound_effect",
                &[("prompt", PortType::Text)],
                &[("audio", PortType::Audio)],
                &[("duration", ParamValue::Rational(Rational::ZERO))],
                Some(Capability::TextToSoundEffect),
            ),
            node_type(
                "text_to_music",
                &[("prompt", PortType::Text)],
                &[("audio", PortType::Audio)],
                &[
                    ("duration", ParamValue::Rational(Rational::ZERO)),
                    (INSTRUMENTAL_PARAM, ParamValue::Bool(false)),
                ],
                Some(Capability::TextToMusic),
            ),
            node_type(
                "lip_sync",
                &[("video", PortType::Video), ("audio", PortType::Audio)],
                &[("video", PortType::Video)],
                &[],
                Some(Capability::LipSync),
            ),
            node_type(
                "talking_video",
                &[("image", PortType::Image), ("audio", PortType::Audio)],
                &[("video", PortType::Video)],
                &[],
                Some(Capability::TalkingVideo),
            ),
            NodeTypeDescriptor {
                inputs: vec![
                    PortDecl::new("front", PortType::Image),
                    PortDecl::optional("left", PortType::Image),
                    PortDecl::optional("back", PortType::Image),
                ],
                ..node_type(
                    "image_to_3d",
                    &[],
                    &[("media", PortType::ThreeD)],
                    &[
                        (KIND_PARAM, ParamValue::ThreeDKind(ThreeDKind::Mesh)),
                        (PBR_MATERIALS_PARAM, ParamValue::Bool(false)),
                    ],
                    Some(Capability::ImageTo3D),
                )
            },
            node_type(
                "listen",
                &[("sound", PortType::Audio)],
                &[("text", PortType::Text)],
                &[],
                None,
            ),
            node_type(
                "pose",
                &[("media", PortType::Frames)],
                &[("poses", PortType::PoseTrack)],
                &[],
                Some(Capability::PoseEstimation),
            ),
            node_type(
                "smooth",
                &[("poses", PortType::PoseTrack)],
                &[("poses", PortType::PoseTrack)],
                &[],
                None,
            ),
        ] {
            registry
                .register(descriptor, std::sync::Arc::new(crate::run::tests::NoOp))
                .unwrap();
        }
        registry
    }

    /// A graph built Node by Node: each `add` returns the new Node's id.
    #[derive(Default)]
    struct Graph(NodeGraph);

    impl Graph {
        fn add(&mut self, node_type: &str) -> NodeId {
            let id = self.0.allocate();
            let node = Node::new(id, NodeTypeId::new(node_type));
            self.0.insert_node(node, None, Vec::new()).unwrap();
            id
        }

        fn connect(&mut self, from: NodeId, out: &str, to: NodeId, input: &str) {
            let connection = Connection {
                from: PortRef::new(from, out),
                to: PortRef::new(to, input),
            };
            self.0.connect(connection, None).unwrap();
        }

        fn set(&mut self, node: NodeId, param: &str, value: ParamValue) {
            self.0
                .set_param(node, param.to_owned(), Some(value))
                .unwrap();
        }

        fn output(&mut self, node: NodeId) {
            self.0.set_output(node, true).unwrap();
        }

        fn pin(&mut self, node: NodeId, endpoint: &str) {
            self.0
                .set_routing(
                    node,
                    Some(NodePin::Endpoint(EndpointId(endpoint.to_owned()))),
                    false,
                )
                .unwrap();
        }
    }

    /// A 1080×1920, 24 fps project whose only Shot, `SHOT`, owns `graph`.
    fn project(graph: Graph) -> Project {
        let mut storyboard = Storyboard::default();
        let mut shot = Shot::new(SHOT_ID, "Lighthouse".to_owned());
        shot.graph = graph.0;
        let unplaced = Slot {
            scene: None,
            index: None,
        };
        storyboard.insert_shot(shot, unplaced).unwrap();
        Project {
            clones: Vec::new(),
            voices: Vec::new(),
            cues: Vec::new(),
            characters: Vec::new(),
            name: "Pilot".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(1080, 1920).unwrap(),
            storyboard,
            assets: Vec::new(),
            timeline: Default::default(),
            routing_policy: RoutingPolicy::default(),
        }
    }

    fn compile_with(graph: Graph, endpoints: &[EndpointDescriptor]) -> Result<ExecutionDag, Error> {
        compile(
            &project(graph),
            SHOT,
            Revision(3),
            &registry(),
            endpoints,
            &circumstances(),
        )
    }

    fn errors(compiled: Result<ExecutionDag, Error>) -> Vec<CompileError> {
        match compiled {
            Err(Error::GraphInvalid { owner, errors }) => {
                assert_eq!(owner, SHOT);
                errors
            }
            other => panic!("expected GraphInvalid, got {other:?}"),
        }
    }

    #[test]
    fn a_prompt_feeding_text_to_video_routes_to_the_endpoint_and_estimates_its_cost() {
        let mut graph = Graph::default();
        let video = graph.add("text_to_video");
        let prompt = graph.add("prompt");
        graph.set(
            prompt,
            "text",
            ParamValue::Text("A lighthouse at dusk".into()),
        );
        graph.connect(prompt, "text", video, "prompt");
        graph.output(video);
        let t2v = endpoint("test/text-to-video", &[T2V]);

        let dag = compile_with(graph, &[endpoint("other", &[]), t2v.clone()]).unwrap();

        assert_eq!(
            (dag.owner, dag.revision, dag.est_cost_usd),
            (SHOT, Revision(3), 0.25)
        );
        let order: Vec<_> = dag.nodes.iter().map(|n| n.id).collect();
        assert_eq!(order, [prompt, video], "a Node comes after its inputs");
        let (prompt_node, video_node) = (&dag.nodes[0], &dag.nodes[1]);
        assert_eq!(prompt_node.endpoint, None);
        assert_eq!(
            prompt_node.params,
            BTreeMap::from([(
                "text".to_owned(),
                ParamValue::Text("A lighthouse at dusk".into())
            )])
        );
        assert_eq!(video_node.endpoint, Some(t2v));
        assert!(video_node.output);
        assert_eq!(
            video_node.inputs,
            [DagInput {
                port: "prompt".into(),
                from: PortRef::new(prompt, "text"),
            }]
        );
        assert_eq!(
            video_node.params,
            BTreeMap::from([
                (
                    "duration".to_owned(),
                    ParamValue::Rational(Rational::whole(4))
                ),
                (
                    "frame_size".to_owned(),
                    ParamValue::FrameSize(Format::new(1080, 1920).unwrap())
                ),
                (
                    "edit_rate".to_owned(),
                    ParamValue::EditRate(EditRate::new(24, 1).unwrap())
                ),
            ])
        );
    }

    /// Each Node's key in a prompt feeding Text-to-video, with the prompt's
    /// text and the video's seed as given.
    fn keys(text: &str, seed: u64) -> (CacheKey, CacheKey) {
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        let video = graph.add("text_to_video");
        graph.set(prompt, "text", ParamValue::Text(text.into()));
        graph.connect(prompt, "text", video, "prompt");
        graph.0.nodes[1].seed = seed;
        let dag = compile_with(graph, &[endpoint("test/text-to-video", &[T2V])]).unwrap();
        (dag.nodes[0].key, dag.nodes[1].key)
    }

    #[test]
    fn a_key_is_stable_and_changes_with_the_seed_and_with_any_upstream_key() {
        let (prompt, video) = keys("A lighthouse", 0);

        assert_eq!(keys("A lighthouse", 0), (prompt, video));
        let reseeded = keys("A lighthouse", 1);
        assert_eq!(
            reseeded.0, prompt,
            "the seed is the video's, not the prompt's"
        );
        assert_ne!(reseeded.1, video);
        let reworded = keys("A harbour", 0);
        assert_ne!(reworded.0, prompt);
        assert_ne!(
            reworded.1, video,
            "a changed input changes every key downstream"
        );
    }

    /// What is known when no output has a key of its own.
    fn known(nodes: &BTreeMap<NodeId, CacheKey>) -> Keys {
        Keys {
            nodes: nodes.clone(),
            ..Keys::default()
        }
    }

    /// A generation Node with something in every part of its key, and the
    /// keys of the Nodes feeding it.
    fn keyed_node() -> (DagNode, BTreeMap<NodeId, CacheKey>) {
        let input = |port: &str, from, out| DagInput {
            port: port.to_owned(),
            from: PortRef::new(from, out),
        };
        let node = DagNode {
            voice: None,
            characters: Vec::new(),
            camera: None,
            sound_length: None,
            id: NodeId(3),
            node_type: NodeTypeId::new("text_to_video"),
            version: NodeVersion::Native(1),
            params: BTreeMap::from([(
                "duration".to_owned(),
                ParamValue::Rational(Rational::whole(4)),
            )]),
            assets: BTreeMap::new(),
            set: None,
            seed: 7,
            endpoint: Some(endpoint("test/text-to-video", &[T2V])),
            cost: None,
            takes_user_media: false,
            makes_user_media: false,
            made_from: Vec::new(),
            warnings: Vec::new(),
            rejected: Vec::new(),
            inputs: vec![
                input("prompt", NodeId(1), "text"),
                input("style", NodeId(2), "text"),
            ],
            output: true,
            key: CacheKey(BlobHash::of(&[])),
        };
        let upstream = BTreeMap::from([
            (NodeId(1), CacheKey(BlobHash::of(b"one"))),
            (NodeId(2), CacheKey(BlobHash::of(b"two"))),
        ]);
        (node, upstream)
    }

    #[test]
    fn an_output_with_a_key_of_its_own_is_counted_by_that() {
        let (node, nodes) = keyed_node();
        let key = |outputs: &[(PortRef, CacheKey)]| {
            let outputs = outputs.iter().cloned().collect();
            let nodes = nodes.clone();
            node.content_key(None, &Keys { nodes, outputs })
        };
        let own = CacheKey(BlobHash::of(b"its own"));
        let plain = key(&[]);

        assert_ne!(key(&[(PortRef::new(NodeId(1), "text"), own)]), plain);
        let as_its_node = nodes[&NodeId(1)];
        assert_eq!(
            key(&[(PortRef::new(NodeId(1), "text"), as_its_node)]),
            plain
        );
        let of_another = PortRef::new(NodeId(1), "other");
        assert_eq!(key(&[(of_another, own)]), plain);
    }

    /// [`registry`] and the type `steered`: Text to video as it is after it
    /// gained an optional input and a param.
    fn registry_with_steered() -> NodeRegistry {
        let mut registry = registry();
        let mut steered = registry
            .get(&NodeTypeId::new("text_to_video"))
            .unwrap()
            .clone();
        steered.id = NodeTypeId::new("steered");
        steered
            .inputs
            .push(PortDecl::optional("style", PortType::Text));
        let strength = ("strength".to_owned(), ParamValue::Integer(5));
        steered.params.extend([strength]);
        steered.added_params.insert("strength".to_owned());
        registry
            .register(steered, std::sync::Arc::new(crate::run::tests::NoOp))
            .unwrap();
        registry
    }

    /// A prompt and a caption of it that a `steered` Node takes its prompt
    /// from, as `finish` leaves the graph. It compiles to the last Node.
    fn steered(finish: impl FnOnce(&mut Graph, [NodeId; 3])) -> Result<DagNode, Error> {
        let mut graph = Graph::default();
        let nodes = ["prompt", "caption", "steered"].map(|node_type| graph.add(node_type));
        let [prompt, caption, steered] = nodes;
        graph.connect(prompt, "text", caption, "text");
        finish(&mut graph, nodes);
        let compiled = compile(
            &project(graph),
            SHOT,
            Revision(1),
            &registry_with_steered(),
            &[endpoint("text-to-video", &[T2V])],
            &circumstances(),
        )?;
        let node = compiled.nodes.into_iter().find(|node| node.id == steered);
        Ok(node.unwrap())
    }

    #[test]
    fn only_a_required_input_has_to_be_connected() {
        let errors = |result: Result<DagNode, Error>| match result {
            Err(Error::GraphInvalid { errors, .. }) => errors,
            other => panic!("it compiled: {other:?}"),
        };

        let unwired = steered(|graph, [prompt, _, steered]| {
            graph.connect(prompt, "text", steered, "prompt");
        });
        let without_a_prompt = steered(|graph, [_, caption, steered]| {
            graph.connect(caption, "text", steered, "style");
        });

        let ports: Vec<_> = unwired
            .unwrap()
            .inputs
            .into_iter()
            .map(|i| i.port)
            .collect();
        assert_eq!(ports, ["prompt"], "the absent input is left out");
        assert!(matches!(
            &errors(without_a_prompt)[..],
            [CompileError::UnconnectedInput { port, .. }] if port == "prompt"
        ));
    }

    #[test]
    fn an_added_input_or_param_changes_the_key_only_once_it_is_used() {
        let key = |finish: fn(&mut Graph, [NodeId; 3])| {
            let compiled = steered(|graph, nodes| {
                graph.connect(nodes[0], "text", nodes[2], "prompt");
                finish(graph, nodes);
            });
            compiled.unwrap().key
        };

        let plain = key(|_, _| {});

        let at_its_default = key(|graph, [_, _, steered]| {
            graph.set(steered, "strength", ParamValue::Integer(5));
        });
        assert_eq!(at_its_default, plain, "set to what it is anyway");
        let changed = [
            key(|graph, [_, caption, steered]| graph.connect(caption, "text", steered, "style")),
            key(|graph, [_, _, steered]| graph.set(steered, "strength", ParamValue::Integer(6))),
            key(|graph, [_, _, steered]| {
                let longer = ParamValue::Rational(Rational::whole(5));
                graph.set(steered, "duration", longer);
            }),
        ];
        for (what, key) in ["an input", "an added param", "a first param"]
            .iter()
            .zip(changed)
        {
            assert_ne!(key, plain, "{what}");
        }
    }

    /// The key is kept on disk across engine builds, so changing how it is
    /// made throws away every paid result. Change this value only on purpose.
    #[test]
    fn a_key_is_the_same_in_every_build() {
        let (node, upstream) = keyed_node();

        assert_eq!(
            node.content_key(None, &known(&upstream)).to_string(),
            "8fc1d7fae834b035e2dc02fb9a9bdd008030c908353c8512209ce0384f770246"
        );
    }

    #[test]
    fn every_key_input_changes_the_key() {
        type Edit = fn(&mut DagNode, &mut BTreeMap<NodeId, CacheKey>);
        let edits: [(&str, Edit); 13] = [
            ("Node type", |n, _| n.node_type = NodeTypeId::new("other")),
            ("Node type version", |n, _| {
                n.version = NodeVersion::Native(2)
            }),
            ("a param's value", |n, _| {
                n.params.insert(
                    "duration".to_owned(),
                    ParamValue::Rational(Rational::whole(5)),
                );
            }),
            ("a further param", |n, _| {
                n.params.insert("loop".to_owned(), ParamValue::Bool(true));
            }),
            ("seed", |n, _| n.seed = 8),
            ("a Set", |n, _| n.set = Some(ResolvedSet::default())),
            ("Endpoint", |n, _| {
                n.endpoint.as_mut().unwrap().id = EndpointId("other".to_owned())
            }),
            ("model hash", |n, _| {
                n.endpoint.as_mut().unwrap().model_hash = "other".to_owned()
            }),
            ("no Endpoint", |n, _| n.endpoint = None),
            ("input port", |n, _| n.inputs[0].port = "other".to_owned()),
            ("output port feeding an input", |n, _| {
                n.inputs[0].from.port = "other".to_owned()
            }),
            ("an input fewer", |n, _| {
                n.inputs.pop();
            }),
            ("an upstream key", |_, upstream| {
                upstream.insert(NodeId(2), CacheKey(BlobHash::of(b"other")));
            }),
        ];
        let (node, upstream) = keyed_node();
        let key = node.content_key(None, &known(&upstream));

        for (what, edit) in edits {
            let (mut node, mut upstream) = keyed_node();
            edit(&mut node, &mut upstream);
            assert_ne!(node.content_key(None, &known(&upstream)), key, "{what}");
        }
    }

    #[test]
    fn nothing_else_changes_the_key() {
        let (node, upstream) = keyed_node();
        let key = node.content_key(None, &known(&upstream));
        let (mut other, _) = keyed_node();
        // The same graph with other Node ids, not marked as an Output Node,
        // routed to the same Endpoint at another price and quality.
        other.id = NodeId(30);
        other.output = false;
        other.inputs[0].from.node = NodeId(10);
        other.inputs[1].from.node = NodeId(20);
        let renumbered = BTreeMap::from([
            (NodeId(10), upstream[&NodeId(1)]),
            (NodeId(20), upstream[&NodeId(2)]),
        ]);
        let endpoint = other.endpoint.as_mut().unwrap();
        endpoint.est_cost_usd = 9.0;
        endpoint.quality = 0.9;
        endpoint.local = !endpoint.local;
        endpoint.limits.resolutions = vec![Resolution::new(720).unwrap()];
        endpoint.takes_seed = !endpoint.takes_seed;
        other.cost = Some(Estimate::exactly(Usd::from_cents(900)));
        other.warnings = vec![CompileWarning::LongerDuration {
            asked: Rational::whole(3),
            made: Rational::whole(4),
        }];

        assert_eq!(other.content_key(None, &known(&renumbered)), key);
    }

    #[test]
    fn editor_metadata_changes_no_key_no_compile_result_and_no_cost() {
        use crate::graph::{EditorPosition, NodeEditor};
        let compiled = |editor: Option<NodeEditor>| {
            let mut graph = Graph::default();
            let prompt = graph.add("prompt");
            let video = graph.add("text_to_video");
            graph.connect(prompt, "text", video, "prompt");
            graph.output(video);
            if let Some(editor) = editor {
                for node in [prompt, video] {
                    graph.0.set_editor(node, editor.clone()).unwrap();
                }
            }
            let t2v = endpoint("test/text-to-video", &[T2V]);
            compile_with(graph, &[t2v]).unwrap()
        };
        let plain = compiled(None);

        let tidied = compiled(Some(NodeEditor {
            position: EditorPosition { x: -300, y: 940 },
            collapsed: true,
            comment: Some("Check the light on the lens".to_owned()),
        }));

        assert_eq!(
            tidied, plain,
            "the Execution DAG, so every key and the cost"
        );
        assert!(plain.est_cost_usd > 0.0, "a cost that could have changed");
    }

    /// The key of an Asset source whose param names Asset `id` of a project
    /// where that Asset holds `bytes`.
    fn source_key(id: u64, bytes: &[u8]) -> CacheKey {
        let mut graph = Graph::default();
        let source = graph.add("source");
        graph.set(source, "asset", ParamValue::Asset(AssetId(id)));
        let mut project = project(graph);
        project.assets.push(Asset {
            correction: Default::default(),
            id: AssetId(id),
            name: "still.png".to_owned(),
            blob: BlobHash::of(bytes),
            spec: MediaSpec::Image(ImageSpec {
                width: 2,
                height: 2,
                codec: "png".to_owned(),
            }),
            user_media: true,
            made_with: Vec::new(),
        });
        compile(
            &project,
            SHOT,
            Revision(3),
            &registry(),
            &[],
            &circumstances(),
        )
        .unwrap()
        .nodes[0]
            .key
    }

    /// Asset ids are per project, and the disk cache is shared across them.
    #[test]
    fn an_asset_param_keys_by_the_assets_bytes_not_its_id() {
        let key = source_key(1, b"one");

        assert_ne!(source_key(1, b"two"), key);
        assert_eq!(source_key(2, b"one"), key);
    }

    /// Which Nodes take and which make the user's media, in a graph where an
    /// Asset that is `imported`, or else came of prompts alone, is animated,
    /// and what that makes is tinted beside a prompt's still.
    fn users_media(imported: bool) -> Vec<(NodeId, bool, bool)> {
        let mut graph = Graph::default();
        let source = graph.add("source");
        graph.set(source, "asset", ParamValue::Asset(AssetId(1)));
        let animated = graph.add("animate");
        graph.connect(source, "media", animated, "first_image");
        let tinted = graph.add("tint");
        graph.connect(animated, "video", tinted, "frames");
        let restyled = graph.add("restyle");
        graph.connect(tinted, "video", restyled, "video");
        let prompt = graph.add("prompt");
        let still = graph.add("text_to_image");
        graph.connect(prompt, "text", still, "prompt");
        let mut project = project(graph);
        project.assets = a_still_and_a_video();
        project.assets[0].user_media = imported;
        let endpoints = [
            endpoint("still", &[Capability::TextToImage]),
            endpoint("restyle", &[Capability::ImageToVideo]),
        ];
        let dag = compile(
            &project,
            SHOT,
            Revision(3),
            &registry(),
            &endpoints,
            &circumstances(),
        );
        let nodes = dag.unwrap().nodes.into_iter();
        nodes
            .map(|node| (node.id, node.takes_user_media, node.makes_user_media))
            .collect()
    }

    #[test]
    fn what_derives_from_an_import_is_the_users_media_over_any_number_of_nodes() {
        let [source, animated, tinted, restyled, prompt, still] = [1, 2, 3, 4, 5, 6].map(NodeId);

        assert_eq!(
            users_media(true),
            [
                (source, true, true),
                (animated, true, true),
                (tinted, true, true),
                (restyled, true, true),
                (prompt, false, false),
                (still, false, false),
            ]
        );
        let any = |(_, takes, makes): &(NodeId, bool, bool)| *takes || *makes;
        assert!(!users_media(false).iter().any(any), "made from a prompt");
    }

    /// Text isn't media, so a Node that takes only text isn't sent any, but
    /// what it makes still derives from the import the text describes.
    #[test]
    fn text_made_from_an_import_is_not_media_but_what_is_made_from_it_is_derived() {
        let mut graph = Graph::default();
        let source = graph.add("source");
        graph.set(source, "asset", ParamValue::Asset(AssetId(1)));
        let heard = graph.add("listen");
        graph.connect(source, "media", heard, "sound");
        let still = graph.add("text_to_image");
        graph.connect(heard, "text", still, "prompt");
        let animated = graph.add("animate");
        graph.connect(still, "image", animated, "first_image");
        let mut project = project(graph);
        project.assets.push(Asset {
            correction: Default::default(),
            id: AssetId(1),
            name: "song.opus".to_owned(),
            blob: BlobHash::of(b"song"),
            spec: MediaSpec::Audio(AudioSpec {
                codec: "opus".to_owned(),
                sample_rate: 48_000,
                channels: 2,
                duration: Rational::whole(1),
            }),
            user_media: true,
            made_with: Vec::new(),
        });
        let dag = compile(
            &project,
            SHOT,
            Revision(3),
            &registry(),
            &[endpoint("still", &[Capability::TextToImage])],
            &circumstances(),
        );

        let node = |id| dag.as_ref().unwrap().nodes.iter().find(|n| n.id == id);
        let of = |id| node(id).map(|n| (n.takes_user_media, n.makes_user_media));
        assert_eq!(of(heard), Some((true, true)));
        assert_eq!(of(still), Some((false, true)));
        assert_eq!(of(animated), Some((true, true)));
    }

    /// Compiles an Asset source naming an Asset of `spec`, feeding the input
    /// `input` of a Node of type `to`.
    fn compile_source(spec: MediaSpec, to: &str, input: &str) -> Result<ExecutionDag, Error> {
        let mut graph = Graph::default();
        let source = graph.add("source");
        graph.set(source, "asset", ParamValue::Asset(AssetId(1)));
        let fed = graph.add(to);
        graph.connect(source, "media", fed, input);
        let mut project = project(graph);
        project.assets.push(Asset {
            correction: Default::default(),
            id: AssetId(1),
            name: "imported".to_owned(),
            blob: BlobHash::of(b"imported"),
            spec,
            user_media: true,
            made_with: Vec::new(),
        });
        compile(
            &project,
            SHOT,
            Revision(3),
            &registry(),
            &[],
            &circumstances(),
        )
    }

    #[test]
    fn an_asset_source_naming_audio_feeds_an_audio_input_and_no_picture_input() {
        let audio = || {
            MediaSpec::Audio(AudioSpec {
                codec: "mp3".to_owned(),
                sample_rate: 44_100,
                channels: 2,
                duration: Rational::whole(1),
            })
        };
        let still = MediaSpec::Image(ImageSpec {
            width: 2,
            height: 2,
            codec: "png".to_owned(),
        });

        let refused = errors(compile_source(audio(), "tint", "frames"));

        let [error] = &refused[..] else {
            panic!("expected one error, got {refused:#?}");
        };
        assert_eq!(
            *error,
            CompileError::MistypedConnection {
                from: PortRef::new(NodeId(1), "media"),
                from_type: PortType::Audio,
                to: PortRef::new(NodeId(2), "frames"),
                to_type: PortType::Frames,
            }
        );
        assert_eq!(
            error.to_string(),
            "Node 1's port \"media\" (audio) can't feed Node 2's port \"frames\" (frames)"
        );
        assert!(compile_source(audio(), "listen", "sound").is_ok());
        assert!(compile_source(still.clone(), "tint", "frames").is_ok());
        assert_eq!(
            errors(compile_source(still, "listen", "sound")).len(),
            1,
            "a picture is not sound"
        );
    }

    /// A still that is Asset 1, and a video that is Asset 2.
    fn a_still_and_a_video() -> Vec<Asset> {
        let still = MediaSpec::Image(ImageSpec {
            width: 2,
            height: 2,
            codec: "png".to_owned(),
        });
        let video = MediaSpec::Video(VideoSpec {
            width: 2,
            height: 2,
            codec: "vp9".to_owned(),
            frame_rate: Rational::whole(24),
            frames: 24,
            duration: Rational::whole(1),
            sound: None,
        });
        [("still.png", still), ("clip.webm", video)]
            .into_iter()
            .zip(1..)
            .map(|((name, spec), id)| Asset {
                correction: Default::default(),
                id: AssetId(id),
                name: name.to_owned(),
                blob: BlobHash::of(name.as_bytes()),
                spec,
                user_media: true,
                made_with: Vec::new(),
            })
            .collect()
    }

    /// What compile says of an Asset source, its param set to `asset`, that
    /// feeds the input `input` of a Node of type `to`.
    fn feeding(asset: Option<ParamValue>, to: &str, input: &str) -> Vec<CompileError> {
        let mut graph = Graph::default();
        let source = graph.add("source");
        if let Some(asset) = asset {
            graph.set(source, "asset", asset);
        }
        let fed = graph.add(to);
        graph.connect(source, "media", fed, input);
        let mut project = project(graph);
        project.assets = a_still_and_a_video();
        match compile(
            &project,
            SHOT,
            Revision(3),
            &registry(),
            &[],
            &circumstances(),
        ) {
            Ok(_) => Vec::new(),
            refused => errors(refused),
        }
    }

    #[test]
    fn an_asset_source_is_typed_by_the_asset_it_names() {
        let [still, video] = [1, 2].map(|id| Some(ParamValue::Asset(AssetId(id))));

        assert_eq!(feeding(still.clone(), "animate", "first_image"), []);
        assert_eq!(feeding(still, "tint", "frames"), [], "as in M1");
        assert_eq!(feeding(video.clone(), "tint", "frames"), [], "as in M1");
        let refused = feeding(video, "animate", "first_image");
        assert_eq!(
            refused,
            [CompileError::MistypedConnection {
                from: PortRef::new(NodeId(1), "media"),
                from_type: PortType::Video,
                to: PortRef::new(NodeId(2), "first_image"),
                to_type: PortType::Image,
            }]
        );
        assert_eq!(
            refused[0].to_string(),
            "Node 1's port \"media\" (video) can't feed Node 2's port \"first_image\" (image)"
        );
    }

    /// It is wired before its Asset is chosen, so the only thing wrong is
    /// what the user still has to do. Text it can never be.
    #[test]
    fn an_asset_source_with_no_asset_yet_may_feed_any_media_input() {
        let (node, param) = (NodeId(1), "asset".to_owned());

        for (to, input) in [
            ("animate", "first_image"),
            ("tint", "frames"),
            ("listen", "sound"),
        ] {
            assert_eq!(
                feeding(None, to, input),
                [CompileError::NoAsset {
                    node,
                    param: param.clone()
                }]
            );
            assert_eq!(
                feeding(Some(ParamValue::Asset(AssetId(9))), to, input),
                [CompileError::UnknownAsset {
                    node,
                    asset: AssetId(9)
                }]
            );
        }
        assert_eq!(feeding(None, "caption", "text").len(), 2);
    }

    #[test]
    fn a_still_is_generated_at_the_frame_size_and_no_rate() {
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        let still = graph.add("text_to_image");
        graph.connect(prompt, "text", still, "prompt");
        graph.output(still);

        let t2i = endpoint("t2i", &[Capability::TextToImage]);
        let dag = compile_with(graph, &[t2i]).unwrap();

        assert_eq!(
            dag.nodes[1].params,
            BTreeMap::from([(
                "frame_size".to_owned(),
                ParamValue::FrameSize(Format::new(1080, 1920).unwrap())
            )])
        );
    }

    /// Its key holds nothing of the picture, so projects of any Format and
    /// Edit Rate share it.
    #[test]
    fn a_sound_effect_has_a_length_and_no_picture() {
        let sounds = EndpointDescriptor {
            limits: Limits {
                durations: Durations::Between {
                    min: Rational::new(1, 2).unwrap(),
                    max: Rational::whole(30),
                    step: None,
                },
                ..Limits::default()
            },
            ..priced(
                "sounds",
                Capability::TextToSoundEffect,
                "0.01",
                PriceUnit::OutputSecond,
            )
        };
        let compiled = |asked: Rational| {
            let mut graph = Graph::default();
            let prompt = graph.add("prompt");
            let sound = graph.add("sound_effect");
            graph.connect(prompt, "text", sound, "prompt");
            graph.output(sound);
            graph.set(sound, "duration", ParamValue::Rational(asked));
            let dag = compile_with(graph, std::slice::from_ref(&sounds)).unwrap();
            let node = dag.nodes[1].clone();
            (node.params, node.cost.unwrap().to_string())
        };
        let duration =
            |seconds| BTreeMap::from([("duration".to_owned(), ParamValue::Rational(seconds))]);

        let whole = Rational::whole;
        assert_eq!(compiled(whole(5)), (duration(whole(5)), "$0.05".to_owned()));
        assert_eq!(
            compiled(Rational::ZERO),
            (duration(Rational::ZERO), "$0.30".to_owned()),
            "the Model decides, and it may be its longest"
        );
    }

    #[test]
    fn music_that_is_to_be_instrumental_goes_where_that_is_promised() {
        let sings = endpoint("sings", &[Capability::TextToMusic]);
        let promises = EndpointDescriptor {
            limits: Limits {
                instrumental: true,
                ..Limits::default()
            },
            // The last choice otherwise.
            quality: 0.1,
            ..endpoint("promises", &[Capability::TextToMusic])
        };
        let compiled = |instrumental, endpoints: &[EndpointDescriptor]| {
            let mut graph = Graph::default();
            let prompt = graph.add("prompt");
            let music = graph.add("text_to_music");
            graph.connect(prompt, "text", music, "prompt");
            graph.output(music);
            let instrumental = ParamValue::Bool(instrumental);
            graph.set(music, INSTRUMENTAL_PARAM, instrumental);
            compile_with(graph, endpoints)
        };
        let chosen = |instrumental, endpoints: &[EndpointDescriptor]| {
            let dag = compiled(instrumental, endpoints).unwrap();
            dag.nodes[1].endpoint.clone().unwrap().id.0
        };
        let both = [sings.clone(), promises];

        assert_eq!(chosen(false, &both), "sings");
        assert_eq!(chosen(true, &both), "promises");
        let refused = errors(compiled(true, &[sings]));
        let unmet = LimitUnmet::Instrumental;
        assert_eq!(
            refused[0].rejected()[0].reason,
            RejectionReason::LimitUnmet { unmet }
        );
    }

    /// It isn't ruled out for that, and what has no seed to begin with isn't
    /// told of.
    #[test]
    fn a_node_is_told_if_its_endpoint_takes_no_seed() {
        let warnings = |takes_seed| {
            let mut graph = Graph::default();
            let prompt = graph.add("prompt");
            let sound = graph.add("sound_effect");
            graph.connect(prompt, "text", sound, "prompt");
            graph.output(sound);
            graph.set(sound, "duration", ParamValue::Rational(Rational::whole(5)));
            let sounds = EndpointDescriptor {
                takes_seed,
                ..endpoint("sounds", &[Capability::TextToSoundEffect])
            };
            let dag = compile_with(graph, &[sounds]).unwrap();
            dag.nodes[1].warnings.clone()
        };

        assert_eq!(warnings(true), []);
        let seedless = warnings(false);
        assert_eq!(seedless, [CompileWarning::SeedWithoutEffect]);
        assert_eq!(
            seedless[0].to_string(),
            "the Endpoint takes no seed: the Node's has no effect"
        );
        assert!(!Capability::Alignment.goes_by_seed());
    }

    /// An Endpoint for `capability` that charges `amount` for each `per`.
    fn priced(
        id: &str,
        capability: Capability,
        amount: &str,
        per: PriceUnit,
    ) -> EndpointDescriptor {
        let checked = Date::new(2026, 12, 23).unwrap();
        EndpointDescriptor {
            price: Some(Price::new(amount.parse().unwrap(), per, checked)),
            ..endpoint(id, &[capability])
        }
    }

    /// One that makes vertical video of 5 or 10 seconds, at 720p or 1080p,
    /// for ten cents a second.
    fn limited() -> EndpointDescriptor {
        EndpointDescriptor {
            limits: Limits {
                aspects: vec![Aspect::new(9, 16).unwrap()],
                resolutions: [720, 1080].map(|r| Resolution::new(r).unwrap()).into(),
                durations: Durations::OneOf([5, 10].map(Rational::whole).into()),
                ..Limits::default()
            },
            ..priced("limited", T2V, "0.10", PriceUnit::OutputSecond)
        }
    }

    /// A prompt feeding a `sized_video` Output Node with `params` set.
    fn sized_video(params: &[(&str, ParamValue)]) -> Graph {
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        let video = graph.add("sized_video");
        graph.connect(prompt, "text", video, "prompt");
        for (name, value) in params {
            graph.set(video, name, value.clone());
        }
        graph.output(video);
        graph
    }

    fn duration(seconds: i64) -> (&'static str, ParamValue) {
        ("duration", ParamValue::Rational(Rational::whole(seconds)))
    }

    fn at(short_side: u32) -> (&'static str, ParamValue) {
        let named = ResolutionChoice::Named(Resolution::new(short_side).unwrap());
        ("resolution", ParamValue::Resolution(named))
    }

    fn size(width: u32, height: u32) -> (&'static str, ParamValue) {
        let size = Format::new(width, height).unwrap();
        ("frame_size", ParamValue::FrameSize(size))
    }

    fn dollars(written: &str) -> Estimate {
        Estimate::exactly(written.parse().unwrap())
    }

    #[test]
    fn a_node_is_compiled_to_what_its_endpoint_makes_and_costed_for_that() {
        let graph = sized_video(&[duration(6)]);

        let dag = compile_with(graph, &[limited()]).unwrap();

        let video = &dag.nodes[1];
        for (name, value) in [duration(10), at(1080), size(1080, 1920)] {
            assert_eq!(video.params.get(name), Some(&value), "{name}");
        }
        assert_eq!(video.cost, Some(dollars("1.00")), "for ten seconds");
        assert_eq!(
            video.warnings,
            [CompileWarning::LongerDuration {
                asked: Rational::whole(6),
                made: Rational::whole(10),
            }]
        );
        assert_eq!((dag.cost, dag.est_cost_usd), (dollars("1.00"), 1.0));
        assert_eq!(dag.nodes[0].cost, None, "a prompt has no Job");
    }

    #[test]
    fn what_was_fitted_is_in_the_key_and_what_was_asked_is_not() {
        let key = |params: &[(&str, ParamValue)]| {
            compile_with(sized_video(params), &[limited()])
                .unwrap()
                .nodes[1]
                .key
        };
        let ten_seconds = key(&[duration(10)]);

        assert_eq!(key(&[duration(6)]), ten_seconds, "the same ten seconds");
        assert_eq!(key(&[duration(6), at(1080)]), ten_seconds);
        assert_ne!(key(&[duration(5)]), ten_seconds);
        assert_ne!(key(&[duration(6), at(720)]), ten_seconds);
    }

    /// M1's and M2's Nodes had no resolution param. An Endpoint that renders
    /// any size leaves none behind, so what they paid for is still found.
    #[test]
    fn a_node_that_needs_no_fitting_keeps_the_key_it_had() {
        let old = keys("A lighthouse", 0).1;
        let mut graph = sized_video(&[]);
        graph.set(
            NodeId(1),
            "text",
            ParamValue::Text("A lighthouse".to_owned()),
        );
        let unlimited = endpoint("test/text-to-video", &[T2V]);

        let mut dag = compile_with(graph, &[unlimited]).unwrap();

        let video = &mut dag.nodes[1];
        assert!(!video.params.contains_key("resolution"));
        // The only difference left is this test's name for the type.
        video.node_type = NodeTypeId::new("text_to_video");
        let upstream = BTreeMap::from([(NodeId(1), dag.nodes[0].key)]);
        assert_eq!(dag.nodes[1].content_key(None, &known(&upstream)), old);
    }

    #[test]
    fn asking_for_more_than_the_pinned_endpoint_offers_does_not_compile() {
        let unmet = |params: &[(&str, ParamValue)]| {
            let mut graph = sized_video(params);
            graph.pin(NodeId(2), "limited");
            let refused = errors(compile_with(graph, &[limited()]));
            let [error] = &refused[..] else {
                panic!("expected one error, got {refused:#?}");
            };
            assert_eq!(error.nodes(), [NodeId(2)]);
            error.to_string()
        };

        assert_eq!(
            unmet(&[duration(11)]),
            "Node 2 can't use limited: it makes at most 10 s, not 11 s"
        );
        assert_eq!(
            unmet(&[at(480)]),
            "Node 2 can't use limited: it doesn't offer 480p, only 720p, 1080p"
        );
    }

    #[test]
    fn each_node_is_priced_by_what_it_makes_and_the_full_cost_is_their_sum() {
        let mut graph = sized_video(&[duration(5)]);
        let still = graph.add("text_to_image");
        graph.connect(NodeId(1), "text", still, "prompt");
        let t2i = Capability::TextToImage;

        let dag = compile_with(
            graph,
            &[limited(), priced("t2i", t2i, "0.01", PriceUnit::Megapixel)],
        )
        .unwrap();

        let costs: Vec<_> = dag.nodes.iter().map(|node| node.cost).collect();
        // 1080 × 1920 is 2.0736 megapixels.
        assert_eq!(
            costs,
            [None, Some(dollars("0.50")), Some(dollars("0.020736"))]
        );
        assert_eq!(dag.cost, dollars("0.520736"));
        let plan = dag.plan(Some(&[still])).unwrap();
        assert_eq!(plan.dag.cost, dollars("0.020736"), "of a part of it");
        assert_eq!(plan.dag.est_cost_usd, 0.020736);
    }

    /// A second of video from a `restyle` Node costs ten cents.
    fn restyled(graph: Graph, assets: Vec<Asset>) -> ExecutionDag {
        let mut project = project(graph);
        project.assets = assets;
        let restyle = priced(
            "restyle",
            Capability::ImageToVideo,
            "0.10",
            PriceUnit::OutputSecond,
        );
        compile(
            &project,
            SHOT,
            Revision(3),
            &registry(),
            &[restyle, limited()],
            &circumstances(),
        )
        .unwrap()
    }

    /// An Asset source for Asset `asset`.
    fn source(graph: &mut Graph, asset: u64) -> NodeId {
        let source = graph.add("source");
        graph.set(source, "asset", ParamValue::Asset(AssetId(asset)));
        source
    }

    #[test]
    fn a_node_as_long_as_its_input_is_priced_by_the_assets_length() {
        let mut graph = Graph::default();
        let clip = source(&mut graph, 2);
        let restyle = graph.add("restyle");
        graph.connect(clip, "media", restyle, "video");

        let dag = restyled(graph, a_still_and_a_video());

        assert_eq!(dag.nodes[1].cost, Some(dollars("0.10")), "one second");
    }

    #[test]
    fn a_node_as_long_as_its_input_is_priced_by_the_upstream_nodes_fitted_length() {
        let mut graph = sized_video(&[duration(6)]);
        let first = graph.add("restyle");
        graph.connect(NodeId(2), "video", first, "video");
        let second = graph.add("restyle");
        graph.connect(first, "video", second, "video");

        let dag = restyled(graph, Vec::new());

        // Ten seconds, not the six asked for, and passed on again.
        assert_eq!(dag.nodes[2].cost, Some(dollars("1.00")));
        assert_eq!(dag.nodes[3].cost, Some(dollars("1.00")));
        assert_eq!(dag.cost, dollars("3.00"));
    }

    #[test]
    fn a_length_nobody_knows_yet_makes_the_node_and_every_total_a_minimum() {
        let mut graph = sized_video(&[duration(5)]);
        let clip = source(&mut graph, 2);
        // What a tint makes of a video isn't known before it runs.
        let tint = graph.add("tint");
        graph.connect(clip, "media", tint, "frames");
        let restyle = graph.add("restyle");
        graph.connect(tint, "video", restyle, "video");

        let dag = restyled(graph, a_still_and_a_video());

        let cost = |id: NodeId| dag.nodes.iter().find(|n| n.id == id).unwrap().cost;
        let at_least = |written: &str| Estimate {
            minimum: true,
            ..dollars(written)
        };
        assert_eq!(cost(NodeId(2)), Some(dollars("0.50")), "known");
        assert_eq!(cost(restyle), Some(at_least("0")));
        assert_eq!(dag.cost, at_least("0.50"));
        let known = dag.clone().plan(Some(&[NodeId(2)])).unwrap();
        assert_eq!(known.dag.cost, dollars("0.50"));
        let unknown = dag.plan(Some(&[restyle])).unwrap();
        assert_eq!(unknown.dag.cost, at_least("0"));
    }

    fn a_video_of(seconds: i64) -> MediaSpec {
        MediaSpec::Video(VideoSpec {
            width: 640,
            height: 360,
            codec: "vp9".to_owned(),
            frame_rate: Rational::whole(24),
            frames: 24 * seconds as u64,
            duration: Rational::whole(seconds),
            sound: Some(VideoSound::Silent { note: None }),
        })
    }

    fn a_sound_of(seconds: i64) -> MediaSpec {
        MediaSpec::Audio(AudioSpec {
            codec: "pcm_s16le".to_owned(),
            sample_rate: 48_000,
            channels: 1,
            duration: Rational::whole(seconds),
        })
    }

    /// Two Endpoints that sync lips: `brief` takes up to five seconds of video,
    /// for a cent each, and `long` takes any length, for ten.
    fn that_sync_lips() -> [EndpointDescriptor; 2] {
        let priced = |id, amount| priced(id, Capability::LipSync, amount, PriceUnit::OutputSecond);
        let up_to = |max| Durations::Between {
            min: Rational::ZERO,
            max: Rational::whole(max),
            step: None,
        };
        [
            EndpointDescriptor {
                limits: Limits {
                    durations: up_to(5),
                    ..Limits::default()
                },
                ..priced("brief", "0.01")
            },
            EndpointDescriptor {
                limits: Limits {
                    sound: up_to(60),
                    ..Limits::default()
                },
                ..priced("long", "0.10")
            },
        ]
    }

    #[test]
    fn a_synced_video_is_as_large_and_as_long_as_the_one_given_and_its_sound_no_longer() {
        let synced = |sound: i64, video: i64| {
            let mut graph = Graph::default();
            let [seen, heard] = [1, 2].map(|asset| source(&mut graph, asset));
            let lips = graph.add("lip_sync");
            graph.connect(seen, "media", lips, "video");
            graph.connect(heard, "media", lips, "audio");
            graph.output(lips);
            let mut project = project(graph);
            let asset = |id, spec| Asset {
                correction: Default::default(),
                id: AssetId(id),
                name: format!("{id}"),
                blob: BlobHash::of(&[id as u8]),
                spec,
                user_media: true,
                made_with: Vec::new(),
            };
            project.assets = vec![asset(1, a_video_of(video)), asset(2, a_sound_of(sound))];
            let compiled = compile_asking(
                &project,
                SHOT,
                Revision(3),
                &registry(),
                &that_sync_lips(),
                &circumstances(),
                &|_, _| None,
            );
            compiled.map(|(dag, asks)| (dag.nodes[2].clone(), asks.0[&NodeId(3)].clone()))
        };

        let (lips, ask) = synced(1, 3).unwrap();
        assert_eq!(
            lips.cost,
            Some(dollars("0.03")),
            "of the video, not the sound"
        );
        assert_eq!(ask.made, Extent::of(&a_video_of(3)));
        let filled_up = SoundWish::Lasts(Rational::whole(3));
        assert_eq!(ask.wishes.sound, Some(filled_up));
        assert!(
            lips.params.is_empty(),
            "the video says it all: {:?}",
            lips.params
        );

        let (lips, _) = synced(3, 3).unwrap();
        assert_eq!(lips.cost, Some(dollars("0.03")));

        let errors = errors(synced(4, 3).map(|_| unreachable!("it is too long")));
        assert_eq!(
            errors,
            [CompileError::SoundOutlastsVideo {
                node: NodeId(3),
                sound: Rational::whole(4),
                video: Rational::whole(3),
            }]
        );
        let said = errors[0].to_string();
        assert!(said.contains("4 s") && said.contains("3 s"), "{said}");

        let (lips, _) = synced(1, 9).unwrap();
        assert_eq!(
            lips.endpoint.unwrap().id.0,
            "long",
            "a known length rules out"
        );
        let Err(Error::GraphInvalid { errors, .. }) = synced(1, 61) else {
            panic!("nobody takes that");
        };
        let why: Vec<_> = errors[0].rejected().iter().map(|r| &r.reason).collect();
        let (given, most) = (Rational::whole(61), Rational::whole);
        let [brief, long] = [
            LimitUnmet::Duration {
                asked: given,
                longest: most(5),
            },
            LimitUnmet::SoundTooLong {
                given,
                longest: most(60),
            },
        ]
        .map(|unmet| RejectionReason::LimitUnmet { unmet });
        assert_eq!(why, [&brief, &long]);
    }

    #[test]
    fn a_talking_video_is_as_long_as_its_sound_at_a_size_of_its_own() {
        let mut graph = Graph::default();
        let [seen, heard] = [1, 2].map(|asset| source(&mut graph, asset));
        let talks = graph.add("talking_video");
        graph.connect(seen, "media", talks, "image");
        graph.connect(heard, "media", talks, "audio");
        graph.output(talks);
        let mut project = project(graph);
        project.assets = a_still_and_a_video();
        project.assets[1].spec = a_sound_of(7);
        let talking = Capability::TalkingVideo;
        let compiled = compile_asking(
            &project,
            SHOT,
            Revision(3),
            &registry(),
            &[priced("talking", talking, "0.10", PriceUnit::OutputSecond)],
            &circumstances(),
            &|_, _| None,
        );
        let (dag, asks) = compiled.unwrap();
        let (node, ask) = (&dag.nodes[2], &asks.0[&talks]);

        let length = Rational::whole(7);
        assert_eq!(node.cost, Some(dollars("0.70")));
        assert!(node.params.is_empty(), "{:?}", node.params);
        assert_eq!(ask.wishes.pictures, [Format::new(2, 2).unwrap()]);
        assert_eq!(ask.wishes.sound, Some(SoundWish::Lasts(length)));
        let of_that_length = Extent {
            duration: Some(length),
            ..Extent::default()
        };
        assert_eq!(ask.made, of_that_length);
    }

    /// Every view has to be one that the Endpoint takes, in kind and in size. A pin
    /// gets past none of it.
    #[test]
    fn what_is_made_in_3d_goes_where_its_kind_its_views_and_its_materials_are_taken() {
        let made_of = |kinds: &[ThreeDKind], views: &[SideView], pbr_materials| Limits {
            three_d: crate::ThreeDLimits {
                kinds: kinds.to_vec(),
                views: views.to_vec(),
                pbr_materials,
            },
            ..Limits::default()
        };
        let endpoints = [
            ("front", "0.10", made_of(&[ThreeDKind::Mesh], &[], true)),
            ("views", "0.20", {
                let mut limits = made_of(&[ThreeDKind::Mesh], &SideView::ALL, false);
                limits.picture.sides = Some(crate::SideRange { fewest: 2, most: 9 });
                limits
            }),
            ("splat", "0.05", made_of(&[ThreeDKind::Splat], &[], false)),
        ]
        .map(|(id, amount, limits)| EndpointDescriptor {
            limits,
            ..priced(id, Capability::ImageTo3D, amount, PriceUnit::Job)
        });
        let compiled = |left: Option<u64>, set: &[(&str, ParamValue)], pin: Option<&str>| {
            let mut graph = Graph::default();
            let front = source(&mut graph, 1);
            let makes = graph.add("image_to_3d");
            graph.connect(front, "media", makes, "front");
            let back = source(&mut graph, 1);
            graph.connect(back, "media", makes, "back");
            if let Some(asset) = left {
                let left = source(&mut graph, asset);
                graph.connect(left, "media", makes, "left");
            }
            for (name, value) in set {
                graph.set(makes, name, value.clone());
            }
            let node = graph.0.nodes.iter_mut().find(|node| node.id == makes);
            node.unwrap().pin = pin.map(|id| NodePin::Endpoint(EndpointId(id.to_owned())));
            let mut project = project(graph);
            project.assets = a_still_and_a_video();
            let mut small = project.assets[0].clone();
            small.id = AssetId(7);
            if let MediaSpec::Image(image) = &mut small.spec {
                image.width = 1;
            }
            project.assets.push(small);
            let dag = compile(
                &project,
                SHOT,
                Revision(3),
                &registry(),
                &endpoints,
                &circumstances(),
            );
            dag.map(|dag| dag.nodes.into_iter().find(|node| node.id == makes).unwrap())
        };
        let why = |compiled: Result<DagNode, Error>| -> Vec<String> {
            let Err(Error::GraphInvalid { errors, .. }) = compiled else {
                panic!("it compiles");
            };
            match &errors[0] {
                CompileError::NoEligibleEndpoint { rejected, .. } => {
                    rejected.iter().map(ToString::to_string).collect()
                }
                CompileError::LimitUnmet { unmet, .. } => vec![unmet.to_string()],
                other => panic!("unexpected {other:?}"),
            }
        };

        let node = compiled(Some(1), &[], None).unwrap();
        assert_eq!(node.endpoint.unwrap().id.0, "views");
        assert_eq!(node.cost, Some(dollars("0.20")));
        let rejected: Vec<String> = node.rejected.iter().map(ToString::to_string).collect();
        assert_eq!(
            rejected,
            [
                "front: it takes the front alone, and no left or back view",
                "splat: it makes no mesh, only a splat",
            ]
        );

        let splat = [(KIND_PARAM, ParamValue::ThreeDKind(ThreeDKind::Splat))];
        assert_eq!(
            why(compiled(None, &splat, None)),
            [
                "front: it makes no splat, only a mesh",
                "splat: it takes the front alone, and no back view",
                "views: it makes no splat, only a mesh",
            ]
        );
        let materials = [(PBR_MATERIALS_PARAM, ParamValue::Bool(true))];
        assert_eq!(
            why(compiled(None, &materials, Some("views"))),
            ["it makes no physically based materials"]
        );
        assert_eq!(
            why(compiled(Some(7), &[], Some("views"))),
            ["it takes pictures of 2 to 9 pixels a side, not 1x2"]
        );
    }

    /// The graph's lengths are known only once its first Nodes have run.
    #[test]
    fn what_was_made_before_tells_costs_and_errors_and_changes_no_key_and_no_choice() {
        let mut graph = Graph::default();
        let footage = source(&mut graph, 2);
        let tint = graph.add("tint");
        graph.connect(footage, "media", tint, "frames");
        let prompt = graph.add("prompt");
        let sound = graph.add("sound_effect");
        graph.connect(prompt, "text", sound, "prompt");
        let lips = graph.add("lip_sync");
        graph.connect(tint, "video", lips, "video");
        graph.connect(sound, "audio", lips, "audio");
        graph.output(lips);
        let mut project = project(graph);
        project.assets = a_still_and_a_video();
        let [brief, long] = that_sync_lips();
        let endpoints = [
            brief,
            long,
            endpoint("sounds", &[Capability::TextToSoundEffect]),
        ];
        let compiled = |video: Option<i64>, heard: Option<i64>| {
            let made_before = |node: &DagNode, _: &Asks| match node.id {
                id if id == tint => video.map(a_video_of).map(earlier),
                id if id == sound => heard.map(a_sound_of).map(earlier),
                _ => None,
            };
            let compiled = compile_asking(
                &project,
                SHOT,
                Revision(3),
                &registry(),
                &endpoints,
                &circumstances(),
                &made_before,
            );
            compiled.map(|(dag, _)| dag)
        };
        let of_lips = |dag: &ExecutionDag| {
            let node = dag.nodes.iter().find(|node| node.id == lips);
            node.unwrap().clone()
        };

        let unmade = compiled(None, None).unwrap();
        let before = of_lips(&unmade);
        assert!(before.cost.unwrap().minimum);
        assert_eq!(before.endpoint.as_ref().unwrap().id.0, "brief");

        let made = compiled(Some(3), Some(2)).unwrap();
        let after = of_lips(&made);
        assert_eq!(after.cost, Some(dollars("0.03")));
        assert!(!made.cost.minimum);
        let (cost, sound_length) = (after.cost, after.sound_length);
        assert_eq!(
            after,
            DagNode {
                cost,
                sound_length,
                ..before
            }
        );
        let keys = |dag: &ExecutionDag| Vec::from_iter(dag.nodes.iter().map(|node| node.key));
        assert_eq!(keys(&made), keys(&unmade));

        assert_eq!(
            errors(compiled(Some(3), Some(4))),
            [CompileError::SoundOutlastsVideo {
                node: lips,
                sound: Rational::whole(4),
                video: Rational::whole(3),
            }]
        );
        // The other could do it. But a graph isn't to ask for something else
        // for as long as a cache holds what feeds it.
        let errors = errors(compiled(Some(9), None));
        let unmet = LimitUnmet::Duration {
            asked: Rational::whole(9),
            longest: Rational::whole(5),
        };
        assert_eq!(
            errors,
            [CompileError::ChosenRuledOut {
                node: lips,
                endpoint: EndpointId("brief".to_owned()),
                reason: RejectionReason::LimitUnmet { unmet },
            }]
        );
        let said = errors[0].to_string();
        assert!(said.ends_with("Pin it to another"), "{said}");
    }

    fn earlier(media: MediaSpec) -> Earlier {
        Earlier { media: Some(media) }
    }

    /// A Lip-sync Node, and the Node `video` of `graph` that makes its video. Its
    /// sound is the Asset 3, of so many seconds.
    fn synced_to(graph: &mut Graph, video: NodeId) -> NodeId {
        let heard = source(graph, 3);
        let lips = graph.add("lip_sync");
        graph.connect(video, "video", lips, "video");
        graph.connect(heard, "media", lips, "audio");
        graph.output(lips);
        lips
    }

    fn with_a_sound_of(seconds: i64, graph: Graph) -> Project {
        let mut project = project(graph);
        project.assets = a_still_and_a_video();
        project.assets.push(Asset {
            correction: Default::default(),
            id: AssetId(3),
            name: "line".to_owned(),
            blob: BlobHash::of(b"line"),
            spec: a_sound_of(seconds),
            user_media: true,
            made_with: Vec::new(),
        });
        project
    }

    #[test]
    fn the_video_of_a_sound_is_no_shorter_than_that_even_if_it_is_not_made_yet() {
        let synced = |seconds: i64| {
            let mut graph = Graph::default();
            let footage = source(&mut graph, 2);
            let tint = graph.add("tint");
            graph.connect(footage, "media", tint, "frames");
            synced_to(&mut graph, tint);
            compile(
                &with_a_sound_of(seconds, graph),
                SHOT,
                Revision(3),
                &registry(),
                &that_sync_lips(),
                &circumstances(),
            )
        };
        let chosen = |seconds| {
            let dag = synced(seconds).unwrap();
            dag.nodes
                .last()
                .unwrap()
                .endpoint
                .as_ref()
                .unwrap()
                .id
                .0
                .clone()
        };
        assert_eq!(chosen(1), "brief", "it may well be longer");
        assert_eq!(chosen(9), "long");

        let errors = errors(synced(61));
        let why: Vec<_> = errors[0].rejected().iter().map(|r| &r.reason).collect();
        let (given, most) = (Rational::whole(61), Rational::whole);
        let [brief, long] = [
            LimitUnmet::Duration {
                asked: given,
                longest: most(5),
            },
            LimitUnmet::SoundTooLong {
                given,
                longest: most(60),
            },
        ]
        .map(|unmet| RejectionReason::LimitUnmet { unmet });
        assert_eq!(why, [&brief, &long]);
    }

    /// What was made may be longer than what was asked for. That shows once it is
    /// there, and may then cost more than a Job is to cost.
    #[test]
    fn what_was_made_is_as_long_as_it_is_and_the_cap_is_on_jobs_still_to_come() {
        let mut graph = sized_video(&[duration(3)]);
        let filmed = NodeId(2);
        let lips = synced_to(&mut graph, filmed);
        let mut project = with_a_sound_of(1, graph);
        project.routing_policy.per_job_cap = Some(dollars("0.03").usd);
        let [brief, long] = that_sync_lips();
        let free = PriceUnit::OutputSecond;
        let films = priced("films", Capability::TextToVideo, "0", free);
        let endpoints = [films, brief, long];
        let compiled = |project: &Project, filmed_before: bool, synced_before: bool| {
            let made_before = |node: &DagNode, _: &Asks| {
                let is_there = match node.id {
                    id if id == filmed => filmed_before,
                    id => id == lips && synced_before,
                };
                is_there.then(|| earlier(a_video_of(4)))
            };
            let compiled = compile_asking(
                project,
                SHOT,
                Revision(3),
                &registry(),
                &endpoints,
                &circumstances(),
                &made_before,
            );
            compiled.map(|(dag, _)| dag.nodes.last().unwrap().cost.unwrap())
        };

        assert_eq!(compiled(&project, false, false), Ok(dollars("0.03")));
        let errors = errors(compiled(&project, true, false).map(|_| unreachable!("too dear")));
        let over = RejectionReason::OverJobCap {
            estimate: dollars("0.04"),
            cap: dollars("0.03").usd,
        };
        assert_eq!(
            errors,
            [CompileError::ChosenRuledOut {
                node: lips,
                endpoint: EndpointId("brief".to_owned()),
                reason: over,
            }]
        );
        let said = errors[0].to_string();
        assert!(said.contains("Pin it to that one"), "{said}");

        assert_eq!(compiled(&project, true, true), Ok(dollars("0.04")), "paid");
        let graph = project.graph_mut(SHOT).unwrap();
        let node = graph.nodes.iter_mut().find(|node| node.id == lips).unwrap();
        node.pin = Some(NodePin::Endpoint(EndpointId("brief".to_owned())));
        assert_eq!(compiled(&project, true, false), Ok(dollars("0.04")));
    }

    /// The Asset `asset` through two depth Nodes to the input `port` of a
    /// Node of type `to`, compiled with these limits on depth.
    fn mapped_twice(asset: u64, limits: Limits, to: &str, port: &str) -> Vec<CompileError> {
        let mut graph = Graph::default();
        let given = source(&mut graph, asset);
        let first = graph.add("depth");
        graph.connect(given, "media", first, "media");
        let second = graph.add("depth");
        graph.connect(first, "depth", second, "media");
        let last = graph.add(to);
        graph.connect(second, "depth", last, port);
        let mut project = project(graph);
        project.assets = a_still_and_a_video();
        let endpoint = EndpointDescriptor {
            limits,
            ..endpoint("depth", &[Capability::DepthEstimation])
        };
        let at = Revision(3);
        let compiled = compile(
            &project,
            SHOT,
            at,
            &registry(),
            &[endpoint],
            &circumstances(),
        );
        match compiled {
            Ok(_) => Vec::new(),
            compiled => errors(compiled),
        }
    }

    #[test]
    fn a_map_is_of_the_kind_of_media_it_is_the_map_of() {
        let (still, clip) = (1, 2);
        let any = Limits::default;

        assert_eq!(mapped_twice(still, any(), "animate", "first_image"), []);
        assert_eq!(mapped_twice(clip, any(), "tint", "frames"), []);
        let refused = mapped_twice(clip, any(), "animate", "first_image");
        assert_eq!(
            refused,
            [CompileError::MistypedConnection {
                from: PortRef::new(NodeId(3), "depth"),
                from_type: PortType::Video,
                to: PortRef::new(NodeId(4), "first_image"),
                to_type: PortType::Image,
            }]
        );
        assert_eq!(
            mapped_twice(clip, any(), "listen", "sound"),
            [CompileError::NoSound {
                node: NodeId(4),
                port: "sound".to_owned(),
                note: None,
            }]
        );

        let stills = Limits {
            inputs: vec![MediaKind::Image],
            ..any()
        };
        assert_eq!(mapped_twice(still, stills.clone(), "tint", "frames"), []);
        assert_eq!(
            mapped_twice(clip, stills, "tint", "frames").len(),
            2,
            "neither map"
        );
    }

    #[test]
    fn a_circle_of_nodes_that_follow_each_other_is_only_a_circle() {
        let mut graph = Graph::default();
        let (one, other) = (graph.add("depth"), graph.add("depth"));
        graph.connect(one, "depth", other, "media");
        graph.connect(other, "depth", one, "media");

        let compiled = compile_with(graph, &[endpoint("depth", &[Capability::DepthEstimation])]);

        let nodes = vec![one, other];
        assert_eq!(errors(compiled), [CompileError::Cycle { nodes }]);
    }

    #[test]
    fn a_video_with_more_frames_than_the_endpoint_takes_rules_it_out() {
        let at_most = |most| Limits {
            source_frames: Some(most),
            ..Limits::default()
        };

        assert_eq!(mapped_twice(2, at_most(24), "tint", "frames"), []);
        let refused = mapped_twice(2, at_most(23), "tint", "frames");
        let [CompileError::NoEligibleEndpoint { rejected, .. }] = &refused[..] else {
            panic!("expected one error, got {refused:#?}");
        };
        assert_eq!(
            rejected[0].reason,
            RejectionReason::LimitUnmet {
                unmet: LimitUnmet::SourceFrames {
                    given: 24,
                    most: 23
                },
            }
        );
    }

    #[test]
    fn an_endpoint_that_takes_no_video_is_not_given_one() {
        let mut graph = Graph::default();
        let clip = source(&mut graph, 2);
        let restyle = graph.add("restyle");
        graph.connect(clip, "media", restyle, "video");
        let mut project = project(graph);
        project.assets = a_still_and_a_video();
        let mut images_only = endpoint("i2v", &[Capability::ImageToVideo]);
        images_only.limits.inputs = vec![MediaKind::Image];

        let refused = errors(compile(
            &project,
            SHOT,
            Revision(3),
            &registry(),
            &[images_only],
            &circumstances(),
        ));

        assert_eq!(
            refused,
            [CompileError::NoEligibleEndpoint {
                node: restyle,
                capability: Capability::ImageToVideo,
                rejected: vec![Rejection {
                    endpoint: EndpointId("i2v".to_owned()),
                    reason: RejectionReason::LimitUnmet {
                        unmet: LimitUnmet::Input {
                            kind: MediaKind::Video
                        },
                    },
                }],
            }]
        );
    }

    #[test]
    fn a_frames_input_accepts_video() {
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        let video = graph.add("text_to_video");
        let tint = graph.add("tint");
        graph.connect(prompt, "text", video, "prompt");
        graph.connect(video, "video", tint, "frames");
        graph.output(tint);

        let dag = compile_with(graph, &[endpoint("t2v", &[T2V])]).unwrap();

        assert_eq!(dag.nodes.len(), 3);
        assert_eq!(dag.est_cost_usd, 0.25);
    }

    /// A Take holds no mesh and no splat, and neither is a picture.
    #[test]
    fn three_d_media_is_no_deliverable_and_no_picture() {
        let bounds = BoundingBox {
            from: [Millionths::ZERO; 3],
            to: [Millionths::ONE; 3],
        };
        let mesh = MediaSpec::Mesh(MeshSpec {
            triangles: 12,
            materials: 1,
            bounds,
            animated: false,
        });
        let splat = MediaSpec::Splat(SplatSpec {
            gaussians: 1,
            degree: 0,
            upright: Default::default(),
            bounds,
        });
        for spec in [mesh, splat] {
            let mut graph = Graph::default();
            let source = graph.add("source");
            let tint = graph.add("tint");
            graph.connect(source, "media", tint, "frames");
            graph.output(source);
            graph.set(source, "asset", ParamValue::Asset(AssetId(1)));
            let mut project = project(graph);
            project.assets.push(crate::Asset {
                correction: Default::default(),
                id: AssetId(1),
                name: "chair".to_owned(),
                blob: BlobHash::of(b"chair"),
                spec,
                user_media: true,
                made_with: Vec::new(),
            });

            let compiled = compile(
                &project,
                SHOT,
                Revision(1),
                &registry(),
                &[],
                &circumstances(),
            );

            assert_eq!(
                errors(compiled),
                [
                    CompileError::OutputNodeIsThreeD { node: source },
                    CompileError::MistypedConnection {
                        from: PortRef::new(source, "media"),
                        from_type: PortType::ThreeD,
                        to: PortRef::new(tint, "frames"),
                        to_type: PortType::Frames,
                    },
                ]
            );
        }
    }

    /// It feeds what takes one, and is no Output Node's deliverable.
    #[test]
    fn a_pose_track_is_not_media() {
        let posed = |then: &str, input: &str, is_output| {
            let mut graph = Graph::default();
            let prompt = graph.add("prompt");
            let video = graph.add("text_to_video");
            let pose = graph.add("pose");
            let after = graph.add(then);
            graph.connect(prompt, "text", video, "prompt");
            graph.connect(video, "video", pose, "media");
            graph.connect(pose, "poses", after, input);
            if is_output {
                graph.output(pose);
            }
            let endpoints = [
                endpoint("t2v", &[T2V]),
                endpoint("dwpose", &[Capability::PoseEstimation]),
            ];
            (pose, after, compile_with(graph, &endpoints))
        };

        let (.., fed) = posed("smooth", "poses", false);
        let (pose, _, delivered) = posed("smooth", "poses", true);
        let (from, to, tinted) = posed("tint", "frames", false);

        assert_eq!(fed.unwrap().nodes.len(), 4);
        assert_eq!(
            errors(delivered),
            [CompileError::OutputNodeNotMedia { node: pose }]
        );
        assert_eq!(
            errors(tinted),
            [CompileError::MistypedConnection {
                from: PortRef::new(from, "poses"),
                from_type: PortType::PoseTrack,
                to: PortRef::new(to, "frames"),
                to_type: PortType::Frames,
            }]
        );
    }

    /// `SHOT` with its camera dollying `ahead` metres, whose Set source feeds
    /// the `camera` input of a Text to video Node, compiled.
    fn directed(ahead: f64, is_wired: bool) -> ExecutionDag {
        let mut registry = registry_with_steered();
        let mut directed = registry
            .get(&NodeTypeId::new("text_to_video"))
            .unwrap()
            .clone();
        directed.id = NodeTypeId::new("directed");
        let camera = PortDecl::optional("camera", PortType::Camera);
        directed.inputs.push(camera);
        let set_source = NodeTypeDescriptor {
            reads_set: true,
            ..node_type(
                "set_source",
                &[],
                &[("camera", PortType::Camera)],
                &[],
                None,
            )
        };
        for descriptor in [directed, set_source] {
            registry
                .register(descriptor, std::sync::Arc::new(crate::run::tests::NoOp))
                .unwrap();
        }
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        let set = graph.add("set_source");
        let video = graph.add("directed");
        graph.connect(prompt, "text", video, "prompt");
        if is_wired {
            graph.connect(set, "camera", video, "camera");
        }
        let mut project = project(graph);
        let shot = project.storyboard.shot_mut(SHOT_ID).unwrap();
        let dolly = crate::camera_moves::CameraMove {
            direction: crate::camera_moves::MoveDirection::DollyIn,
            amount: crate::camera::Millionths::new(ahead).unwrap(),
            start: Rational::ZERO,
            end: Rational::whole(2),
        };
        shot.set.camera = shot.set.camera.with_moves(&[dolly]).unwrap();
        compile(
            &project,
            SHOT,
            Revision(1),
            &registry,
            &[endpoint("text-to-video", &[T2V])],
            &circumstances(),
        )
        .unwrap()
    }

    #[test]
    fn a_set_is_in_the_dag_and_in_the_keys_of_what_it_feeds_alone() {
        let keys = |dag: &ExecutionDag| dag.nodes.iter().map(|n| n.key).collect::<Vec<_>>();
        let (near, far) = (directed(1.0, true), directed(2.0, true));
        let (unwired, unwired_far) = (directed(1.0, false), directed(2.0, false));

        let sets: Vec<_> = near.nodes.iter().map(|n| n.set.as_ref()).collect();
        assert!(matches!(sets[..], [None, Some(set), None] if !set.camera.is_still()));
        let same: Vec<_> = (keys(&near).iter().zip(keys(&far)))
            .map(|(near, far)| *near == far)
            .collect();
        assert_eq!(same, [true, false, false], "the prompt, the Set, the video");
        assert_eq!(keys(&unwired)[2], keys(&unwired_far)[2]);
    }

    const ANA: CharacterId = CharacterId(1);
    const REX: CharacterId = CharacterId(2);

    /// A project of two Characters, whose only Shot makes a video of `shown`
    /// and one of nobody. Ana has the images 1, 2 and 3, and Rex has 4.
    fn casting(shown: &[CharacterId]) -> Project {
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        for characters in [shown, &[]] {
            let video = graph.add("cast_video");
            graph.connect(prompt, "text", video, "prompt");
            let characters = ParamValue::Characters(characters.to_vec());
            graph.set(video, CHARACTERS_PARAM, characters);
        }
        let mut project = project(graph);
        project.assets = (1..=4)
            .map(|id| Asset {
                correction: Default::default(),
                id: AssetId(id),
                name: format!("{id}.png"),
                blob: BlobHash::of(&id.to_le_bytes()),
                spec: MediaSpec::Image(ImageSpec {
                    width: 64,
                    height: 64,
                    codec: "png".to_owned(),
                }),
                user_media: id == 4,
                made_with: Vec::new(),
            })
            .collect();
        let character = |id, name: &str, assets: &[u64]| Character {
            voice: None,
            id,
            name: name.to_owned(),
            references: assets
                .iter()
                .map(|&id| CharacterReference {
                    asset: AssetId(id),
                    crop: None,
                })
                .collect(),
        };
        project.characters = vec![
            character(ANA, "Ana", &[1, 2, 3]),
            character(REX, "Rex", &[4]),
        ];
        project
    }

    /// `project` compiled with one Endpoint that takes no Characters, `none`,
    /// and one that takes two, of two images each, `pairs`.
    fn cast(project: &Project) -> Result<ExecutionDag, Error> {
        let mut registry = registry();
        let mut cast_video = registry
            .get(&NodeTypeId::new("text_to_video"))
            .unwrap()
            .clone();
        cast_video.id = NodeTypeId::new("cast_video");
        let name = CHARACTERS_PARAM.to_owned();
        cast_video.added_params.insert(name.clone());
        let nobody = ParamValue::Characters(Vec::new());
        cast_video.params.insert(name, nobody);
        let executor = std::sync::Arc::new(crate::run::tests::NoOp);
        registry.register(cast_video, executor).unwrap();
        let mut pairs = endpoint("pairs", &[T2V]);
        pairs.quality = 0.0;
        pairs.limits.characters = CharacterLimits {
            most: 2,
            images_each: 2,
            images: 4,
            fewest_each: 1,
            least_side: 0,
            longest: None,
            needed: false,
        };
        compile(
            project,
            SHOT,
            Revision(1),
            &registry,
            &[endpoint("none", &[T2V]), pairs],
            &circumstances(),
        )
    }

    #[test]
    fn characters_go_to_an_endpoint_that_takes_them_with_their_first_references() {
        let dag = cast(&casting(&[REX, ANA, REX])).unwrap();

        let [_, shown, nobody] = &dag.nodes[..] else {
            panic!("expected three Nodes, got {dag:?}");
        };
        let of = |node: &DagNode| node.endpoint.as_ref().unwrap().id.0.clone();
        assert_eq!((of(shown), of(nobody)), ("pairs".into(), "none".into()));
        let assets = |references: &[DagReference]| -> Vec<u64> {
            references.iter().map(|r| r.asset.0).collect()
        };
        let characters: Vec<_> = shown
            .characters
            .iter()
            .map(|c| (c.name.as_str(), assets(&c.sent), assets(&c.left_out)))
            .collect();
        assert_eq!(
            characters,
            [("Rex", vec![4], vec![]), ("Ana", vec![1, 2], vec![3])],
            "in the Node's order, each once"
        );
        let short = CompileWarning::ReferencesLeftOut {
            character: ANA,
            name: "Ana".to_owned(),
            sent: 2,
            left_out: 1,
        };
        assert_eq!(shown.warnings, [short]);
        let refused = RejectionReason::LimitUnmet {
            unmet: LimitUnmet::Characters { asked: 2, most: 0 },
        };
        assert_eq!(shown.rejected[0].reason, refused);
        assert!(nobody.characters.is_empty());
        // Rex's photo is the user's own.
        let theirs = |node: &DagNode| (node.takes_user_media, node.makes_user_media);
        assert_eq!(theirs(shown), (true, true));
        assert_eq!(theirs(nobody), (false, false));
        let generated = cast(&casting(&[ANA])).unwrap();
        assert_eq!(theirs(&generated.nodes[1]), (false, false));
    }

    #[test]
    fn a_key_covers_the_names_and_images_that_are_sent_and_nothing_else() {
        let keys = |change: fn(&mut Project)| {
            let mut project = casting(&[ANA]);
            change(&mut project);
            let nodes = cast(&project).unwrap().nodes;
            [nodes[1].key, nodes[2].key]
        };
        let [shown, nobody] = keys(|_| {});
        let sent_again = keys(|project| project.characters[0].references.truncate(2));
        let of_others = keys(|project| project.characters[1].name = "Max".to_owned());
        for same in [sent_again, of_others] {
            assert_eq!(same, [shown, nobody]);
        }
        let renamed = keys(|project| project.characters[0].name = "Anna".to_owned());
        let turned = keys(|project| project.characters[0].references.swap(0, 1));
        let fewer = keys(|project| project.characters[0].references.truncate(1));
        let cropped = keys(|project| {
            project.characters[0].references[1].crop = Some(crate::character::Crop {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            });
        });
        for [other, same] in [renamed, turned, fewer, cropped] {
            assert_ne!(other, shown);
            assert_eq!(same, nobody);
        }

        // Nobody asked for is as before there were any.
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        let video = graph.add("cast_video");
        graph.connect(prompt, "text", video, "prompt");
        let unset = cast(&project(graph)).unwrap();
        assert_eq!(unset.nodes[1].key, nobody);
    }

    #[test]
    fn a_character_nobody_can_be_shown_is_an_error_that_names_it() {
        let node = NodeId(2);
        let mut project = casting(&[ANA, CharacterId(9)]);
        project.characters[0].references.clear();
        let bare = CompileError::CharacterWithoutReferences {
            node,
            character: ANA,
            name: "Ana".to_owned(),
        };
        let deleted = CompileError::UnknownCharacter {
            node,
            character: CharacterId(9),
        };
        assert_eq!(errors(cast(&project)), [bare.clone(), deleted.clone()]);
        assert_eq!(bare.nodes(), [node]);
        assert_eq!(deleted.nodes(), [node]);

        let mut project = casting(&[REX]);
        project.assets.pop();
        let asset = AssetId(4);
        let unknown = CompileError::UnknownAsset { node, asset };
        assert_eq!(errors(cast(&project)), [unknown]);
    }

    #[test]
    fn no_pin_gets_characters_past_an_endpoint_that_takes_none() {
        let mut project = casting(&[ANA]);
        let graph = &mut project.storyboard.shot_mut(SHOT_ID).unwrap().graph;
        let none = EndpointId("none".to_owned());
        let pin = NodePin::Endpoint(none.clone());
        graph.set_routing(NodeId(2), Some(pin), false).unwrap();

        let refused = CompileError::LimitUnmet {
            node: NodeId(2),
            endpoint: none,
            unmet: LimitUnmet::Characters { asked: 1, most: 0 },
        };
        assert_eq!(errors(cast(&project)), [refused]);
    }

    const MARA: VoiceId = VoiceId(1);
    const BO: VoiceId = VoiceId(2);
    const SPOKEN: NodeId = NodeId(2);

    /// A Prompt Node that says what it holds, as the app's does.
    struct Says;

    impl Executor for Says {
        fn execute(&self, _: &ExecCtx<'_>, _: &Values) -> Result<Values, ExecError> {
            Ok(Values::new())
        }

        fn text(&self, params: &BTreeMap<String, ParamValue>) -> Option<String> {
            match params.get("text") {
                Some(ParamValue::Text(text)) => Some(text.clone()),
                _ => None,
            }
        }
    }

    fn bound(at: &str, voice_id: &str) -> VoiceBinding {
        VoiceBinding {
            voice: ProviderVoice {
                provider: ProviderId(at.to_owned()),
                set: None,
                voice_id: voice_id.to_owned(),
            },
            made: VoiceMade::ReadyMade,
        }
    }

    /// A Shot in which [`SPOKEN`] says "Hello there" as `choice`. The Voice
    /// Mara, which Ana has, goes by three sounds, the last of them the user's
    /// own. Bo is bound to a voice of the Provider `test`, and nobody has it.
    fn speaking(choice: VoiceChoice) -> Project {
        let mut graph = Graph::default();
        let line = graph.add("line");
        let speech = graph.add("speech");
        assert_eq!(speech, SPOKEN);
        graph.connect(line, "text", speech, "text");
        graph.set(line, "text", ParamValue::Text("Hello there".to_owned()));
        graph.set(speech, VOICE_PARAM, ParamValue::Voice(Some(choice)));
        let mut project = project(graph);
        let sounds = (1..=3).map(|id| Asset {
            correction: Default::default(),
            id: AssetId(id),
            name: format!("{id}.wav"),
            blob: BlobHash::of(&id.to_le_bytes()),
            spec: MediaSpec::Audio(AudioSpec {
                codec: "pcm_s16le".to_owned(),
                sample_rate: 48_000,
                channels: 1,
                duration: Rational::whole(10),
            }),
            user_media: id == 3,
            made_with: Vec::new(),
        });
        project.assets = sounds.collect();
        let voice = |id, name: &str, references: &[u64], bindings| Voice {
            id,
            name: name.to_owned(),
            description: None,
            references: Vec::from_iter(references.iter().map(|&id| VoiceReference {
                asset: AssetId(id),
                range: None,
            })),
            bindings,
        };
        project.voices = vec![
            voice(MARA, "Mara", &[1, 2, 3], Vec::new()),
            voice(BO, "Bo", &[], vec![bound("test", "bo-1")]),
        ];
        let character = |id, name: &str, voice| Character {
            id,
            name: name.to_owned(),
            references: Vec::new(),
            voice,
        };
        project.characters = vec![
            character(ANA, "Ana", Some(MARA)),
            character(REX, "Rex", None),
        ];
        project
    }

    /// Two Endpoints of the Provider `test`: `sounds`, which goes by two sounds
    /// of a Voice, and `own`, which has voices of its own, speaks English up to
    /// 20 characters and is better, for a dollar per 1,000 characters.
    fn that_speak() -> [EndpointDescriptor; 2] {
        let speech = Capability::TextToSpeech;
        let mut sounds = endpoint("sounds", &[speech]);
        sounds.quality = 0.0;
        sounds.limits.speech.references = 2;
        let mut own = priced("own", speech, "1.00", PriceUnit::ThousandCharacters);
        own.limits.speech = SpeechLimits {
            own_voices: Some(VoiceSet::default()),
            languages: vec!["en".to_owned()],
            longest_text: Some(20),
            words: true,
            ..SpeechLimits::default()
        };
        [sounds, own]
    }

    fn speak(project: &Project) -> Result<ExecutionDag, Error> {
        let mut registry = registry();
        let text = |given: &str| ParamValue::Text(given.to_owned());
        let words = [("text", PortType::Text)];
        let line = node_type("line", &[], &words, &[("text", text(""))], None);
        registry.register(line, std::sync::Arc::new(Says)).unwrap();
        let params = [
            (VOICE_PARAM, ParamValue::Voice(None)),
            (LANGUAGE_PARAM, text("")),
            (WORDS_PARAM, ParamValue::Bool(false)),
        ];
        let said = [("audio", PortType::Audio), ("words", PortType::Words)];
        let speech = Some(Capability::TextToSpeech);
        let speech = node_type("speech", &words, &said, &params, speech);
        let executor = std::sync::Arc::new(crate::run::tests::NoOp);
        registry.register(speech, executor.clone()).unwrap();
        let taken = [("words", PortType::Words)];
        let taker = node_type("takes_words", &taken, &[], &[], None);
        registry.register(taker, executor).unwrap();
        let (revision, today) = (Revision(1), circumstances());
        compile(project, SHOT, revision, &registry, &that_speak(), &today)
    }

    /// [`SPOKEN`] as compiled in `project`.
    fn spoken(project: &Project) -> DagNode {
        let nodes = speak(project).unwrap().nodes.into_iter();
        nodes.into_iter().find(|node| node.id == SPOKEN).unwrap()
    }

    fn set_in(project: &mut Project, node: NodeId, param: &str, value: ParamValue) {
        let graph = &mut project.storyboard.shot_mut(SHOT_ID).unwrap().graph;
        graph
            .set_param(node, param.to_owned(), Some(value))
            .unwrap();
    }

    fn say(project: &mut Project, text: &str) {
        set_in(
            project,
            NodeId(1),
            "text",
            ParamValue::Text(text.to_owned()),
        );
    }

    fn pin_in(project: &mut Project, endpoint: &str) {
        let graph = &mut project.storyboard.shot_mut(SHOT_ID).unwrap().graph;
        let pin = NodePin::Endpoint(EndpointId(endpoint.to_owned()));
        graph.set_routing(SPOKEN, Some(pin), false).unwrap();
    }

    #[test]
    fn a_voice_goes_to_an_endpoint_that_can_speak_in_it_and_the_node_says_how() {
        let by_sounds = spoken(&speaking(VoiceChoice::Character(ANA)));

        let endpoint = |node: &DagNode| node.endpoint.as_ref().unwrap().id.0.clone();
        assert_eq!(endpoint(&by_sounds), "sounds");
        let voice = by_sounds.voice.as_ref().unwrap();
        assert_eq!((voice.voice, voice.character), (MARA, Some(ANA)));
        assert_eq!(voice.name, "Mara");
        let ToldVoice::References { sent, left_out } = &voice.told else {
            panic!("expected sounds, got {voice:?}");
        };
        let assets =
            |of: &[crate::speech::DagVoiceReference]| Vec::from_iter(of.iter().map(|r| r.asset.0));
        assert_eq!((assets(sent), assets(left_out)), (vec![1, 2], vec![3]));
        assert!(!by_sounds.takes_user_media, "the user's own is left out");
        let unbound = LimitUnmet::Voice {
            voice: MARA,
            name: "Mara".to_owned(),
            why: VoiceGap::NotBound,
        };
        let refused = RejectionReason::LimitUnmet { unmet: unbound };
        assert_eq!(by_sounds.rejected[0].reason, refused);
        let short = CompileWarning::VoiceReferencesLeftOut {
            voice: MARA,
            name: "Mara".to_owned(),
            sent: 2,
            left_out: 1,
        };
        assert_eq!(by_sounds.warnings, [short]);

        let mut project = speaking(VoiceChoice::Voice(BO));
        let by_id = spoken(&project);
        assert_eq!(endpoint(&by_id), "own");
        let voice = by_id.voice.clone().unwrap();
        let bound_to = bound("test", "bo-1").voice;
        assert_eq!(voice.told, ToldVoice::Bound { bound_to });
        assert_eq!(voice.character, None);

        // With both, the binding wins, and giving Ana another Voice reaches
        // what she says.
        set_in(
            &mut project,
            SPOKEN,
            VOICE_PARAM,
            ParamValue::Voice(Some(VoiceChoice::Character(ANA))),
        );
        project.voices[0].bindings = vec![bound("other", "x"), bound("test", "mara-1")];
        assert_eq!(endpoint(&spoken(&project)), "own");
        project.characters[0].voice = Some(BO);
        let voice = spoken(&project).voice.unwrap();
        assert_eq!((voice.voice, voice.character), (BO, Some(ANA)));
    }

    /// Wires the Word Timings of [`SPOKEN`] to a Node that takes them.
    fn take_words(project: &mut Project) {
        let shot = project.storyboard.shot_mut(SHOT_ID).unwrap();
        let mut graph = Graph(std::mem::take(&mut shot.graph));
        let taker = graph.add("takes_words");
        graph.connect(SPOKEN, "words", taker, "words");
        shot.graph = graph.0;
    }

    #[test]
    fn whoever_takes_word_timings_hears_before_a_run_that_there_are_none() {
        let mut project = speaking(VoiceChoice::Voice(MARA));
        take_words(&mut project);
        let refused = errors(speak(&project));
        let none = CompileError::NoWordTimings {
            node: SPOKEN,
            endpoint: EndpointId("sounds".to_owned()),
        };
        assert_eq!(refused, [none]);

        // Insisting on them rules the Endpoint out.
        set_in(&mut project, SPOKEN, WORDS_PARAM, ParamValue::Bool(true));
        let refused = errors(speak(&project));
        let reason = RejectionReason::LimitUnmet {
            unmet: LimitUnmet::Words,
        };
        let why = refused[0]
            .rejected()
            .iter()
            .map(|r| (&*r.endpoint.0, &r.reason));
        assert!(
            Vec::from_iter(why).contains(&("sounds", &reason)),
            "{refused:?}"
        );
    }

    #[test]
    fn a_node_whose_word_timings_are_taken_insists_on_them() {
        let mut project = speaking(VoiceChoice::Voice(BO));
        let without = spoken(&project);
        take_words(&mut project);
        let taken = spoken(&project);

        let insists = |node: &DagNode| node.params[WORDS_PARAM].clone();
        assert_eq!(insists(&without), ParamValue::Bool(false));
        assert_eq!(insists(&taken), ParamValue::Bool(true));
        assert_eq!(taken.key, without.key, "a result that has them is as good");
    }

    #[test]
    fn the_users_own_recording_is_their_media_once_it_is_sent() {
        let mut project = speaking(VoiceChoice::Voice(MARA));
        project.voices[0].references.swap(0, 2);

        let node = spoken(&project);

        assert_eq!((node.takes_user_media, node.makes_user_media), (true, true));
    }

    #[test]
    fn a_key_covers_what_is_told_of_a_voice_and_nothing_else() {
        let key = |choice, change: fn(&mut Project)| {
            let mut project = speaking(choice);
            change(&mut project);
            spoken(&project).key
        };
        let (mara, bo) = (VoiceChoice::Voice(MARA), VoiceChoice::Voice(BO));

        let by_sounds = key(mara, |_| {});
        let nothing_told: [fn(&mut Project); 4] = [
            |project| project.voices[0].name = "Marina".to_owned(),
            |project| project.voices[0].description = Some("Low".to_owned()),
            |project| project.voices[0].bindings = vec![bound("other", "x")],
            |project| project.voices[0].references.truncate(2),
        ];
        for change in nothing_told {
            assert_eq!(key(mara, change), by_sounds);
        }
        assert_eq!(key(VoiceChoice::Character(ANA), |_| {}), by_sounds);
        let told_otherwise: [fn(&mut Project); 4] = [
            |project| project.voices[0].references.swap(0, 1),
            |project| project.voices[0].references.truncate(1),
            |project| {
                let [start, end] = [1, 2].map(Rational::whole);
                project.voices[0].references[1].range = Some(TimeRange { start, end });
            },
            |project| project.voices[0].bindings = vec![bound("test", "mara-1")],
        ];
        for change in told_otherwise {
            assert_ne!(key(mara, change), by_sounds);
        }

        let by_id = key(bo, |_| {});
        assert_eq!(
            key(bo, |project| project.voices[1].name = "Beau".to_owned()),
            by_id
        );
        let rebound = key(bo, |project| {
            project.voices[1].bindings = vec![bound("test", "bo-2")];
        });
        assert_ne!(rebound, by_id);

        let in_language = |tag: &str| {
            let mut project = speaking(bo);
            let tag = ParamValue::Text(tag.to_owned());
            set_in(&mut project, SPOKEN, LANGUAGE_PARAM, tag);
            spoken(&project).key
        };
        assert_eq!(in_language(" "), by_id);
        assert_eq!(in_language(" en "), in_language("en"));
        assert_ne!(in_language("en"), by_id);
    }

    #[test]
    fn nobody_to_speak_is_an_error_that_names_who_is_missing() {
        let node = SPOKEN;
        let refused = |choice, change: fn(&mut Project)| {
            let mut project = speaking(choice);
            change(&mut project);
            let [error] = &errors(speak(&project))[..] else {
                panic!("expected one error");
            };
            assert_eq!(error.nodes(), [node]);
            error.clone()
        };
        let silent = |project: &mut Project| {
            let nobody = ParamValue::Voice(None);
            set_in(project, SPOKEN, VOICE_PARAM, nobody);
        };

        let gone = VoiceId(9);
        assert_eq!(
            refused(VoiceChoice::Voice(gone), |_| {}),
            CompileError::UnknownVoice { node, voice: gone }
        );
        let character = CharacterId(9);
        assert_eq!(
            refused(VoiceChoice::Character(character), |_| {}),
            CompileError::UnknownCharacter { node, character }
        );
        assert_eq!(
            refused(VoiceChoice::Character(REX), |_| {}),
            CompileError::CharacterWithoutVoice {
                node,
                character: REX,
                name: "Rex".to_owned(),
            }
        );
        let described = refused(VoiceChoice::Voice(BO), |project| {
            project.voices[1].bindings.clear();
            project.voices[1].description = Some("Low and dry".to_owned());
        });
        assert_eq!(
            described.to_string(),
            "Node 2 speaks in the Voice Bo, which nothing says the sound of: choose a ready-made \
             voice for it or add a recording"
        );
        assert_eq!(
            refused(VoiceChoice::Voice(BO), silent),
            CompileError::NoVoiceChosen { node }
        );
        assert!(matches!(
            refused(VoiceChoice::Voice(BO), |project| say(project, " \n ")),
            CompileError::NothingToHear { .. }
        ));
    }

    #[test]
    fn a_voice_a_language_or_a_long_text_rules_out_and_no_pin_overrides_that() {
        let unmet = |choice, pin: &str, change: fn(&mut Project)| {
            let mut project = speaking(choice);
            pin_in(&mut project, pin);
            change(&mut project);
            match &errors(speak(&project))[..] {
                [CompileError::LimitUnmet { unmet, .. }] => unmet.clone(),
                other => panic!("expected one unmet limit, got {other:?}"),
            }
        };
        let (mara, bo) = (VoiceChoice::Voice(MARA), VoiceChoice::Voice(BO));

        let why = |unmet| match unmet {
            LimitUnmet::Voice { name, why, .. } => (name, why),
            other => panic!("expected a Voice, got {other:?}"),
        };
        let gap = |name: &str, gap| (name.to_owned(), gap);
        assert_eq!(
            why(unmet(mara, "own", |_| {})),
            gap("Mara", VoiceGap::NotBound)
        );
        assert_eq!(
            why(unmet(bo, "sounds", |_| {})),
            gap("Bo", VoiceGap::NoReferences)
        );
        let spanish = |project: &mut Project| {
            let language = ParamValue::Text("es".to_owned());
            set_in(project, SPOKEN, LANGUAGE_PARAM, language);
        };
        assert_eq!(
            unmet(bo, "own", spanish),
            LimitUnmet::Language {
                asked: "es".to_owned(),
                offered: vec!["en".to_owned()],
            }
        );
        let long = |project: &mut Project| say(project, "Nobody has lived here for years");
        assert_eq!(
            unmet(bo, "own", long),
            LimitUnmet::TextLength {
                given: 31,
                most: 20
            }
        );
        // The other says it, as long as there is a sound to go by.
        let mut project = speaking(mara);
        project.voices[0].bindings = vec![bound("test", "mara-1")];
        assert_eq!(spoken(&project).warnings, []);
        long(&mut project);
        let node = spoken(&project);
        assert_eq!(node.endpoint.unwrap().id.0, "sounds");
        let unlike = CompileWarning::VoiceNotAsBound {
            voice: MARA,
            name: "Mara".to_owned(),
        };
        assert_eq!(node.warnings[0], unlike);
    }

    #[test]
    fn speech_is_priced_by_its_text_where_that_is_known() {
        let mut project = speaking(VoiceChoice::Voice(BO));
        let cost = |project: &Project| spoken(project).cost.unwrap().to_string();

        assert_eq!(cost(&project), "$0.011", "11 characters");
        say(&mut project, "Grüße!");
        assert_eq!(cost(&project), "$0.006", "not by its bytes");

        // Nobody knows yet what a caption says.
        let mut graph = Graph::default();
        let line = graph.add("line");
        let speech = graph.add("speech");
        let caption = graph.add("caption");
        graph.connect(line, "text", caption, "text");
        graph.connect(caption, "text", speech, "text");
        let bo = ParamValue::Voice(Some(VoiceChoice::Voice(BO)));
        graph.set(speech, VOICE_PARAM, bo);
        project.storyboard.shot_mut(SHOT_ID).unwrap().graph = graph.0;
        let open = spoken(&project).cost.unwrap();
        assert!(open.minimum, "{open}");
    }

    /// A still that can follow a depth map, whose strength is `strength`, and
    /// does if it `is_steered`, compiled for an Endpoint that offers 0 to 1.
    fn steered_still(strength: Strength, is_steered: bool) -> Result<DagNode, Error> {
        let mut registry = registry();
        let mut still = registry
            .get(&NodeTypeId::new("text_to_image"))
            .unwrap()
            .clone();
        still.id = NodeTypeId::new("steered_still");
        let map = PortDecl::optional("depth", PortType::Image);
        still.inputs.push(map);
        let name = ControlKind::Depth.strength_param().to_owned();
        still.added_params.insert(name.clone());
        let auto = ParamValue::Strength(Strength::Auto);
        still.params.insert(name.clone(), auto);
        let executor = std::sync::Arc::new(crate::run::tests::NoOp);
        registry.register(still, executor).unwrap();
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        let source = graph.add("text_to_image");
        let still = graph.add("steered_still");
        graph.connect(prompt, "text", source, "prompt");
        graph.connect(prompt, "text", still, "prompt");
        if is_steered {
            graph.connect(source, "image", still, "depth");
        }
        graph.set(still, &name, ParamValue::Strength(strength));
        let mut maps = endpoint("maps", &[Capability::TextToImage]);
        maps.limits.controls = crate::control::ControlLimits {
            images: vec![ControlKind::Depth],
            most: 1,
            strength: Some(crate::control::StrengthRange {
                min: Millionths::ZERO,
                max: Millionths::ONE,
                auto: Millionths::new(0.5).unwrap(),
            }),
            ..Default::default()
        };
        // It takes no input but the map, which isn't what it works from.
        maps.limits.inputs = vec![MediaKind::Video];
        let compiled = compile(
            &project(graph),
            SHOT,
            Revision(1),
            &registry,
            &[maps],
            &circumstances(),
        )?;
        Ok(compiled.nodes.into_iter().find(|n| n.id == still).unwrap())
    }

    #[test]
    fn a_strength_is_in_the_key_as_what_is_sent_and_only_with_its_map() {
        let share = |share| Strength::Share(crate::control::Share::new(share).unwrap());
        let key = |strength, is_steered| steered_still(strength, is_steered).unwrap().key;

        let auto = key(Strength::Auto, true);
        assert_eq!(key(share(0.5), true), auto, "what it recommends");
        assert_ne!(key(share(0.6), true), auto);
        let alone = key(Strength::Auto, false);
        assert_ne!(alone, auto);
        assert_eq!(key(share(0.6), false), alone, "there is nothing to follow");
        let unsteered = steered_still(share(0.6), false).unwrap();
        assert!(!unsteered.params.contains_key("depth_strength"));
    }

    #[test]
    fn a_camera_is_not_media() {
        assert!(!PortType::Camera.is_media());
        for ty in [PortType::Text, PortType::Frames, PortType::PoseTrack] {
            assert!(
                !ty.accepts(PortType::Camera) && !PortType::Camera.accepts(ty),
                "{ty}"
            );
        }
    }

    #[test]
    fn an_empty_graph_compiles_to_nothing_and_costs_nothing() {
        let dag = compile_with(Graph::default(), &[]).unwrap();

        assert_eq!((dag.nodes.len(), dag.est_cost_usd), (0, 0.0));
    }

    #[test]
    fn compile_reports_every_error_at_once() {
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        graph.output(prompt);
        graph.set(prompt, "colour", ParamValue::Text("red".into()));
        let unrouted = graph.add("text_to_video");
        graph.connect(prompt, "text", unrouted, "prompt");
        graph.set(unrouted, "duration", ParamValue::Text("four".into()));
        let unfed = graph.add("text_to_video");
        graph.pin(unfed, "retired");
        let mystery = graph.add("mystery");
        let (a, b) = (graph.add("caption"), graph.add("caption"));
        graph.connect(a, "text", b, "text");
        graph.connect(b, "text", a, "text");
        let fed_video = graph.add("caption");
        graph.connect(unrouted, "video", fed_video, "text");
        let wrong_ports = graph.add("caption");
        graph.connect(prompt, "words", wrong_ports, "text");
        graph.connect(prompt, "text", wrong_ports, "subtitle");
        let pinned_prompt = graph.add("prompt");
        graph.pin(pinned_prompt, "t2v");

        let errors = errors(compile_with(graph, &[]));

        let expected = [
            CompileError::OutputNodeNotMedia { node: prompt },
            CompileError::UnknownParam {
                node: prompt,
                param: "colour".into(),
            },
            CompileError::MistypedParam {
                node: unrouted,
                param: "duration".into(),
                expected: ParamKind::Rational,
                actual: ParamKind::Text,
            },
            CompileError::NoEligibleEndpoint {
                node: unrouted,
                capability: T2V,
                rejected: vec![],
            },
            CompileError::UnconnectedInput {
                node: unfed,
                port: "prompt".into(),
            },
            CompileError::UnknownEndpoint {
                node: unfed,
                endpoint: EndpointId("retired".into()),
            },
            CompileError::UnknownNodeType {
                node: mystery,
                node_type: NodeTypeId::new("mystery"),
            },
            CompileError::Cycle { nodes: vec![a, b] },
            CompileError::MistypedConnection {
                from: PortRef::new(unrouted, "video"),
                from_type: PortType::Video,
                to: PortRef::new(fed_video, "text"),
                to_type: PortType::Text,
            },
            CompileError::UnknownOutput {
                node: prompt,
                port: "words".into(),
            },
            CompileError::UnknownInput {
                node: wrong_ports,
                port: "subtitle".into(),
            },
            CompileError::PinWithoutCapability {
                node: pinned_prompt,
                endpoint: EndpointId("t2v".into()),
            },
        ];
        for error in &expected {
            assert!(errors.contains(error), "missing {error:?} in {errors:#?}");
        }
        assert_eq!(errors.len(), expected.len(), "{errors:#?}");
    }

    #[test]
    fn a_pin_routes_among_several_eligible_endpoints_and_without_one_the_best_is_chosen() {
        let better = EndpointDescriptor {
            quality: 0.9,
            ..endpoint("better", &[T2V])
        };
        let endpoints = [endpoint("a", &[T2V]), better];
        let routed = |pin: Option<&str>| {
            let mut graph = Graph::default();
            let prompt = graph.add("prompt");
            let video = graph.add("text_to_video");
            graph.connect(prompt, "text", video, "prompt");
            if let Some(pin) = pin {
                graph.pin(video, pin);
            }
            let dag = compile_with(graph, &endpoints).unwrap();
            dag.nodes[1].endpoint.clone().unwrap().id.0
        };

        assert_eq!(routed(Some("a")), "a");
        assert_eq!(routed(None), "better");
    }

    /// The policy reaches a result only through the Endpoint it chooses.
    /// A prompt feeding a Text-to-video Node with this pin.
    fn routed_video(pin: Option<NodePin>, allow_other_models: bool) -> Graph {
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        let video = graph.add("text_to_video");
        graph.connect(prompt, "text", video, "prompt");
        let set = graph.0.set_routing(video, pin, allow_other_models);
        set.unwrap();
        graph
    }

    fn model(id: &str) -> ModelId {
        ModelId(id.to_owned())
    }

    fn model_pin(id: &str) -> Option<NodePin> {
        Some(NodePin::Model { model: model(id) })
    }

    fn of_model(id: &str, name: &str) -> EndpointDescriptor {
        EndpointDescriptor {
            model: model(name),
            ..endpoint(id, &[T2V])
        }
    }

    /// A client offers pins by [`choices`] and is told by compile what came
    /// of one, for a Node that asks for a length and a resolution as for one
    /// that is as long as what feeds it.
    #[test]
    fn what_a_node_may_be_pinned_to_is_what_compile_makes_of_each_pin() {
        const I2V: Capability = Capability::ImageToVideo;
        let resolution = |short_side| Resolution::new(short_side).unwrap();
        let of = |id: &str, name: &str, provider: &str, cents| EndpointDescriptor {
            provider: ProviderId(provider.to_owned()),
            model: model(name),
            local: false,
            price: Some(Price::new(
                Usd::from_cents(cents),
                PriceUnit::OutputSecond,
                Date::new(2026, 12, 1).unwrap(),
            )),
            ..endpoint(id, &[T2V, I2V])
        };
        let limited = |limits, endpoint| EndpointDescriptor { limits, ..endpoint };
        let short = Limits {
            durations: Durations::OneOf(vec![Rational::whole(2)]),
            ..Limits::default()
        };
        let coarse = Limits {
            resolutions: vec![resolution(480)],
            ..Limits::default()
        };
        let retired = EndpointDescriptor {
            retirement: Some(Retirement {
                on: Date::new(2026, 1, 1).unwrap(),
                replacement: None,
            }),
            ..of("retired", "wan", "open", 1)
        };
        let endpoints = [
            of("cheap", "wan", "open", 1),
            of("dear", "wan", "open", 90),
            limited(short, of("short", "veo", "open", 5)),
            limited(coarse, of("coarse", "veo", "open", 5)),
            of("keyless", "sora", "keyless", 5),
            retired,
            EndpointDescriptor {
                local: true,
                ..of("weightless", "ltx", "open", 1)
            },
        ];
        let mut circumstances = circumstances();
        circumstances.weights = vec![EndpointWeights {
            endpoint: EndpointId("weightless".to_owned()),
            size: 5_000,
            downloaded: false,
        }];
        let keyless = ProviderId("keyless".to_owned());
        circumstances.without_key.insert(keyless, KeyGap::Missing);
        let policies = [
            RoutingPolicy::default(),
            RoutingPolicy {
                preset: RoutingPreset::Economy,
                reach: Reach::LocalOnly,
                allowed_providers: Some(BTreeSet::new()),
                per_job_cap: Some(Usd::from_cents(100)),
                ..RoutingPolicy::default()
            },
            RoutingPolicy {
                reach: Reach::Offline,
                ..RoutingPolicy::default()
            },
        ];
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        let video = graph.add("sized_video");
        graph.connect(prompt, "text", video, "prompt");
        let restyled = graph.add("restyle");
        graph.connect(video, "video", restyled, "video");
        let mut project = project(graph);

        let (mut worked, mut refused) = (0, 0);
        let mut without_weights = BTreeMap::new();
        for ((policy, resolution), downloads_weights) in policies
            .iter()
            .flat_map(|policy| [None, Some(resolution(720))].map(|named| (policy, named)))
            .flat_map(|asked| [true, false].map(|may| (asked, may)))
        {
            circumstances.downloads_weights = downloads_weights;
            project.routing_policy = policy.clone();
            let named = resolution.map(ResolutionChoice::Named);
            let graph = project.graph_mut(SHOT).unwrap();
            let named = named.map(ParamValue::Resolution);
            graph
                .set_param(video, "resolution".to_owned(), named)
                .unwrap();
            for node in [video, restyled] {
                let (choices, models) = choices(
                    &project,
                    SHOT,
                    node,
                    &registry(),
                    &endpoints,
                    &circumstances,
                    &|_, _| None,
                )
                .unwrap();
                assert_eq!(choices.len(), endpoints.len());
                assert_eq!(models.len(), 4);
                // What compile makes of `node` with this pin.
                let pinned = |pin| {
                    let mut project = project.clone();
                    let graph = project.graph_mut(SHOT).unwrap();
                    graph.set_routing(node, Some(pin), false).unwrap();
                    let (types, at) = (registry(), Revision(3));
                    let compiled = compile(&project, SHOT, at, &types, &endpoints, &circumstances);
                    match compiled {
                        Ok(dag) => Ok(dag.nodes.into_iter().find(|n| n.id == node).unwrap()),
                        // The other Node may have its own.
                        Err(Error::GraphInvalid { errors, .. }) => {
                            Err(errors.into_iter().find(|error| error.nodes() == [node]))
                        }
                        Err(error) => panic!("{error}"),
                    }
                };
                for choice in choices {
                    let id = choice.endpoint.id.clone();
                    if id.0 == "weightless" {
                        let why = choice.ruled_out.iter().find_map(|reason| match reason {
                            RejectionReason::WeightsMissing { why, .. } => Some(*why),
                            _ => None,
                        });
                        let offline = policy.reach == Reach::Offline;
                        without_weights.insert((offline, downloads_weights), why);
                    }
                    match pinned(NodePin::Endpoint(id.clone())) {
                        Ok(dag_node) => {
                            worked += 1;
                            assert_eq!(choice.ruled_out, [], "{id}");
                            assert_eq!(choice.cost, dag_node.cost, "{id}");
                            let warnings = dag_node.warnings.into_iter();
                            let against: Vec<_> = warnings
                                .filter_map(|warning| match warning {
                                    CompileWarning::PinAgainstPolicy { rule } => Some(rule),
                                    _ => None,
                                })
                                .collect();
                            assert_eq!(choice.against, against, "{id}");
                        }
                        Err(None) => assert_eq!(choice.ruled_out, [], "{id}"),
                        Err(Some(error)) => {
                            refused += 1;
                            let why = match error {
                                CompileError::PinRuledOut { reason, .. } => reason,
                                CompileError::LimitUnmet { unmet, .. } => {
                                    RejectionReason::LimitUnmet { unmet }
                                }
                                other => panic!("{id}: {other}"),
                            };
                            assert_eq!(choice.ruled_out.first(), Some(&why), "{id}");
                        }
                    }
                }
                for ModelChoice { model, endpoint } in models {
                    let means = match pinned(NodePin::Model { model }) {
                        Ok(dag_node) => dag_node.endpoint.map(|endpoint| endpoint.id),
                        Err(Some(CompileError::PinnedModelRuledOut { .. })) => None,
                        Err(None) => continue,
                        Err(Some(other)) => panic!("{other}"),
                    };
                    assert_eq!(endpoint, means);
                }
            }
        }
        assert!(worked > 10 && refused > 10, "{worked} and {refused}");
        // Being offline is said first: an engine that may download wouldn't.
        let expected = BTreeMap::from([
            ((false, true), None),
            ((false, false), Some(NoDownload::NotAllowedHere)),
            ((true, true), Some(NoDownload::Offline)),
            ((true, false), Some(NoDownload::Offline)),
        ]);
        assert_eq!(without_weights, expected);
    }

    #[test]
    fn a_problem_in_short_is_the_whole_without_the_endpoints_ruled_out() {
        let rejected = vec![Rejection {
            endpoint: EndpointId("a".to_owned()),
            reason: RejectionReason::OutOfReach {
                reach: Reach::LocalOnly,
            },
        }];
        let (node, capability) = (NodeId(2), T2V);
        let none_left = |rejected| CompileError::NoEligibleEndpoint {
            node,
            capability,
            rejected,
        };
        let model_ruled_out = CompileError::PinnedModelRuledOut {
            node,
            model: model("wan"),
            capability,
            rejected: rejected.clone(),
        };

        for error in [none_left(rejected.clone()), model_ruled_out] {
            assert_eq!(error.rejected(), rejected);
            let list = format!("{}: {}", error.in_short(), rejected[0]);
            assert_eq!(error.to_string(), list);
        }
        let nothing_offers = none_left(Vec::new());
        assert_eq!(nothing_offers.in_short(), nothing_offers.to_string());
    }

    #[test]
    fn every_reason_against_an_endpoint_is_given_and_a_node_need_not_compile() {
        let of_fal = EndpointDescriptor {
            provider: ProviderId("fal".to_owned()),
            local: false,
            ..endpoint("fal/video", &[T2V])
        };
        let mut circumstances = circumstances();
        let fal = || ProviderId("fal".to_owned());
        circumstances.without_key.insert(fal(), KeyGap::Missing);
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        let unfed = graph.add("text_to_video");
        let mut project = project(graph);
        project.routing_policy.allowed_providers = Some(BTreeSet::new());
        let endpoints = [of_fal];
        let choices = |node| {
            choices(
                &project,
                SHOT,
                node,
                &registry(),
                &endpoints,
                &circumstances,
                &|_, _| None,
            )
        };

        let (endpoints, models) = choices(unfed).unwrap();

        // A listing that stopped at the first would say a pin helps.
        let not_allowed = RejectionReason::ProviderNotAllowed { provider: fal() };
        assert_eq!(endpoints[0].against, [not_allowed]);
        let no_key = RejectionReason::KeyMissing { provider: fal() };
        assert_eq!(endpoints[0].ruled_out, [no_key]);
        assert_eq!(models[0].endpoint, None);
        assert_eq!(choices(prompt).unwrap(), (Vec::new(), Vec::new()));
        let gone = NodeId(99);
        assert!(matches!(
            choices(gone),
            Err(Error::NodeNotFound { node }) if node == gone
        ));
    }

    #[test]
    fn a_pin_to_the_endpoint_routing_would_choose_leaves_the_key() {
        let endpoints = [of_model("a", "wan"), of_model("b", "veo")];
        let key = |pin, others| {
            let dag = compile_with(routed_video(pin, others), &endpoints).unwrap();
            dag.nodes[1].key
        };
        let key_unpinned = key(None, false);

        let exact = NodePin::Endpoint(EndpointId("a".to_owned()));
        assert_eq!(key(None, true), key_unpinned);
        assert_eq!(key(Some(exact), false), key_unpinned);
        assert_eq!(key(model_pin("wan"), true), key_unpinned);
        assert_ne!(key(model_pin("veo"), false), key_unpinned);
    }

    #[test]
    fn what_a_pin_goes_against_is_on_the_node_after_how_it_was_fitted() {
        let mut graph = sized_video(&[duration(6)]);
        graph.pin(NodeId(2), "limited");
        let mut project = project(graph);
        project.routing_policy.per_job_cap = Some(Usd::from_cents(50));
        let dag = compile(
            &project,
            SHOT,
            Revision(3),
            &registry(),
            &[limited()],
            &circumstances(),
        );

        let node = &dag.unwrap().nodes[1];

        let rule = RejectionReason::OverJobCap {
            estimate: dollars("1.00"),
            cap: Usd::from_cents(50),
        };
        assert!(matches!(
            node.warnings[..],
            [
                CompileWarning::LongerDuration { .. },
                CompileWarning::PinAgainstPolicy { rule: ref against },
            ] if *against == rule
        ));
        assert_eq!(node.cost, Some(dollars("1.00")));
    }

    #[test]
    fn a_pin_to_a_retired_endpoint_does_not_compile_and_names_its_replacement() {
        let retired = EndpointDescriptor {
            retirement: Some(crate::providers::Retirement {
                on: Date::new(2026, 12, 1).unwrap(),
                replacement: Some(EndpointId("wan-3".to_owned())),
            }),
            ..of_model("wan-2", "wan")
        };
        let said = |pin| {
            let refused = compile_with(
                routed_video(Some(pin), false),
                std::slice::from_ref(&retired),
            );
            let [error] = &errors(refused)[..] else {
                panic!("expected one problem");
            };
            assert_eq!(error.nodes(), [NodeId(2)]);
            error.to_string()
        };

        assert_eq!(
            said(NodePin::Endpoint(EndpointId("wan-2".to_owned()))),
            "Node 2 is pinned to wan-2, which can't be used: \
             it retired on 2026-12-01, replaced by wan-3"
        );
        assert_eq!(
            said(model_pin("wan").unwrap()),
            "Node 2 is pinned to the Model wan, whose Endpoints are all ruled out: \
             wan-2: it retired on 2026-12-01, replaced by wan-3"
        );
    }

    #[test]
    fn a_pin_to_a_model_that_can_not_do_it_or_of_a_node_that_asks_for_nothing_is_an_error() {
        let mut graph = routed_video(model_pin("wna"), false);
        let pinned = graph.0.set_routing(NodeId(1), model_pin("wan"), false);
        pinned.unwrap();

        let refused = errors(compile_with(graph, &[of_model("a", "wan")]));

        assert_eq!(
            refused,
            [
                CompileError::ModelPinWithoutCapability {
                    node: NodeId(1),
                    model: model("wan"),
                },
                CompileError::PinnedModelRuledOut {
                    node: NodeId(2),
                    model: model("wna"),
                    capability: T2V,
                    rejected: Vec::new(),
                },
            ]
        );
        assert_eq!(
            refused[1].to_string(),
            "Node 2 is pinned to the Model wna, of which no Endpoint offers text_to_video"
        );
    }

    #[test]
    fn a_node_is_told_when_its_last_result_came_from_another_endpoint() {
        let warned = |last: &[(u64, &str)]| {
            let mut dag = compile_with(routed_video(None, false), &[of_model("a", "wan")]).unwrap();
            let before = dag.clone();
            let last = last.iter().map(|(node, id)| {
                let last = LastResult {
                    key: CacheKey(BlobHash::of(b"before an edit")),
                    ran_on: EndpointId((*id).to_owned()),
                    fallbacks: Default::default(),
                };
                (NodeId(*node), last)
            });
            dag.warn_of_reroutes(&last.collect(), &Asks::default());
            let warnings = std::mem::take(&mut dag.nodes[1].warnings);
            assert_eq!(dag, before, "nothing else changes");
            warnings
        };

        assert_eq!(warned(&[]), [], "it never ran");
        assert_eq!(warned(&[(2, "a"), (9, "b")]), []);
        let rerouted = warned(&[(1, "b"), (2, "b")]);
        assert_eq!(
            rerouted,
            [CompileWarning::Rerouted {
                last: EndpointId("b".to_owned()),
                cost: dollars("0.25"),
            }]
        );
        assert_eq!(
            rerouted[0].to_string(),
            "its last result came from b, not from the Endpoint chosen now, whose Job costs $0.25"
        );
    }

    #[test]
    fn a_result_a_stand_in_made_for_this_very_node_is_no_reroute() {
        let dag = compile_with(routed_video(None, false), &[of_model("a", "wan")]).unwrap();
        let key = dag.nodes[1].key;
        let warned = |key, pin: Option<NodePin>| {
            let fallback = crate::fallback::tests::to("b", None);
            let last = LastResult {
                key,
                ran_on: fallback.ran_on.clone(),
                fallbacks: [(key, fallback)].into(),
            };
            let ask = Ask {
                key,
                capability: T2V,
                pin,
                allow_other_models: false,
                wishes: Wishes::default(),
                made: Extent::default(),
                feeds: None,
            };
            let mut dag = dag.clone();
            let asks = Asks([(NodeId(2), ask)].into());
            dag.warn_of_reroutes(&[(NodeId(2), last)].into(), &asks);
            !dag.nodes[1].warnings.is_empty()
        };

        assert!(!warned(key, None), "a Run finds it");
        let edited = CacheKey(BlobHash::of(b"before an edit"));
        assert!(warned(edited, None));
        let pin = NodePin::Endpoint(EndpointId("a".to_owned()));
        assert!(warned(key, Some(pin)), "the pin doesn't take it");
    }

    #[test]
    fn a_policy_that_leaves_the_choice_leaves_the_cache_keys() {
        let endpoints = [endpoint("test", &[T2V])];
        let keys = |policy: RoutingPolicy| {
            let mut project = project(sized_video(&[]));
            project.routing_policy = policy;
            let compiled = compile(
                &project,
                SHOT,
                Revision(3),
                &registry(),
                &endpoints,
                &circumstances(),
            );
            let nodes = compiled.unwrap().nodes.into_iter();
            nodes.map(|node| node.key).collect::<Vec<_>>()
        };
        let other = RoutingPolicy {
            preset: RoutingPreset::Local,
            reach: Reach::Offline,
            per_job_cap: Some(Usd::from_cents(25)),
            budget: Some(Usd::ZERO),
            confirm_threshold: Usd::ZERO,
            ..RoutingPolicy::default()
        };

        assert_eq!(keys(other), keys(RoutingPolicy::default()));
    }

    #[test]
    fn a_node_carries_the_endpoints_ruled_out_for_it_and_an_error_lists_every_one() {
        let named = |params: &[(&str, ParamValue)], endpoints: &[EndpointDescriptor]| {
            compile_with(sized_video(params), endpoints)
        };
        let offering = |id: &str, short_side: u32| {
            let mut offering = endpoint(id, &[T2V]);
            offering.limits.resolutions = vec![Resolution::new(short_side).unwrap()];
            offering
        };
        let ruled_out = |id: &str, short_side: u32, asked: u32| Rejection {
            endpoint: EndpointId(id.to_owned()),
            reason: RejectionReason::LimitUnmet {
                unmet: LimitUnmet::Resolution {
                    asked: Resolution::new(asked).unwrap(),
                    offered: vec![Resolution::new(short_side).unwrap()],
                },
            },
        };
        let endpoints = [offering("hd", 720), offering("fine", 1080)];

        let dag = named(&[at(1080)], &endpoints).unwrap();
        let refused = errors(named(&[at(2160)], &endpoints));

        let video = &dag.nodes[1];
        assert_eq!(video.endpoint.as_ref().unwrap().id.0, "fine");
        assert_eq!(video.rejected, [ruled_out("hd", 720, 1080)]);
        assert_eq!(dag.nodes[0].rejected, [], "a prompt asks for no Endpoint");
        assert_eq!(
            refused,
            [CompileError::NoEligibleEndpoint {
                node: NodeId(2),
                capability: T2V,
                rejected: vec![ruled_out("fine", 1080, 2160), ruled_out("hd", 720, 2160)],
            }]
        );
        assert_eq!(
            refused[0].to_string(),
            "every Endpoint that offers text_to_video is ruled out for Node 2: \
             fine: it doesn't offer 2160p, only 1080p; hd: it doesn't offer 2160p, only 720p"
        );
    }

    #[test]
    fn a_pin_to_an_endpoint_without_the_capability_does_not_compile() {
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        let video = graph.add("text_to_video");
        graph.connect(prompt, "text", video, "prompt");
        graph.pin(video, "depth");

        let errors = errors(compile_with(
            graph,
            &[endpoint("depth", &[]), endpoint("t2v", &[T2V])],
        ));

        assert_eq!(
            errors,
            [CompileError::PinLacksCapability {
                node: video,
                endpoint: EndpointId("depth".into()),
                capability: T2V,
            }]
        );
    }

    #[test]
    fn compiling_a_missing_shot_is_refused() {
        let compiled = compile(
            &project(Graph::default()),
            ShotId(99).into(),
            Revision(3),
            &registry(),
            &[],
            &circumstances(),
        );

        assert_eq!(
            compiled.unwrap_err(),
            Error::ShotNotFound { shot: ShotId(99) }
        );
    }

    #[test]
    fn a_still_feeding_a_talking_video_keeps_its_picture_on_fallback() {
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        let still = graph.add("text_to_image");
        graph.connect(prompt, "text", still, "prompt");
        let sound_prompt = graph.add("prompt");
        let sound = graph.add("sound_effect");
        graph.connect(sound_prompt, "text", sound, "prompt");
        let talks = graph.add("talking_video");
        graph.connect(still, "image", talks, "image");
        graph.connect(sound, "audio", talks, "audio");

        let endpoints = [
            endpoint("t2i", &[Capability::TextToImage]),
            endpoint("sfx", &[Capability::TextToSoundEffect]),
            endpoint("talk", &[Capability::TalkingVideo]),
        ];
        let (_, asks) = compile_asking(
            &project(graph),
            SHOT,
            Revision(1),
            &registry(),
            &endpoints,
            &circumstances(),
            &|_, _| None,
        )
        .unwrap();
        assert_eq!(
            asks.0[&still].feeds,
            Some(fallback::Fed {
                node: talks,
                by_picture: true,
            })
        );
        assert_eq!(asks.0[&sound].feeds, None);
    }

    /// Another size of picture makes neither another price nor another shape.
    #[test]
    fn a_still_that_something_is_made_of_in_3d_may_be_of_another_size_on_fallback() {
        let mut graph = Graph::default();
        let prompt = graph.add("prompt");
        let still = graph.add("text_to_image");
        graph.connect(prompt, "text", still, "prompt");
        let makes = graph.add("image_to_3d");
        graph.connect(still, "image", makes, "front");
        let of_meshes = Limits {
            three_d: crate::ThreeDLimits {
                kinds: vec![ThreeDKind::Mesh],
                ..Default::default()
            },
            ..Limits::default()
        };
        let endpoints = [
            endpoint("t2i", &[Capability::TextToImage]),
            EndpointDescriptor {
                limits: of_meshes,
                ..endpoint("mesh", &[Capability::ImageTo3D])
            },
        ];

        let (_, asks) = compile_asking(
            &project(graph),
            SHOT,
            Revision(1),
            &registry(),
            &endpoints,
            &circumstances(),
            &|_, _| None,
        )
        .unwrap();

        assert_eq!(asks.0[&still].feeds, None);
    }

    #[test]
    fn driving_audio_routes_to_endpoints_that_take_it_and_leaves_plain_keys_unchanged() {
        let mut reg = NodeRegistry::default();
        for existing in registry().descriptors() {
            let mut desc = existing.clone();
            if desc.id.0 == "text_to_video" {
                desc.inputs
                    .push(PortDecl::optional("audio", PortType::Audio));
            }
            reg.register(desc, std::sync::Arc::new(crate::run::tests::NoOp))
                .unwrap();
        }

        let make_plain = || {
            let mut g = Graph::default();
            let p = g.add("prompt");
            let v = g.add("text_to_video");
            g.connect(p, "text", v, "prompt");
            g
        };

        let plain_ep = endpoint("plain", &[T2V]);
        let mut driven_ep = endpoint("driven", &[T2V]);
        driven_ep.limits.driving_audio = crate::DrivingAudio::Needed;
        driven_ep.limits.sound = Durations::Between {
            min: Rational::whole(2),
            max: Rational::whole(8),
            step: None,
        };
        let endpoints = [plain_ep.clone(), driven_ep];

        let before = compile_with(make_plain(), &[plain_ep]).unwrap();
        let with_both = compile(
            &project(make_plain()),
            SHOT,
            Revision(1),
            &reg,
            &endpoints,
            &circumstances(),
        )
        .unwrap();
        assert_eq!(with_both.nodes[1].endpoint.as_ref().unwrap().id.0, "plain");
        assert_eq!(
            with_both.nodes[1].key, before.nodes[1].key,
            "unconnected optional audio leaves the cache key unchanged"
        );

        let mut driven_graph = Graph::default();
        let p = driven_graph.add("prompt");
        let s = driven_graph.add("source");
        let v = driven_graph.add("text_to_video");
        driven_graph.connect(p, "text", v, "prompt");
        driven_graph.connect(s, "media", v, "audio");
        let mut proj = project(driven_graph);
        let asset = AssetId(1);
        proj.assets.push(crate::Asset {
            correction: Default::default(),
            id: asset,
            name: "line.wav".to_owned(),
            blob: BlobHash::of(b"line"),
            spec: MediaSpec::Audio(AudioSpec {
                duration: Rational::whole(3),
                sample_rate: 48_000,
                channels: 1,
                codec: "pcm_s16le".to_owned(),
            }),
            user_media: false,
            made_with: Vec::new(),
        });
        proj.storyboard
            .shot_mut(SHOT_ID)
            .unwrap()
            .graph
            .nodes
            .iter_mut()
            .find(|n| n.id == s)
            .unwrap()
            .params
            .insert("asset".to_owned(), ParamValue::Asset(asset));
        let dag = compile(&proj, SHOT, Revision(1), &reg, &endpoints, &circumstances()).unwrap();
        assert_eq!(dag.nodes[2].endpoint.as_ref().unwrap().id.0, "driven");

        proj.assets[0].spec = MediaSpec::Audio(AudioSpec {
            duration: Rational::whole(5),
            sample_rate: 48_000,
            channels: 1,
            codec: "pcm_s16le".to_owned(),
        });
        let errs = errors(compile(
            &proj,
            SHOT,
            Revision(1),
            &reg,
            &endpoints,
            &circumstances(),
        ));
        assert_eq!(
            errs,
            [CompileError::SoundOutlastsVideo {
                node: v,
                sound: Rational::whole(5),
                video: Rational::whole(4),
            }]
        );

        // When an Endpoint rounds duration up (4 s -> 5 s), a 5 s sound fits
        // that fitted video at compile just as it does at runtime, while 6 s
        // outlasts it.
        let mut discrete = endpoint("discrete", &[T2V]);
        discrete.limits.driving_audio = crate::DrivingAudio::Needed;
        discrete.limits.durations = Durations::OneOf(vec![Rational::whole(5), Rational::whole(10)]);
        discrete.limits.sound = Durations::Between {
            min: Rational::whole(2),
            max: Rational::whole(10),
            step: None,
        };
        assert!(
            compile(
                &proj,
                SHOT,
                Revision(1),
                &reg,
                &[discrete.clone()],
                &circumstances()
            )
            .is_ok()
        );
        proj.assets[0].spec = MediaSpec::Audio(AudioSpec {
            duration: Rational::whole(6),
            sample_rate: 48_000,
            channels: 1,
            codec: "pcm_s16le".to_owned(),
        });
        assert_eq!(
            errors(compile(
                &proj,
                SHOT,
                Revision(1),
                &reg,
                &[discrete],
                &circumstances(),
            )),
            [CompileError::SoundOutlastsVideo {
                node: v,
                sound: Rational::whole(6),
                video: Rational::whole(5),
            }]
        );
    }

    #[test]
    fn render_set_requires_visible_pieces_scales_down_and_tracks_provenance() {
        let mut reg = registry();
        let set_source = NodeTypeDescriptor {
            reads_set: true,
            ..node_type(
                "set_source",
                &[],
                &[("camera", PortType::Camera), ("set", PortType::Set)],
                &[],
                None,
            )
        };
        let render_set = node_type(
            "render_set",
            &[("set", PortType::Set)],
            &[("depth", PortType::Video)],
            &[
                (DURATION_PARAM, ParamValue::Rational(Rational::whole(4))),
                (FRAME_RATE_PARAM, ParamValue::Rational(Rational::whole(24))),
                (
                    RESOLUTION_PARAM,
                    ParamValue::Resolution(ResolutionChoice::Auto),
                ),
            ],
            None,
        );
        for desc in [set_source, render_set] {
            reg.register(desc, std::sync::Arc::new(crate::run::tests::NoOp))
                .unwrap();
        }
        let mut graph = Graph::default();
        let src = graph.add("set_source");
        let ren = graph.add("render_set");
        graph.connect(src, "set", ren, "set");
        let mut proj = project(graph);
        proj.primary_format = Format::new(1280, 720).unwrap();
        let scene_id = crate::SceneId(1);
        proj.storyboard
            .insert_scene(crate::Scene::new(scene_id, "Room".to_owned()), None)
            .unwrap();
        proj.storyboard
            .move_shot(
                SHOT_ID,
                Slot {
                    scene: Some(scene_id),
                    index: None,
                },
            )
            .unwrap();

        // Empty Set -> NothingInSet.
        assert_eq!(
            errors(compile(
                &proj,
                SHOT,
                Revision(1),
                &reg,
                &[],
                &circumstances()
            )),
            [CompileError::NothingInSet { node: ren }]
        );

        // Place a mesh in the Location made by a cloud Endpoint and owned by the user.
        let asset_id = AssetId(1);
        let made = MadeWith::Endpoint {
            endpoint: EndpointId("fal/mesh".to_owned()),
            output_rights: None,
            usage_terms: None,
        };
        proj.assets.push(Asset {
            id: asset_id,
            name: "Chair".to_owned(),
            blob: BlobHash::of(b"chair"),
            spec: MediaSpec::Mesh(crate::MeshSpec {
                triangles: 12,
                materials: 1,
                bounds: crate::BoundingBox {
                    from: [Millionths::ZERO; 3],
                    to: [Millionths::ONE; 3],
                },
                animated: false,
            }),
            correction: crate::Correction::NONE,
            user_media: true,
            made_with: vec![made.clone()],
        });
        let piece_id = crate::SetItemId(1);
        proj.storyboard
            .scenes
            .iter_mut()
            .find(|s| s.id == scene_id)
            .unwrap()
            .location
            .items
            .set_pieces
            .push(crate::SetPiece {
                id: piece_id,
                name: "Chair".to_owned(),
                asset: asset_id,
                transform: crate::Transform::default(),
            });

        let dag = compile(&proj, SHOT, Revision(1), &reg, &[], &circumstances()).unwrap();
        let node = dag.nodes.iter().find(|n| n.id == ren).unwrap();
        assert_eq!(
            node.params.get(FRAME_SIZE_PARAM),
            Some(&ParamValue::FrameSize(Format::new(1280, 720).unwrap()))
        );
        assert!(node.takes_user_media && node.makes_user_media);
        assert_eq!(node.made_from, vec![made]);

        // Asking for a smaller resolution scales down; asking for a larger stays at primary Format.
        let set_res = |proj: &mut Project, res: u32| {
            let r = ResolutionChoice::Named(Resolution::new(res).unwrap());
            proj.storyboard
                .shot_mut(SHOT_ID)
                .unwrap()
                .graph
                .nodes
                .iter_mut()
                .find(|n| n.id == ren)
                .unwrap()
                .params
                .insert(RESOLUTION_PARAM.to_owned(), ParamValue::Resolution(r));
        };
        set_res(&mut proj, 360);
        let dag = compile(&proj, SHOT, Revision(1), &reg, &[], &circumstances()).unwrap();
        let small = dag.nodes.iter().find(|n| n.id == ren).unwrap();
        assert_eq!(
            small.params.get(FRAME_SIZE_PARAM),
            Some(&ParamValue::FrameSize(Format::new(640, 360).unwrap()))
        );
        set_res(&mut proj, 1080);
        let dag = compile(&proj, SHOT, Revision(1), &reg, &[], &circumstances()).unwrap();
        let capped = dag.nodes.iter().find(|n| n.id == ren).unwrap();
        assert_eq!(
            capped.params.get(FRAME_SIZE_PARAM),
            Some(&ParamValue::FrameSize(Format::new(1280, 720).unwrap()))
        );

        // Hiding the only Location Set Piece in this Shot makes the Set empty again.
        proj.storyboard
            .shot_mut(SHOT_ID)
            .unwrap()
            .set
            .hidden
            .insert(piece_id);
        assert_eq!(
            errors(compile(
                &proj,
                SHOT,
                Revision(1),
                &reg,
                &[],
                &circumstances()
            )),
            [CompileError::NothingInSet { node: ren }]
        );
    }
}
