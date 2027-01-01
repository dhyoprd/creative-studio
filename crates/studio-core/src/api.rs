//! The Command/Event API (ADR-0002, ADR-0008). These serde types are its only
//! schema: they travel unserialized over channels in process and as JSON-RPC
//! 2.0 over WebSocket, and [`json_schema`] generates the checked-in wire schema.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::acceptance::RunAcceptance;
use crate::analysis::{AnalysisId, AnalysisOutcome, AnalysisSubject};
use crate::asset::AssetId;
use crate::camera::{CameraKey, CameraSample, CameraTimes};
use crate::camera_moves::{CameraMove, CameraReading};
use crate::character::{CharacterId, CharacterReference};
use crate::cloning::{CloneStanding, CloningOutcome, VoiceClone};
use crate::compile::{CompileWarning, ExecutionDag};
use crate::cue::CueId;
use crate::cue_fit::{CueFit, FitOfCue, UnplacedCue};
use crate::drift::DriftSource;
use crate::error::Error;
use crate::export::{ExportCodec, ExportId, ExportRecord};
use crate::fallback::{FailedTry, Fallback, MissedFallback};
use crate::frames::DEFAULT_JPEG_QUALITY;
use crate::graph::{NodeEditor, NodeId, ParamValue, PortRef};
use crate::jobs::{FailureKind, JobId, JobPhase};
use crate::ledger::{JobRecord, JobRecordId, Spend};
use crate::lights::{Environment, LightChange, LightSettings};
use crate::media::Correction;
use crate::mixing::{ClipSoundChange, Gain, Pan};
use crate::model::{EditRate, Format, Project, ProjectId, Revision};
use crate::money::Usd;
use crate::node_types::{NodeTypeDescriptor, NodeTypeId};
use crate::owner::Owner;
use crate::playback::{
    ListeningVolume, PlaybackSound, PlaybackSource, PlaybackStopReason, SoundLevels,
};
use crate::preview::FrameStreamId;
use crate::pricing::Estimate;
use crate::providers::{Capability, EndpointDescriptor, EndpointId, ModelId, ProviderId};
use crate::reuse::Reuse;
use crate::routing::{EndpointChoice, ModelChoice, Rejection, RoutingPolicy};
use crate::run::RunId;
use crate::secrets::{ProviderKey, ProviderStatus};
use crate::sets::{ResolvedSet, SetHolder, SetItemId, SetPieceChange, Transform};
use crate::simple_shape::SimpleShape;
use crate::storyboard::{SceneId, ShotId};
use crate::take::{Take, TakeId};
use crate::time::{Rational, TimeRange};
use crate::timeline::{ClipId, ClipSource, TrackId, TrackKind};
use crate::voice::{ProviderVoice, ReadyMadeVoice, SpokenVoice, VoiceId, VoiceReference};
use crate::waveforms::Waveform;
use crate::weights::EndpointWeights;
use crate::weights::ModelStatus;

/// One request: a command plus, optionally, the revision its client expects
/// the target project to be at. A mismatch is refused with
/// [`Error::StaleRevision`] and changes nothing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Request {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_revision: Option<Revision>,
    #[serde(flatten)]
    pub command: Command,
}

impl Request {
    pub fn new(command: Command) -> Self {
        Self {
            expect_revision: None,
            command,
        }
    }

    /// The same request, refused unless the project is at `revision`.
    pub fn expecting(mut self, revision: Revision) -> Self {
        self.expect_revision = Some(revision);
        self
    }
}

/// Every command, query and session command. The variant name is the
/// JSON-RPC method.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Command {
    // Session commands: they target no single project and bump no revision.
    /// Creates `<path>/<name>.studio/` and opens it.
    CreateProject {
        path: PathBuf,
        name: String,
        script: String,
        edit_rate: EditRate,
        primary_format: Format,
    },
    /// Opens a `.studio` bundle, running its migrations forward if needed.
    OpenProject {
        path: PathBuf,
    },
    /// Stops the project's writer once every earlier request is applied.
    /// Its Runs end as failed. Its cloud Jobs aren't cancelled: opening the
    /// project again picks them up.
    CloseProject {
        project: ProjectId,
    },
    ListOpenProjects,

    // Project mutations: each goes through the project's single writer,
    // bumps its revision, emits `changed`, and is undoable.
    /// Sets or replaces the project's Script.
    SetScript {
        project: ProjectId,
        script: String,
    },
    /// Replaces the project's Routing Policy as a whole. The next compile
    /// goes by it. Existing Takes stay, and nothing becomes Stale.
    SetRoutingPolicy {
        project: ProjectId,
        policy: RoutingPolicy,
    },
    /// Creates an empty Scene at `index` among the Scenes, or after the last.
    CreateScene {
        project: ProjectId,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Renames a Scene; a name must not be blank.
    RenameScene {
        project: ProjectId,
        scene: SceneId,
        name: String,
    },
    /// Moves a Scene to `index` among the Scenes, its Shots with it.
    ReorderScene {
        project: ProjectId,
        scene: SceneId,
        index: u32,
    },
    /// Deletes a Scene together with its Shots. A Cue that is anchored to one
    /// of them no longer is.
    DeleteScene {
        project: ProjectId,
        scene: SceneId,
    },
    /// Creates a Shot owning one empty Node Graph, in `scene` or, without
    /// one, as an unplaced Shot; at `index` there, or after the last Shot.
    CreateShot {
        project: ProjectId,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scene: Option<SceneId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Renames a Shot; a name must not be blank.
    RenameShot {
        project: ProjectId,
        shot: ShotId,
        name: String,
    },
    /// Reorders a Shot within its Scene, or moves it to another Scene or, without `scene`,
    /// to the unplaced Shots. `index` is its position once moved; without
    /// one it goes after the last Shot there.
    MoveShot {
        project: ProjectId,
        shot: ShotId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scene: Option<SceneId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Deletes a Shot together with its Node Graph. A Cue that is anchored to
    /// it no longer is.
    DeleteShot {
        project: ProjectId,
        shot: ShotId,
    },
    /// Creates a Cue with an empty Node Graph, at position `index` among the
    /// Cues or after the last.
    CreateCue {
        project: ProjectId,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Renames a Cue; a name must not be blank.
    RenameCue {
        project: ProjectId,
        cue: CueId,
        name: String,
    },
    /// Moves a Cue so that it is at position `index` among the Cues.
    ReorderCue {
        project: ProjectId,
        cue: CueId,
        index: u32,
    },
    /// Deletes a Cue together with its Node Graph.
    DeleteCue {
        project: ProjectId,
        cue: CueId,
    },
    /// Replaces the Shots a Cue is anchored to as a whole, in the order given.
    /// There may be none, and none may be named twice.
    SetAnchoredShots {
        project: ProjectId,
        cue: CueId,
        shots: Vec<ShotId>,
    },
    /// Replaces a Shot's virtual camera as a whole with the Camera Path
    /// through `keys`, given in any order, or without them with that of a
    /// Shot nobody has directed. To copy another Shot's, give its keys. The
    /// rotations are normalised.
    SetCamera {
        project: ProjectId,
        shot: ShotId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keys: Option<Vec<CameraKey>>,
    },
    /// Puts a mesh or splat Asset into a Scene's Location, and so into all its
    /// Shots, or into one Shot's own Set. Without a name it is called as its
    /// Asset is. The reply is the id that it has for good.
    PlaceSetPiece {
        project: ProjectId,
        #[serde(flatten)]
        holder: SetHolder,
        asset: AssetId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(flatten)]
        transform: Transform,
    },
    /// Places a shape that ships with the app, as [`Command::PlaceSetPiece`] does
    /// with an Asset. If the project has no Asset of it yet, one is added, and it
    /// is still one undo step.
    PlaceSimpleShape {
        project: ProjectId,
        #[serde(flatten)]
        holder: SetHolder,
        shape: SimpleShape,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(flatten)]
        transform: Transform,
    },
    /// Changes what is given of a Set Piece, wherever it is: one of a Location
    /// in every Shot of the Scene, except where a Shot hides it.
    UpdateSetPiece {
        project: ProjectId,
        item: SetItemId,
        #[serde(flatten)]
        change: SetPieceChange,
    },
    /// Changes a Set Piece of the Location in one Shot alone: hides it there,
    /// and gives the Shot a copy of its own with what is given changed, as one
    /// undo step. The reply is the id of the copy.
    UpdateSetPieceInShot {
        project: ProjectId,
        shot: ShotId,
        item: SetItemId,
        #[serde(flatten)]
        change: SetPieceChange,
    },
    /// Puts a light into a Scene's Location, and so into all its Shots, or into
    /// one Shot's own Set. Without a name it is called by its kind. The reply is
    /// the id that it has for good.
    PlaceLight {
        project: ProjectId,
        #[serde(flatten)]
        holder: SetHolder,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(flatten)]
        settings: LightSettings,
    },
    /// Changes what is given of a light, wherever it is, as
    /// [`Command::UpdateSetPiece`] does.
    UpdateLight {
        project: ProjectId,
        item: SetItemId,
        #[serde(flatten)]
        change: LightChange,
    },
    /// Changes a light of the Location in one Shot alone, as
    /// [`Command::UpdateSetPieceInShot`] does.
    UpdateLightInShot {
        project: ProjectId,
        shot: ShotId,
        item: SetItemId,
        #[serde(flatten)]
        change: LightChange,
    },
    /// Gives a Scene's Location another environment, or none.
    SetEnvironment {
        project: ProjectId,
        scene: SceneId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        environment: Option<Environment>,
    },
    /// Hides the environment of a Shot's Location in that Shot alone, and that
    /// of any Location it comes to be in. There may be none yet.
    HideEnvironment {
        project: ProjectId,
        shot: ShotId,
    },
    /// Shows the environment of its Location again in a Shot that hides it.
    ShowEnvironment {
        project: ProjectId,
        shot: ShotId,
    },
    /// Takes something out of the Location or the Set that holds it.
    RemoveSetItem {
        project: ProjectId,
        item: SetItemId,
    },
    /// Hides something of a Shot's Location in that Shot alone.
    HideSetItem {
        project: ProjectId,
        shot: ShotId,
        item: SetItemId,
    },
    /// Shows something again that a Shot hides of its Location.
    ShowSetItem {
        project: ProjectId,
        shot: ShotId,
        item: SetItemId,
    },
    /// Adds Camera Moves to a Shot's virtual camera, in the order given, as
    /// one undo step. They are written as keys, and not kept as Moves. A Move
    /// leaves the keys before its span as they are. If the camera arrives
    /// there from another place, it slows down for what comes next, as it does
    /// at any key. Over the span its change grows evenly, and
    /// it stays afterwards, so later keys are carried along. Its direction is
    /// the camera's own at the start of its span, and Moves that overlap add
    /// up.
    ApplyCameraMoves {
        project: ProjectId,
        shot: ShotId,
        moves: Vec<CameraMove>,
    },
    /// Creates a Character without references, after the others. No other
    /// Character may have its name, and spaces around it are dropped.
    CreateCharacter {
        project: ProjectId,
        name: String,
    },
    /// Renames a Character. A name must not be blank, nor another
    /// Character's.
    RenameCharacter {
        project: ProjectId,
        character: CharacterId,
        name: String,
    },
    /// Deletes a Character, even one that Nodes use. Those then don't
    /// compile.
    DeleteCharacter {
        project: ProjectId,
        character: CharacterId,
    },
    /// Replaces a Character's references as a whole, in the order given. The
    /// first is the main view. Each must be an image Asset, and a crop must
    /// be some of it.
    SetCharacterReferences {
        project: ProjectId,
        character: CharacterId,
        references: Vec<CharacterReference>,
    },
    /// Has a Character speak in a Voice, or without one in none. Others may
    /// speak in it too.
    SetCharacterVoice {
        project: ProjectId,
        character: CharacterId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        voice: Option<VoiceId>,
    },
    /// Creates a Voice with only a name, after the others. No other Voice may
    /// have its name, and spaces around it are dropped.
    CreateVoice {
        project: ProjectId,
        name: String,
    },
    /// Renames a Voice. A name must not be blank, nor another Voice's.
    RenameVoice {
        project: ProjectId,
        voice: VoiceId,
        name: String,
    },
    /// Deletes a Voice, even one that Characters speak in, who then have none.
    /// Undo gives it back to them. Its clones stay with their Providers, and
    /// the reply names them: `remove_clone` is for those.
    DeleteVoice {
        project: ProjectId,
        voice: VoiceId,
    },
    /// Says in words what a Voice is like, or without them nothing. That alone
    /// can't speak.
    SetVoiceDescription {
        project: ProjectId,
        voice: VoiceId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    /// Replaces a Voice's references as a whole, in the order given. Each must be
    /// an audio Asset, and a range must be some of it.
    SetVoiceReferences {
        project: ProjectId,
        voice: VoiceId,
        references: Vec<VoiceReference>,
    },
    /// Has a Voice speak with one of a Provider's ready-made voices. It holds for
    /// every Endpoint of the Provider that has the same set of voices, and takes
    /// the place of another ready-made voice from that set. One of the project's
    /// clones is bound as that again. Neither the Provider nor its voice is
    /// checked, since a project may come from somebody who has Providers that
    /// aren't here.
    AddVoiceBinding {
        project: ProjectId,
        voice: VoiceId,
        #[serde(flatten)]
        of: ProviderVoice,
    },
    /// Has a Voice no longer speak with one of a Provider's voices.
    RemoveVoiceBinding {
        project: ProjectId,
        voice: VoiceId,
        #[serde(flatten)]
        of: ProviderVoice,
    },
    /// Adds a Node of `node_type` to a Shot's or a Cue's Node Graph, with `params` set.
    /// Whether the type exists, and the params fit it, is for `compile` to say.
    AddNode {
        project: ProjectId,
        #[serde(flatten)]
        owner: Owner,
        node_type: NodeTypeId,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        params: BTreeMap<String, ParamValue>,
    },
    /// Removes a Node together with its connections.
    RemoveNode {
        project: ProjectId,
        #[serde(flatten)]
        owner: Owner,
        node: NodeId,
    },
    /// Feeds the input `to` from the output `from`. An input takes one
    /// connection; whether the ports exist and fit is for `compile` to say.
    Connect {
        project: ProjectId,
        #[serde(flatten)]
        owner: Owner,
        from: PortRef,
        to: PortRef,
    },
    /// Removes the connection from `from` to `to`.
    Disconnect {
        project: ProjectId,
        #[serde(flatten)]
        owner: Owner,
        from: PortRef,
        to: PortRef,
    },
    /// Sets a Node's param or, without a `value`, returns it to its default.
    SetParam {
        project: ProjectId,
        #[serde(flatten)]
        owner: Owner,
        node: NodeId,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<ParamValue>,
    },
    /// Marks a Node as an Output Node, or with `output: false` unmarks it.
    SetOutputNode {
        project: ProjectId,
        #[serde(flatten)]
        owner: Owner,
        node: NodeId,
        output: bool,
    },
    /// Pins a Node to an Endpoint, which Routing then always chooses, or
    /// without an `endpoint` unpins it. A Node has one pin, so this replaces
    /// a pin to a Model too. Whether other Models are allowed stays as
    /// `set_node_routing` left it, and counts for nothing while the Node is
    /// pinned to an Endpoint.
    PinEndpoint {
        project: ProjectId,
        #[serde(flatten)]
        owner: Owner,
        node: NodeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        endpoint: Option<EndpointId>,
    },
    /// Pins a Node to a `model`, of whose Endpoints Routing then chooses the
    /// best, or without one unpins it. A Node has one pin, so this replaces a
    /// pin to an Endpoint too.
    ///
    /// With `allow_other_models`, the best Endpoint of the other Models is
    /// chosen if none of the pinned Model's is eligible, with a warning.
    /// Without a `model` that changes nothing at compile. Either way it also
    /// lets a Job go to another Model if every Endpoint of its own fails
    /// while it runs.
    SetNodeRouting {
        project: ProjectId,
        #[serde(flatten)]
        owner: Owner,
        node: NodeId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<ModelId>,
        #[serde(default)]
        allow_other_models: bool,
    },
    /// Gives a Node a new seed, so it and everything it feeds runs again on
    /// the next Run, and Jobs are paid for again. It is the only way to get
    /// a new result from unchanged inputs (ADR-0006).
    Reroll {
        project: ProjectId,
        #[serde(flatten)]
        owner: Owner,
        node: NodeId,
    },
    /// Sets how a Node editor shows one or more Nodes of a Shot or a Cue: where each
    /// is, whether it is collapsed and its comment. Each Node may be named
    /// once, and either every Node is set or none. It is one undo step, and
    /// it never changes a cache key, a compile or what a Run costs. A client
    /// sends it once per gesture, not once per movement.
    SetNodeEditor {
        project: ProjectId,
        #[serde(flatten)]
        owner: Owner,
        nodes: Vec<NodeEditorUpdate>,
    },
    /// Imports the image, video, audio or 3D file at `path`, a path on the engine's
    /// machine, as an Asset. Its bytes are copied byte-exact into the
    /// bundle, and an Asset holding the same bytes as another shares its
    /// blob (ADR-0007, ADR-0015).
    ImportMedia {
        project: ProjectId,
        path: PathBuf,
    },
    /// Adds a shape that ships with the app as an Asset, to block out a place
    /// with. It isn't the user's media. If the project has an Asset of it
    /// already, nothing is added and that one is the reply.
    AddSimpleShape {
        project: ProjectId,
        shape: SimpleShape,
    },
    /// Sets which way up a 3D Asset is and how large, for every Set that has it. The
    /// Asset's bytes stay as they are. The scale has to be above 0.
    SetCorrection {
        project: ProjectId,
        asset: AssetId,
        #[serde(flatten)]
        correction: Correction,
    },
    /// Keeps what `output` of a Shot's or a Cue's Node Graph gives as an Asset,
    /// which stays whatever becomes of the graph and the cache (ADR-0006). It
    /// is the result that a Run would find cached now. Without one the Node has
    /// to run first, and the command is refused with `no_result_to_keep`. Only
    /// media can be kept, and as for a Run, the whole graph has to compile.
    ///
    /// The Asset is called `name`, or after its Node without one. If the
    /// project has an Asset of the very result already, such as from its Take,
    /// nothing is added and that one is the reply.
    KeepAsAsset {
        project: ProjectId,
        #[serde(flatten)]
        owner: Owner,
        output: PortRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Makes `take`, one of its owner's Takes, the selected Take.
    SelectTake {
        project: ProjectId,
        #[serde(flatten)]
        owner: Owner,
        take: TakeId,
    },
    /// Adds an empty Track to the Timeline, above the others.
    AddTrack {
        project: ProjectId,
        #[serde(flatten)]
        kind: TrackKind,
    },
    /// Places a Shot, a Cue or an imported Asset on a Track as a Clip, showing it
    /// from `in_point` to `out_point` from `start` on the Timeline. On an audio
    /// Track its sound is placed instead of its picture. Clips on one Track
    /// can't overlap. What has no picture is refused on a video Track, and
    /// what has no sound on an audio Track.
    ///
    /// `with_sound` asks for the sound of a picture too. If it has any, that
    /// goes over the same time on the first audio Track with room, or on a new
    /// one, and the two Clips are linked.
    PlaceClip {
        project: ProjectId,
        track: TrackId,
        source: ClipSource,
        start: Rational,
        in_point: Rational,
        out_point: Rational,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        with_sound: bool,
    },
    /// Places the sound of a Clip on a video Track, as `place_clip` does when
    /// asked for it. Refused if the Clip is linked already, or its sound is
    /// heard over the same time from a Clip that it could be linked with.
    AddClipSound {
        project: ProjectId,
        clip: ClipId,
    },
    /// Links a Clip on a video Track with one on an audio Track, neither of
    /// which is linked. Whichever of them is then moved, trimmed, pinned or
    /// removed, the same is done to the other, or to neither if that one can't
    /// be. A Clip goes to another Track alone, and only Clips of the same Shot
    /// or Cue are pinned together.
    LinkClips {
        project: ProjectId,
        picture: ClipId,
        sound: ClipId,
    },
    /// Unlinks a Clip and the one it is linked with.
    UnlinkClip {
        project: ProjectId,
        clip: ClipId,
    },
    /// Moves a Clip to `start`, on `track` or, without one, on its own. It
    /// can't move to a Track of the other kind. A Clip that is linked with it
    /// moves as much, on its own Track.
    MoveClip {
        project: ProjectId,
        clip: ClipId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        track: Option<TrackId>,
        start: Rational,
    },
    /// Sets the stretch of its source a Clip shows. It still starts where it
    /// did on the Timeline. Of a Clip that is linked with it, both ends change
    /// as much.
    TrimClip {
        project: ProjectId,
        clip: ClipId,
        in_point: Rational,
        out_point: Rational,
    },
    /// Takes a Clip off the Timeline, and the one that is linked with it.
    RemoveClip {
        project: ProjectId,
        clip: ClipId,
    },
    /// Pins a Shot's or a Cue's Clip to one of its Takes, or without a `take`
    /// lets it follow the selected Take again. A Take that has nothing of the
    /// kind of the Clip's Track is refused.
    PinClip {
        project: ProjectId,
        clip: ClipId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        take: Option<TakeId>,
    },
    /// Names the Output Node whose audio a Shot's or a Cue's Clip on an audio
    /// Track lets be heard, or without `output` goes by the sound of the whole Take again.
    SetClipOutput {
        project: ProjectId,
        clip: ClipId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<NodeId>,
    },
    /// Changes how a Clip on an audio Track sounds, in what is given, which is
    /// at least one value. Lengths are in seconds, and 0 is none. A fade needs
    /// room in its Clip beside the others, and a crossfade also another Clip that
    /// touches this one before it, and room in that. A crossfade takes the place
    /// of the fades at its cut, in both Clips.
    SetClipSound {
        project: ProjectId,
        clip: ClipId,
        #[serde(flatten)]
        change: ClipSoundChange,
    },
    /// Changes how an audio Track sounds, in what is given, which is at least
    /// one value.
    SetTrackSound {
        project: ProjectId,
        track: TrackId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gain: Option<Gain>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pan: Option<Pan>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        muted: Option<bool>,
    },
    /// Makes a first cut: places a Clip covering the whole selected Take of
    /// every Shot in a Scene that has one and no Clip on a video Track, in
    /// Storyboard order, end to end after the last Clip of `track`, or
    /// without one of the first video Track, which is added if there is
    /// none. A still Take is placed for five seconds, and one that holds only
    /// audio is skipped for now. The sound of each Clip placed goes along,
    /// linked, as with `place_clip`, unless a Clip places the sound of its Shot
    /// already. `track` can't be an audio Track.
    ///
    /// Then it places each Cue that has a Take, anchored Shots and no Clip:
    /// all of its selected Take, from the start of its first anchored Shot's
    /// Clip, on the first audio Track with room, or on a new one.
    ///
    /// All of it is one mutation and one undo step; with nothing to place it
    /// changes nothing, and the revision stays.
    SeedTimeline {
        project: ProjectId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        track: Option<TrackId>,
    },
    /// Reverts the session's latest mutation that is not already undone.
    Undo {
        project: ProjectId,
    },
    /// Reapplies the latest undone mutation.
    Redo {
        project: ProjectId,
    },

    // Queries: they change nothing.
    /// The project at its current revision.
    Snapshot {
        project: ProjectId,
    },
    /// Compiles a Shot's or a Cue's Node Graph into the Execution DAG a Run would
    /// execute: each Node's routed Endpoint and cost, the Endpoints that were
    /// ruled out for it and why, and the full cost. With it comes what is
    /// cached or in flight, and so what a Run would newly cost. Runs nothing.
    Compile {
        project: ProjectId,
        #[serde(flatten)]
        owner: Owner,
    },
    /// A Shot's virtual camera at the moments `times` names, as the preview
    /// and every Provider get it. Before its first key and after its last, it
    /// is as it is there.
    SampleCamera {
        project: ProjectId,
        shot: ShotId,
        times: CameraTimes,
    },
    /// All that there is in a Shot: its Scene's Location without what the Shot
    /// hides, then the Shot's own, and its virtual camera.
    ResolveSet {
        project: ProjectId,
        shot: ShotId,
    },
    /// A Shot's virtual camera as the Camera Moves that come nearest to it,
    /// with what they don't express.
    ReadCameraMoves {
        project: ProjectId,
        shot: ShotId,
    },
    /// By how much a Cue on the Timeline ends after or before the last of the
    /// Shots it is anchored to, or what it takes to say. A `snapshot` has it of
    /// every Cue.
    CueFit {
        project: ProjectId,
        cue: CueId,
    },
    /// The project's Voices, in the order they were made, each with the Characters
    /// that speak in it, and the clones that were made of them.
    ListVoices {
        project: ProjectId,
    },
    /// A Shot's or a Cue's Takes, oldest first, and which one is selected.
    ListTakes {
        project: ProjectId,
        #[serde(flatten)]
        owner: Owner,
    },
    /// The project's Jobs, oldest first, with those of earlier sessions, and
    /// what they cost. Undo changes neither.
    ListJobs {
        project: ProjectId,
    },
    /// Every registered Node type: its ports, its params with their
    /// defaults, its cost class and the Capability it asks for. It is about
    /// the engine, not a project, so it takes no project and no revision.
    ListNodeTypes,
    /// Every registered Endpoint that serves `capability`, in registration
    /// order: the ones a Node asking for it may be pinned to.
    ///
    /// Given a `project`, it also says which of them are ruled out there, by
    /// its Routing Policy or because they can't be used now, for an unpinned
    /// Node that asks for nothing beyond the primary Format. What a Node asks for besides, such as a length, may rule out
    /// more: `compile` says so. Without one it is about the engine alone, and
    /// takes no revision.
    ListEndpoints {
        capability: Capability,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<ProjectId>,
    },
    /// What a Node may be pinned to: each Endpoint that offers the Capability
    /// it asks for, and each of their Models, given all else it asks for now.
    /// Its own pin changes nothing of that, and neither it nor its Shot need
    /// compile. A Node that asks for no Capability has none.
    ///
    /// `list_endpoints` is about a Capability, not a Node: it leaves out the
    /// Node's length, resolution and inputs, and gives the first reason alone,
    /// be it one that a pin wins over. This gives every reason, and says which
    /// those are. It agrees with what `compile` makes of each pin.
    ListNodeEndpoints {
        project: ProjectId,
        #[serde(flatten)]
        owner: Owner,
        node: NodeId,
    },

    // Work commands: they start async work and return its id.
    /// Compiles a Shot's or a Cue's Node Graph as of now and Runs it. Its events
    /// follow, from `run_started` to `run_finished`; a Run that completes
    /// the Output Nodes yields a Take, which becomes the selected Take.
    ///
    /// A Run that would spend above the project's confirm threshold, send the
    /// user's media to an Endpoint for the first time, download a Model's
    /// weights or repeat a Job whose fate is unknown is refused with
    /// `acceptance_required`, which lists all it needs, and submits nothing.
    /// What is cached or already being made needs nothing.
    ///
    /// One that would pass the project's budget is refused before that, with
    /// `over_budget`, and no `acceptance` covers it. A Job that would, once
    /// the Run is under way, isn't submitted, and its Node fails.
    Run {
        project: ProjectId,
        #[serde(flatten)]
        owner: Owner,
        /// Given, a partial Run: only these Nodes and the Nodes that feed
        /// them run, and it yields a Take only if those include every
        /// Output Node.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        targets: Option<Vec<NodeId>>,
        /// What the user agreed to, for a Run that was refused or to state
        /// the most it may cost without being asked first.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        acceptance: Option<RunAcceptance>,
    },
    /// Cancels a Run in progress, cooperatively: it starts nothing more and
    /// finishes as cancelled at once, without a Take. The Jobs it was waiting
    /// for are cancelled as `cancel_job` does, except those another Run needs.
    CancelRun {
        project: ProjectId,
        run: RunId,
    },
    /// Gives up a Job that no Run is waiting for, such as one resumed after a
    /// restart: one on this machine stops, and any other's Provider is asked
    /// to cancel it. The reply comes at once, with the request in the ledger
    /// as the Job's `cancel_requested_at`. `job_updated` events say what
    /// follows. The Job is `cancelled` only once its Provider confirms it; if
    /// it finishes anyway, its result is cached for the next Run, and if the
    /// Provider can't be asked, the Job stays `submitted` with the reason and
    /// it is asked again. Asking twice changes nothing. A Job that a Run needs
    /// is refused with `job_in_use`, and one that is over with `job_is_over`.
    /// It bumps no revision and can't be undone.
    CancelJob {
        project: ProjectId,
        job: JobRecordId,
    },
    /// Dismisses an `unknown` Job, so that it asks for no more attention. It
    /// stays `unknown` in the ledger, and its estimate in the spend. Any other
    /// Job is refused with `job_not_unknown`; dismissing one twice changes
    /// nothing. It bumps no revision and can't be undone.
    DismissJob {
        project: ProjectId,
        job: JobRecordId,
    },
    /// Exports the Timeline, as it is now, to a WebM file at `path`, a path
    /// on the engine's machine outside the bundle, at the Edit Rate and the
    /// primary Format's size. Where no Clip shows, the file is black. It
    /// sounds as the Timeline does when it is played, and without a Clip on an
    /// audio Track it has no sound at all. A Clip in it whose Shot has no Take is
    /// refused with `clip_has_no_media`, and one whose sound isn't measured yet
    /// with `sound_unmeasured`. Its events follow, ending with
    /// `export_finished`. It bumps no revision.
    Export {
        project: ProjectId,
        codec: ExportCodec,
        path: PathBuf,
        /// Given, only the Timeline frames that start in this range are
        /// Exported; else every one before the last Clip ends.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        range: Option<TimeRange>,
    },
    /// Cancels an Export in progress: it stops and finishes as cancelled,
    /// leaving whatever was at its path and no history entry.
    CancelExport {
        project: ProjectId,
        export: ExportId,
    },
    /// The project's Export history, oldest first.
    ListExports {
        project: ProjectId,
    },

    // Playback commands: they play a Take, an Asset or the Timeline off the
    // project, and bump no revision.
    /// Plays a Take, an Asset or the Timeline on a new stream. Frames follow
    /// as `playback_position` events, ending with `playback_stopped`. It bumps
    /// no revision. The sound of a Take is its first Output Node that is
    /// audio, or else that of its video. A `playback_sound` event says whether
    /// what has sound is heard: a headless engine is always silent.
    StartPlayback {
        project: ProjectId,
        source: PlaybackSource,
        start: Rational,
        /// Given, only the stretch of the source in this range is played.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        range: Option<TimeRange>,
        /// Given, playback starts over at the window's start when it ends.
        #[serde(default, rename = "loop")]
        looping: bool,
        /// Given, playback starts paused at `start`.
        #[serde(default)]
        paused: bool,
    },
    /// Pauses playback on `stream`, returning where it paused.
    PausePlayback {
        project: ProjectId,
        stream: FrameStreamId,
    },
    /// Resumes playback on `stream`.
    ResumePlayback {
        project: ProjectId,
        stream: FrameStreamId,
    },
    /// Seeks playback on `stream` to `time`. That is silent while it is paused.
    SeekPlayback {
        project: ProjectId,
        stream: FrameStreamId,
        time: Rational,
    },
    /// Has playback on `stream` start over at its end from now on, or stop
    /// there. It goes on from where it is.
    SetPlaybackLoop {
        project: ProjectId,
        stream: FrameStreamId,
        #[serde(rename = "loop")]
        looping: bool,
    },
    /// Stops playback on `stream`.
    StopPlayback {
        project: ProjectId,
        stream: FrameStreamId,
    },
    /// Listens to every playback at `volume`, from 0 to 100, from now on. It
    /// is for this engine until it ends, no part of any project, and changes
    /// neither an Export nor the levels that are told.
    SetListeningVolume {
        volume: ListeningVolume,
    },

    // Frame subscription commands: they stream encoded preview Frames of a
    // stream as binary messages on the connection, and bump no revision.
    /// Subscribes this connection to encoded preview Frames of `stream`. Each
    /// newly encoded Frame follows as a binary message until unsubscribed. It
    /// bumps no revision.
    SubscribeFrames {
        stream: FrameStreamId,
        /// Given, encoded Frames are scaled down to fit within this size.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_size: Option<Format>,
        /// JPEG quality, from 1 to 100.
        #[schemars(range(min = 1, max = 100))]
        #[serde(default = "default_jpeg_quality")]
        quality: u8,
    },
    /// Stops sending encoded preview Frames of `stream` on this connection.
    /// It bumps no revision.
    UnsubscribeFrames {
        stream: FrameStreamId,
    },

    /// Asks what the sound of an audio or video Asset looks like over `range`,
    /// in so many `points`, at most 10,000. The reply is a `waveform`, or
    /// `waveform_pending` if nobody has looked at that sound yet: then a
    /// `waveform_ready` event comes, which on a connection may be ahead of the
    /// reply. It is remembered by the sound, for every project. An
    /// `asset_is_silent` or a `sound_unreadable` error says why there is none.
    GetWaveform {
        project: ProjectId,
        asset: AssetId,
        range: TimeRange,
        points: u32,
    },
    /// Asks where the bytes of an Asset are on the engine's machine, for who
    /// draws or plays them there. The reply is `asset_located`. The file is the
    /// project's own and read only: it stays as it is, and where it is, for as
    /// long as the project is open.
    LocateAsset {
        project: ProjectId,
        asset: AssetId,
    },

    // Analysis commands: the engine looks at media on this machine and says
    // what it found. They change no project data and bump no revision.
    /// Looks for faces in the references of a Character, and starts at once.
    /// What it finds comes with `analysis_finished`. Only Endpoints on this
    /// machine are asked, whatever the project's Routing Policy says. If a
    /// Model has yet to be downloaded, this is refused with
    /// `acceptance_required`, as a Run is.
    AnalyzeReferences {
        project: ProjectId,
        character: CharacterId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        acceptance: Option<RunAcceptance>,
    },
    /// Compares the faces in a Take, or in any image or video Asset, with
    /// those in the references of one or more Characters, as they are now, and
    /// starts at once, on the same terms as `analyze_references`. How well it
    /// kept each of them comes with `analysis_finished`. Nothing is selected,
    /// rejected or run again because of it.
    ScoreDrift {
        project: ProjectId,
        source: DriftSource,
        /// Those it should show. Each face counts for one of them at most, so
        /// name all who should be there.
        characters: Vec<CharacterId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        acceptance: Option<RunAcceptance>,
    },
    /// Cancels an analysis in progress. It finishes as cancelled.
    CancelAnalysis {
        project: ProjectId,
        analysis: AnalysisId,
    },
    /// Has a Provider make a voice of its own from a Voice's references, and
    /// binds the Voice to it, as one step to undo. It is a Job outside any Run,
    /// priced, in the ledger and held to the budget like others. The clone
    /// stays in the user's account with the Provider whatever is undone, and
    /// speaks only with a Provider Key for that account.
    ///
    /// It is refused like a `run`, once, with all it needs the user to agree
    /// to. A `voice_cloning_finished` event says how it ended.
    CloneVoice {
        project: ProjectId,
        voice: VoiceId,
        /// Whose Endpoint is to clone it. Without one Routing chooses among
        /// all that can.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<ProviderId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        acceptance: Option<RunAcceptance>,
    },
    /// Stops cloning a Voice. If its Job still waits for its turn at the
    /// Provider, nothing was sent and the cloning finishes as cancelled. Later
    /// this is what `cancel_job` does. Refused with `cloning_not_running` if
    /// the Voice isn't being cloned.
    CancelCloning {
        project: ProjectId,
        voice: VoiceId,
    },
    /// Removes a clone from the user's account with its Provider, for good:
    /// undo doesn't bring it back. Whatever is bound to it no longer is. It is
    /// refused once, for the user to agree, and needs a Provider Key for the
    /// account that has the clone.
    RemoveClone {
        project: ProjectId,
        #[serde(flatten)]
        clone: ProviderVoice,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        acceptance: Option<RunAcceptance>,
    },

    // Provider Key commands: keys are per user, so these target no project
    // and bump no revision. Each change is a `provider_updated` engine event.
    /// Lists every Provider, whether its Provider Key is set and from where,
    /// what the last check of it found, and how many Jobs it runs at once. No
    /// reply ever holds a key.
    ListProviders,
    /// Keeps `key` as the user's key for `provider`, in place of any earlier
    /// one. It takes effect at once.
    SetProviderKey {
        provider: ProviderId,
        /// It is left out when the command is serialized.
        #[serde(skip_serializing)]
        key: ProviderKey,
    },
    /// Forgets the user's key for `provider`, if there is one.
    ClearProviderKey {
        provider: ProviderId,
    },
    /// Asks `provider` whether it accepts the user's key, with a call that
    /// costs nothing. It replies once the Provider has answered, or within
    /// half a minute. A key changed meanwhile is not the one that was asked
    /// about, so what the check found is then dropped.
    CheckProviderKey {
        provider: ProviderId,
    },
    /// Lists the ready-made voices `provider` offers to the current Provider
    /// Key, with each voice's name, description and whether it has a preview
    /// sample. It costs nothing and bumps no revision.
    ListProviderVoices {
        provider: ProviderId,
    },
    /// Lets `provider` run `max` Jobs of this user at once, from 1 to 64, or
    /// without it as many as the Provider allows its smallest account. It
    /// takes effect at once, but stops no Job. The others wait in the phase
    /// `waiting_for_slot`. It is remembered for this user, in every project;
    /// another engine of theirs that is running hears of it at its next start.
    SetProviderJobLimit {
        provider: ProviderId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<u32>,
    },

    // Model commands: the weights of local Models are per user and shared by
    // all projects (ADR-0023), so these target no project and bump no
    // revision. A Model is named by its Endpoint, as each build of its
    // weights is one. Each change is a `model_updated` engine event.
    /// Lists every local Model: its files with their source, size, licence
    /// and output rights, where they are at, and the disk they use.
    ListModels,
    /// Starts downloading a Model's weights, carrying on from what an earlier
    /// download left. It is refused if they don't fit on the disk, or if a
    /// licence that needs it hasn't been accepted. It replies once the
    /// download is under way; progress, and any failure, follow as engine
    /// events. For a Model already downloaded, or downloading, it changes
    /// nothing.
    DownloadModel {
        endpoint: EndpointId,
        /// The user accepts the licences in the Model's `licences_to_accept`,
        /// having been shown them. It is remembered for this user.
        #[serde(default)]
        accept_licences: bool,
    },
    /// Cancels this engine's download of a Model. What it has is kept, and the
    /// next download carries on from there. Another engine that is waiting
    /// for the same files takes over.
    CancelModelDownload {
        endpoint: EndpointId,
    },
    /// Starts comparing a Model's files with their hashes, and deletes those
    /// that don't match. It replies once that is under way; progress and what
    /// it finds follow as engine events. A Model in use is refused.
    VerifyModel {
        endpoint: EndpointId,
    },
    /// Deletes a Model's files from this machine, except those another
    /// downloaded Model needs too. A Model in use is refused.
    DeleteModel {
        endpoint: EndpointId,
    },
}

fn default_jpeg_quality() -> u8 {
    DEFAULT_JPEG_QUALITY
}

/// A successful request's result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum Reply {
    /// The project was created or opened.
    Opened {
        project: ProjectId,
        bundle: PathBuf,
        revision: Revision,
    },
    Closed {
        project: ProjectId,
    },
    OpenProjects {
        projects: Vec<OpenProject>,
    },
    /// A mutation was applied; the project is now at `revision`.
    Applied {
        revision: Revision,
    },
    /// `create_scene` was applied; the project is now at `revision`.
    SceneCreated {
        revision: Revision,
        scene: SceneId,
    },
    /// `create_shot` was applied; the project is now at `revision`.
    ShotCreated {
        revision: Revision,
        shot: ShotId,
    },
    /// `create_cue` was applied; the project is now at `revision`.
    CueCreated {
        revision: Revision,
        cue: CueId,
    },
    /// `create_character` was applied; the project is now at `revision`.
    CharacterCreated {
        revision: Revision,
        character: CharacterId,
    },
    /// `create_voice` was applied; the project is now at `revision`.
    VoiceCreated {
        revision: Revision,
        voice: VoiceId,
    },
    /// `delete_voice` was applied; the project is now at `revision`.
    VoiceDeleted {
        revision: Revision,
        /// The clones that were made of it, which the user's accounts still
        /// have.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        clones_left: Vec<VoiceClone>,
    },
    /// The Provider has deleted the clone; the project is now at `revision`.
    CloneRemoved {
        revision: Revision,
        #[serde(flatten)]
        clone: ProviderVoice,
    },
    /// `add_track` was applied; the project is now at `revision`.
    TrackAdded {
        revision: Revision,
        track: TrackId,
    },
    /// `place_clip` or `add_clip_sound` was applied; the project is now at
    /// `revision`.
    ClipPlaced {
        revision: Revision,
        clip: ClipId,
        /// The Clip with its sound, if `place_clip` placed that too.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sound: Option<ClipId>,
        /// Whether the sound was asked for, but nobody has looked yet whether
        /// the video has any. `add_clip_sound` can place it later.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        unmeasured: bool,
    },
    /// `seed_timeline` was applied; the project is now at `revision`.
    TimelineSeeded {
        revision: Revision,
        /// The Clips it placed on the video Track, in Storyboard order.
        placed: Vec<ClipId>,
        /// The Clips with the sound of those that have any, in the same order.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sounds: Vec<ClipId>,
        /// Those of `placed` that have no Clip with their sound since nobody
        /// has looked yet whether there is any. `add_clip_sound` can place it
        /// later.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unmeasured: Vec<ClipId>,
        /// The Shots it would have placed but couldn't, in Storyboard order:
        /// they have no Take, or are in `audio_only`.
        skipped: Vec<ShotId>,
        /// Those of `skipped` whose selected Take holds only audio, which
        /// can't be placed yet.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        audio_only: Vec<ShotId>,
        /// The Clips of Cues it placed, in the order of the Cues.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        cues: Vec<ClipId>,
        /// The Cues it didn't place, though no Clip does, and why, in their
        /// order.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unplaced_cues: Vec<UnplacedCue>,
    },
    /// `add_node` was applied; the project is now at `revision`.
    NodeAdded {
        revision: Revision,
        node: NodeId,
    },
    /// `import_media` was applied; the project is now at `revision`.
    AssetImported {
        revision: Revision,
        asset: AssetId,
    },
    /// Something is in a Location or a Set that wasn't, and `item` is its id.
    SetItemPlaced {
        revision: Revision,
        item: SetItemId,
    },
    /// `keep_as_asset` or `add_simple_shape` was applied, and `asset` is the one
    /// that was asked for. If the project had it `already`, nothing changed and
    /// it is still at `revision`.
    AssetKept {
        revision: Revision,
        asset: AssetId,
        already: bool,
    },
    Snapshot {
        snapshot: Snapshot,
    },
    /// A Node Graph compiled.
    Compiled {
        /// What a Run executes, with each Node's cost and warnings, and the
        /// full cost.
        dag: ExecutionDag,
        /// Which of its Nodes are cached or in flight now, and the new cost,
        /// without them.
        reuse: Reuse,
    },
    /// Every registered Node type, in id order.
    NodeTypes {
        node_types: Vec<NodeTypeDescriptor>,
    },
    /// The Endpoints that serve a Capability, in registration order.
    Endpoints {
        endpoints: Vec<EndpointDescriptor>,
        /// Those of them that are ruled out in the project asked about, each
        /// with why, by id. The others are eligible. Absent if no project was
        /// asked about.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rejected: Option<Vec<Rejection>>,
        /// Whether the weights of those that run on this machine are there.
        /// One that needs none, or runs elsewhere, isn't among them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        weights: Vec<EndpointWeights>,
    },
    /// What a Node may be pinned to.
    NodeEndpoints {
        /// The Endpoints that offer its Capability, by id: what its Job costs
        /// on each, and what stands against that.
        endpoints: Vec<EndpointChoice>,
        /// Their Models, by id, each with the Endpoint a pin to it means now.
        models: Vec<ModelChoice>,
    },
    /// A Shot's virtual camera at each moment asked for, in that order.
    CameraSamples {
        samples: Vec<CameraSample>,
    },
    /// All that there is in a Shot.
    ResolvedSet {
        set: ResolvedSet,
    },
    /// A Shot's virtual camera as Camera Moves.
    CameraMoves {
        reading: CameraReading,
    },
    /// How a Cue fits its Shots.
    CueFit {
        #[serde(flatten)]
        fit: CueFit,
    },
    /// The project's Voices.
    Voices {
        voices: Vec<SpokenVoice>,
        /// Every clone that was made of them and not removed, those of Voices
        /// deleted since included. Which account a Provider Key is for is
        /// learned in the background: a `provider_updated` engine event says
        /// that this may read otherwise by now.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        clones: Vec<CloneStanding>,
    },
    /// A Shot's or a Cue's Takes, oldest first.
    Takes {
        takes: Vec<Take>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected: Option<TakeId>,
    },
    /// Every Job in the project's ledger, oldest first.
    Jobs {
        jobs: Vec<JobRecord>,
        spend: Spend,
        /// The most the project may spend, if its Routing Policy sets a
        /// budget.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        budget: Option<Usd>,
    },
    /// The Run started; its events follow.
    RunStarted {
        run: RunId,
    },
    /// The Run will finish as cancelled; its `run_finished` follows.
    CancelRequested {
        run: RunId,
    },
    /// The Job's Provider is asked to cancel it; `job_updated` events follow.
    JobCancelRequested {
        job: JobRecordId,
    },
    /// The Job is dismissed.
    JobDismissed {
        job: JobRecordId,
    },
    /// The Export started; its events follow.
    ExportStarted {
        export: ExportId,
    },
    /// The Export will finish as cancelled; its `export_finished` follows.
    ExportCancelRequested {
        export: ExportId,
    },
    /// The Exports that succeeded, oldest first.
    Exports {
        exports: Vec<ExportRecord>,
    },
    /// The playback started on `stream`; its events follow.
    PlaybackStarted {
        stream: FrameStreamId,
    },
    /// The playback paused at `pts`, in seconds.
    PlaybackPaused {
        stream: FrameStreamId,
        pts: Rational,
    },
    /// The playback resumed.
    PlaybackResumed {
        stream: FrameStreamId,
    },
    /// The playback seeked.
    PlaybackSeeked {
        stream: FrameStreamId,
    },
    /// The playback starts over at its end, or stops there.
    PlaybackLoopSet {
        stream: FrameStreamId,
        #[serde(rename = "loop")]
        looping: bool,
    },
    /// The playback stopped.
    PlaybackStopped {
        stream: FrameStreamId,
    },
    /// Every playback is listened to at `volume`.
    ListeningVolumeSet {
        volume: ListeningVolume,
    },
    /// This connection is subscribed to encoded preview Frames of `stream`.
    FramesSubscribed {
        stream: FrameStreamId,
    },
    /// This connection is no longer subscribed to encoded preview Frames of
    /// `stream`.
    FramesUnsubscribed {
        stream: FrameStreamId,
    },
    /// What the sound looks like.
    Waveform {
        asset: AssetId,
        waveform: Waveform,
    },
    /// Nobody has looked at the sound yet. A `waveform_ready` event follows.
    WaveformPending {
        asset: AssetId,
    },
    /// The bytes of the Asset are in `file`.
    AssetLocated {
        asset: AssetId,
        file: PathBuf,
    },
    /// The analysis is under way. Its events follow.
    AnalysisStarted {
        analysis: AnalysisId,
    },
    /// The analysis will stop. An `analysis_finished` event follows.
    AnalysisCancelRequested {
        analysis: AnalysisId,
    },
    /// `voice` is being cloned at `endpoint`. A `voice_cloning_finished` event
    /// follows.
    VoiceCloningStarted {
        voice: VoiceId,
        endpoint: EndpointId,
        /// What the user should know of how the Endpoint does it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        warnings: Vec<CompileWarning>,
    },
    /// Cloning `voice` will stop, or its Provider is asked to. A
    /// `voice_cloning_finished` event follows.
    CloningCancelRequested {
        voice: VoiceId,
    },
    /// Every Provider: those that take a key, then the others.
    Providers {
        providers: Vec<ProviderStatus>,
    },
    /// The ready-made voices `provider` offers to the current Provider Key.
    ProviderVoices {
        provider: ProviderId,
        voices: Vec<ReadyMadeVoice>,
    },
    /// A Provider's key was set, cleared or checked, or its Job limit changed.
    /// This is how it stands now.
    ProviderUpdated {
        status: ProviderStatus,
    },
    /// Every local Model, in the catalog's order.
    Models {
        models: Vec<ModelStatus>,
    },
    /// A Model's download or verification is under way, or it was deleted.
    /// This is how it stands now.
    ModelUpdated {
        status: ModelStatus,
    },
    /// The download will stop, unless it is just done. A `model_updated`
    /// engine event follows either way.
    ModelDownloadCancelRequested {
        endpoint: EndpointId,
    },
}

/// One Node's new editor metadata, in `set_node_editor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NodeEditorUpdate {
    pub node: NodeId,
    pub editor: NodeEditor,
}

/// One entry of `list_open_projects`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OpenProject {
    pub project: ProjectId,
    pub name: String,
    pub bundle: PathBuf,
}

/// A project at one revision. Clients fetch it, then apply `changed` events,
/// and fetch it again if they see a gap in revisions (ADR-0008).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Snapshot {
    pub revision: Revision,
    pub project: Project,
    /// How each Cue fits its Shots on the Timeline, in the order of the Cues.
    /// It follows from the project, and isn't stored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cue_fits: Vec<FitOfCue>,
}

/// A notification to subscribers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// A mutation was applied and the project is now at `revision`.
    Changed {
        project: ProjectId,
        revision: Revision,
        what: Mutation,
    },
    /// A Shot's or a Cue's selected Take changed, by a command, an undo or redo, or a
    /// Run's new Take. It follows the `changed` event of the same change.
    TakeSelected {
        project: ProjectId,
        #[serde(flatten)]
        owner: Owner,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        take: Option<TakeId>,
    },
    /// A Run of a Shot or a Cue started. What it costs if nothing is cached.
    RunStarted {
        project: ProjectId,
        run: RunId,
        #[serde(flatten)]
        owner: Owner,
        est_cost_usd: f32,
    },
    /// The Job of a Node went to another Endpoint than the one compiled for
    /// it, `fallback` says why, and what it is estimated to cost there. Its
    /// Provider has taken it, so every Run waiting for the Node hears this.
    /// Should that Endpoint fail too, another of these follows. A cached
    /// result announces none: its Take says what is behind it.
    FallbackUsed {
        project: ProjectId,
        run: RunId,
        node: NodeId,
        fallback: Box<Fallback>,
        cost: Estimate,
    },
    /// A Node submitted a Job to `endpoint`: the one compiled, unless a
    /// `fallback_used` came just before.
    JobSubmitted {
        project: ProjectId,
        run: RunId,
        node: NodeId,
        endpoint: EndpointId,
        job: JobId,
    },
    /// The ledger's record of a Job is new or changed, and `job` is how it
    /// stands now. A Job that an earlier session left, and that belongs to no
    /// Run any more, is heard of only here.
    JobUpdated {
        project: ProjectId,
        job: Box<JobRecord>,
    },
    /// A Node is `progress` of the way through, from 0 to 1. `phase` is what
    /// its Job is doing, if its Provider has said so. Some phases come before
    /// the Job is submitted.
    NodeProgress {
        project: ProjectId,
        run: RunId,
        node: NodeId,
        progress: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        phase: Option<JobPhase>,
    },
    /// A Node is done, one way or another.
    NodeFinished {
        project: ProjectId,
        run: RunId,
        node: NodeId,
        outcome: NodeOutcome,
    },
    /// A Node previewed a Frame it made (ADR-0018). `stream` names
    /// where the engine that owns the pixels shows them; the event carries
    /// none (ADR-0011).
    Preview {
        project: ProjectId,
        run: RunId,
        node: NodeId,
        stream: FrameStreamId,
        /// When the previewed Frame starts showing, in seconds.
        pts: Rational,
    },
    /// The Run is over. A Run that completed its Output Nodes yielded
    /// `take`. A new Take, or selecting the one that already held the same
    /// result, is applied as its own change before this event.
    RunFinished {
        project: ProjectId,
        run: RunId,
        outcome: RunOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        take: Option<TakeId>,
    },
    /// An Export is `progress` of the way through, from 0 to 1.
    ExportProgress {
        project: ProjectId,
        export: ExportId,
        progress: f32,
    },
    /// An Export is over. One that succeeded is in the Export history.
    ExportFinished {
        project: ProjectId,
        export: ExportId,
        outcome: ExportOutcome,
    },
    /// Asking for the waveform of `asset` now gives it, or why there is none.
    WaveformReady { project: ProjectId, asset: AssetId },
    /// An analysis of `subject` started.
    AnalysisStarted {
        project: ProjectId,
        analysis: AnalysisId,
        #[serde(flatten)]
        subject: AnalysisSubject,
    },
    /// An analysis is `progress` of the way through, from 0 to 1. `phase` is
    /// what the Job it waits for is doing, if its Provider has said so.
    AnalysisProgress {
        project: ProjectId,
        analysis: AnalysisId,
        progress: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        phase: Option<JobPhase>,
    },
    /// An analysis is over.
    AnalysisFinished {
        project: ProjectId,
        analysis: AnalysisId,
        outcome: AnalysisOutcome,
    },
    /// Cloning a Voice is over. If it came to a clone, a `changed` event was
    /// before this.
    VoiceCloningFinished {
        project: ProjectId,
        voice: VoiceId,
        outcome: CloningOutcome,
    },
    /// A playback started on `stream`. Its position and stop events follow.
    PlaybackStarted {
        project: ProjectId,
        stream: FrameStreamId,
    },
    /// The playback on `stream` is now showing `pts`, in seconds.
    PlaybackPosition {
        project: ProjectId,
        stream: FrameStreamId,
        pts: Rational,
        /// The highest level of each channel since the last of these events.
        /// Absent while nothing is heard.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        levels: Option<SoundLevels>,
    },
    /// The playback on `stream` has sound, and from now on it is heard or it
    /// isn't.
    PlaybackSound {
        project: ProjectId,
        stream: FrameStreamId,
        sound: PlaybackSound,
    },
    /// The playback on `stream` paused at `pts`, in seconds.
    PlaybackPaused {
        project: ProjectId,
        stream: FrameStreamId,
        pts: Rational,
    },
    /// The playback on `stream` stopped for `reason`.
    PlaybackStopped {
        project: ProjectId,
        stream: FrameStreamId,
        reason: PlaybackStopReason,
        dropped_frames: u64,
    },
}

impl Event {
    /// The project the event is about.
    pub fn project(&self) -> ProjectId {
        match self {
            Event::Changed { project, .. }
            | Event::TakeSelected { project, .. }
            | Event::RunStarted { project, .. }
            | Event::FallbackUsed { project, .. }
            | Event::JobSubmitted { project, .. }
            | Event::JobUpdated { project, .. }
            | Event::NodeProgress { project, .. }
            | Event::Preview { project, .. }
            | Event::NodeFinished { project, .. }
            | Event::RunFinished { project, .. }
            | Event::ExportProgress { project, .. }
            | Event::ExportFinished { project, .. }
            | Event::WaveformReady { project, .. }
            | Event::AnalysisStarted { project, .. }
            | Event::AnalysisProgress { project, .. }
            | Event::AnalysisFinished { project, .. }
            | Event::VoiceCloningFinished { project, .. }
            | Event::PlaybackStarted { project, .. }
            | Event::PlaybackPosition { project, .. }
            | Event::PlaybackSound { project, .. }
            | Event::PlaybackPaused { project, .. }
            | Event::PlaybackStopped { project, .. } => *project,
        }
    }

    /// The revision a `changed` event brought the project to. Other events
    /// carry none.
    pub fn revision(&self) -> Option<Revision> {
        match self {
            Event::Changed { revision, .. } => Some(*revision),
            _ => None,
        }
    }
}

/// A notification about the engine itself rather than any project: to
/// connections that sent `subscribe_engine`, and in process to
/// [`Engine::subscribe_engine`](crate::Engine::subscribe_engine). Each event
/// holds the whole new state of its subject, so a client that missed one only
/// asks for the list again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum EngineEvent {
    /// A Provider's key was set, cleared or checked, its Job limit changed, or
    /// it has other prices or retires other Endpoints than was known.
    ProviderUpdated { status: ProviderStatus },
    /// A local Model's weights are being downloaded or verified, or that ended
    /// one way or another, or they were deleted. Progress comes a few times a
    /// second at most.
    ModelUpdated { status: ModelStatus },
}

/// How one Node of a Run ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum NodeOutcome {
    /// Its executor ran and produced its outputs.
    Executed,
    /// Its outputs were already in the memory cache, so it didn't run.
    MemoryHit,
    /// Its outputs were already in the per-user disk cache, so it didn't run.
    DiskHit,
    /// Its executor failed for `reason`. `failure` is what went wrong with
    /// its Job, if that is why and a kind fits.
    Failed {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failure: Option<FailureKind>,
        /// The Endpoints that failed its Job and might not have failed
        /// another, in order.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tried: Vec<FailedTry>,
        /// Those its Job could have gone to next, best first, and then those
        /// it couldn't. To let it, agree to what they need and run it again.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        missed: Vec<MissedFallback>,
    },
    /// A Node it depends on failed, so it never ran.
    Skipped,
}

/// How a Run ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum RunOutcome {
    /// Every Node executed or hit the cache.
    Succeeded,
    /// Something failed, for `reason`; the Run yielded no Take. `failure` is
    /// that of the first Node that failed.
    Failed {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failure: Option<FailureKind>,
    },
    /// The Run was cancelled; it yielded no Take.
    Cancelled,
}

/// How an Export ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ExportOutcome {
    /// The file is complete at its path.
    Succeeded {
        /// Whether its sound went over full scale somewhere, where it is cut
        /// off.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        over_full_scale: bool,
    },
    /// It could not be written, for `reason`.
    Failed { reason: String },
    /// It was cancelled; nothing was written.
    Cancelled,
}

/// The project mutation behind a `changed` event, named as its command's method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mutation {
    SetScript,
    SetRoutingPolicy,
    CreateScene,
    RenameScene,
    ReorderScene,
    DeleteScene,
    CreateShot,
    RenameShot,
    MoveShot,
    DeleteShot,
    CreateCue,
    RenameCue,
    ReorderCue,
    DeleteCue,
    SetAnchoredShots,
    SetCamera,
    ApplyCameraMoves,
    PlaceSetPiece,
    PlaceSimpleShape,
    UpdateSetPiece,
    UpdateSetPieceInShot,
    PlaceLight,
    UpdateLight,
    UpdateLightInShot,
    SetEnvironment,
    HideEnvironment,
    ShowEnvironment,
    RemoveSetItem,
    HideSetItem,
    ShowSetItem,
    CreateCharacter,
    RenameCharacter,
    DeleteCharacter,
    SetCharacterReferences,
    SetCharacterVoice,
    CreateVoice,
    RenameVoice,
    DeleteVoice,
    SetVoiceDescription,
    SetVoiceReferences,
    AddVoiceBinding,
    RemoveVoiceBinding,
    /// A Provider made a clone, and its Voice is bound to it if that is still
    /// wanted. Undo takes back only the binding.
    AddClone,
    /// A clone may be used by now, or its Provider wants it verified first after
    /// all. Undo doesn't take it back.
    VerifyClone,
    /// A clone turned out to be gone from its account. What was bound to it
    /// still is, until the Voice is cloned again. Undo doesn't bring it back.
    LoseClone,
    /// A clone was removed from its account, and its bindings with it. Undo
    /// doesn't take it back.
    RemoveClone,
    // Node Graph mutations, each on one Shot's or Cue's.
    AddNode,
    RemoveNode,
    Connect,
    Disconnect,
    SetParam,
    SetOutputNode,
    PinEndpoint,
    SetNodeRouting,
    Reroll,
    SetNodeEditor,
    ImportMedia,
    AddSimpleShape,
    SetCorrection,
    KeepAsAsset,
    AddTrack,
    PlaceClip,
    AddClipSound,
    LinkClips,
    UnlinkClip,
    MoveClip,
    TrimClip,
    RemoveClip,
    PinClip,
    SetClipOutput,
    SetClipSound,
    SetTrackSound,
    SeedTimeline,
    /// A `select_take`, or a Run whose result is a Take its owner already
    /// has, which the engine selects. The engine's is not undoable.
    SelectTake,
    /// A Run's Take, applied by the engine rather than by a command. It
    /// is not undoable: undo reverts the client's own mutations.
    AddTake,
    /// The engine measured the sound of videos from before M5, once, after
    /// the project was opened. It is not undoable.
    MeasureSounds,
    Undo,
    Redo,
}

/// The version of the wire protocol. Within a major version every change is
/// additive (ADR-0008), so a client and an engine of the same major version
/// can talk whatever their minor versions are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProtocolVersion {
    pub major: u32,
    pub minor: u32,
}

impl ProtocolVersion {
    /// The protocol this engine speaks.
    pub const CURRENT: ProtocolVersion = ProtocolVersion { major: 1, minor: 0 };

    /// Accepts a client that speaks `client`, or refuses it with
    /// [`Error::IncompatibleProtocol`] if its major version differs.
    pub fn admit(self, client: ProtocolVersion) -> Result<(), Error> {
        if client.major == self.major {
            Ok(())
        } else {
            Err(Error::IncompatibleProtocol {
                client,
                engine: self,
            })
        }
    }
}

impl fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// What a client admitted to an engine may do (ADR-0034). M1 has only the
/// local token, whose Role is `full`; the `worker` Role comes with Pairing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Projects, Jobs and content exchange.
    Full,
}

/// The methods of one connection to a headless engine, as opposed to the
/// engine's own [`Command`]s: they set the connection up and choose which
/// events it is sent. In process there is no handshake, and
/// [`Engine::subscribe`](crate::Engine::subscribe) takes events directly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum ConnectionCommand {
    /// The first request on every connection. Anything else before it is
    /// refused with [`Error::HandshakeRequired`].
    Handshake { protocol: ProtocolVersion },
    /// Sends the project's events after the replied revision to this
    /// connection, as [`EVENT_NOTIFICATION`] notifications.
    Subscribe { project: ProjectId },
    /// Stops sending the project's events to this connection.
    Unsubscribe { project: ProjectId },
    /// Sends the engine's own events from now on to this connection, as
    /// [`ENGINE_EVENT_NOTIFICATION`] notifications.
    SubscribeEngine,
    /// Stops sending the engine's own events to this connection.
    UnsubscribeEngine,
}

impl ConnectionCommand {
    /// Every connection method's name. Any other method is a [`Command`].
    pub const METHODS: [&str; 5] = [
        "handshake",
        "subscribe",
        "unsubscribe",
        "subscribe_engine",
        "unsubscribe_engine",
    ];
}

/// A connection method's result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum ConnectionReply {
    /// The handshake succeeded: the engine's protocol and the client's Role.
    Welcome {
        protocol: ProtocolVersion,
        role: Role,
    },
    /// Every event of `project` after `revision` follows as a notification.
    Subscribed {
        project: ProjectId,
        revision: Revision,
    },
    Unsubscribed {
        project: ProjectId,
    },
    /// Every later [`EngineEvent`] follows as a notification.
    EngineSubscribed,
    EngineUnsubscribed,
}

/// The JSON-RPC method of the notifications that carry an [`Event`].
pub const EVENT_NOTIFICATION: &str = "event";

/// The JSON-RPC method of the notifications that carry an [`EngineEvent`].
pub const ENGINE_EVENT_NOTIFICATION: &str = "engine_event";

/// The JSON Schema of the whole API: every request, reply, event and error
/// under `$defs`, with the connection methods of the WebSocket transport.
pub fn json_schema() -> serde_json::Value {
    let mut generator = schemars::generate::SchemaSettings::draft2020_12().into_generator();
    generator.subschema_for::<Request>();
    generator.subschema_for::<Reply>();
    generator.subschema_for::<ConnectionCommand>();
    generator.subschema_for::<ConnectionReply>();
    generator.subschema_for::<Event>();
    generator.subschema_for::<EngineEvent>();
    generator.subschema_for::<Error>();
    serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "studio Command/Event API",
        "description": "Generated from studio-core's serde types (ADR-0008). Do not edit by hand.",
        "$defs": generator.take_definitions(true),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_a_json_rpc_method_and_params() {
        let request = Request::new(Command::SetScript {
            project: ProjectId(3),
            script: "Open on a lighthouse.".into(),
        })
        .expecting(Revision(7));

        let json = serde_json::to_value(&request).unwrap();

        assert_eq!(
            json,
            serde_json::json!({
                "expect_revision": 7,
                "method": "set_script",
                "params": { "project": 3, "script": "Open on a lighthouse." }
            })
        );
        assert_eq!(serde_json::from_value::<Request>(json).unwrap(), request);
    }

    #[test]
    fn a_command_without_params_needs_none() {
        let request: Request =
            serde_json::from_value(serde_json::json!({ "method": "list_open_projects" })).unwrap();

        assert_eq!(request, Request::new(Command::ListOpenProjects));
    }

    #[test]
    fn a_handshake_admits_any_minor_of_the_same_major_and_refuses_another_major() {
        let engine = ProtocolVersion { major: 1, minor: 2 };

        assert_eq!(engine.admit(ProtocolVersion { major: 1, minor: 0 }), Ok(()));
        assert_eq!(engine.admit(ProtocolVersion { major: 1, minor: 9 }), Ok(()));
        let refused = engine.admit(ProtocolVersion { major: 2, minor: 0 });
        assert_eq!(
            refused,
            Err(Error::IncompatibleProtocol {
                client: ProtocolVersion { major: 2, minor: 0 },
                engine,
            })
        );
        assert_eq!(
            refused.unwrap_err().to_string(),
            "incompatible protocol: the client speaks 2.0, this engine speaks 1.2"
        );
    }

    #[test]
    fn connection_methods_are_json_rpc_methods_too() {
        let handshake = ConnectionCommand::Handshake {
            protocol: ProtocolVersion { major: 1, minor: 0 },
        };

        assert_eq!(
            serde_json::to_value(&handshake).unwrap(),
            serde_json::json!({
                "method": "handshake",
                "params": { "protocol": { "major": 1, "minor": 0 } }
            })
        );
        assert_eq!(
            serde_json::to_value(ConnectionReply::Welcome {
                protocol: ProtocolVersion { major: 1, minor: 0 },
                role: Role::Full,
            })
            .unwrap(),
            serde_json::json!({
                "reply": "welcome",
                "protocol": { "major": 1, "minor": 0 },
                "role": "full"
            })
        );
    }

    #[test]
    fn connection_methods_lists_every_connection_method() {
        let project = ProjectId(1);
        let every = [
            ConnectionCommand::Handshake {
                protocol: ProtocolVersion::CURRENT,
            },
            ConnectionCommand::Subscribe { project },
            ConnectionCommand::Unsubscribe { project },
            ConnectionCommand::SubscribeEngine,
            ConnectionCommand::UnsubscribeEngine,
        ];

        let methods: Vec<_> = every
            .iter()
            .map(|command| serde_json::to_value(command).unwrap()["method"].clone())
            .collect();

        assert_eq!(methods, ConnectionCommand::METHODS);
    }
}
