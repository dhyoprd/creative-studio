//! Typed errors of the Command/Event API, each with a stable code.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::acceptance::{RunNeed, in_words};
use crate::analysis::AnalysisId;
use crate::api::ProtocolVersion;
use crate::asset::AssetId;
use crate::camera::CameraProblem;
use crate::character::{CharacterId, CharacterProblem};
use crate::cloning::CloneRefusal;
use crate::compile::{CompileError, reasons};
use crate::cue::CueId;
use crate::export::ExportId;
use crate::graph::{NodeId, PortRef};
use crate::jobs::FailureKind;
use crate::ledger::{JobRecordId, JobState, Spend};
use crate::lights::LightingProblem;
use crate::model::{ProjectId, Revision};
use crate::money::Usd;
use crate::node_types::PortType;
use crate::owner::Owner;
use crate::preview::FrameStreamId;
use crate::pricing::Estimate;
use crate::providers::{Capability, EndpointId, ProviderId};
use crate::routing::Rejection;
use crate::run::RunId;
use crate::sets::{SetItemId, SetItemKind, TransformProblem};
use crate::storyboard::{SceneId, ShotId};
use crate::take::TakeId;
use crate::timeline::{ClipId, TrackId};
use crate::voice::{ProviderVoice, VoiceId, VoiceProblem};
use crate::weights::{Licence, WeightFailure};

/// Every way a request can fail. The variant name (the `error` tag on the
/// wire) and [`Error::code`] are stable within a protocol major version:
/// clients match on them, never on the message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum Error {
    /// The request is malformed as a whole, such as an expected revision on
    /// a command that targets no project.
    #[error("invalid request: {reason}")]
    InvalidRequest { reason: String },

    /// An argument is out of range or ill-formed.
    #[error("invalid argument: {reason}")]
    InvalidArgument { reason: String },

    /// The client's protocol has another major version than the engine's
    /// (ADR-0008), so the two can't talk.
    #[error("incompatible protocol: the client speaks {client}, this engine speaks {engine}")]
    IncompatibleProtocol {
        client: ProtocolVersion,
        engine: ProtocolVersion,
    },

    /// A connection sent a request before its handshake.
    #[error("the connection must start with a handshake")]
    HandshakeRequired,

    /// `create_project` would overwrite something already at the bundle path.
    #[error("{} already exists", path.display())]
    ProjectExists { path: PathBuf },

    /// The path is not a `.studio` bundle this engine can read.
    #[error("{} is not a .studio project: {reason}", path.display())]
    NotAProject { path: PathBuf, reason: String },

    /// The bundle was written by a newer engine (ADR-0007). It is left untouched.
    #[error(
        "{} needs a newer engine: its schema version is {project_version}, this engine reads up to {engine_version}",
        path.display()
    )]
    ProjectTooNew {
        path: PathBuf,
        project_version: u32,
        engine_version: u32,
    },

    /// Another engine process has the bundle open.
    #[error("{} is open in another engine", path.display())]
    ProjectLocked { path: PathBuf },

    /// This engine already has the bundle open, under the given handle.
    #[error("{} is already open as project {project}", path.display())]
    ProjectAlreadyOpen { path: PathBuf, project: ProjectId },

    /// No open project has this handle.
    #[error("project {project} is not open")]
    ProjectNotOpen { project: ProjectId },

    /// The request expected a revision the project has moved past (ADR-0008).
    #[error("stale revision: expected {expected}, the project is at {current}")]
    StaleRevision {
        expected: Revision,
        current: Revision,
    },

    #[error("nothing to undo")]
    NothingToUndo,

    #[error("nothing to redo")]
    NothingToRedo,

    /// The project's Storyboard has no Scene with this id.
    #[error("Scene {scene} does not exist")]
    SceneNotFound { scene: SceneId },

    /// The project's Storyboard has no Shot with this id.
    #[error("Shot {shot} does not exist")]
    ShotNotFound { shot: ShotId },

    /// The project has no Cue with this id.
    #[error("Cue {cue} does not exist")]
    CueNotFound { cue: CueId },

    /// No virtual camera can be as asked.
    #[error("the camera can't be that: {problem}")]
    CameraRefused { problem: CameraProblem },

    /// No Location and no Shot's Set holds anything with this id.
    #[error("there is no Set Item {item} in any Location or Set")]
    SetItemNotFound { item: SetItemId },

    /// What was to be hidden or changed in one Shot isn't of its Scene's
    /// Location, such as because it is the Shot's own.
    #[error(
        "Shot {shot} doesn't inherit Set Item {item}, which isn't in the Location of its Scene"
    )]
    SetItemNotInherited { shot: ShotId, item: SetItemId },

    /// What was to be changed in one Shot isn't there: the Shot hides it, such
    /// as because it has a changed copy already.
    #[error("Shot {shot} hides Set Item {item}: show it first, or change the Shot's own copy")]
    SetItemIsHidden { shot: ShotId, item: SetItemId },

    /// What was to be changed is of another kind than the command is for.
    #[error("Set Item {item} is a {kind}, and can only be changed as one")]
    SetItemIsOfAnotherKind { item: SetItemId, kind: SetItemKind },

    /// No light and no environment can be as asked.
    #[error("it can't shine so: {problem}")]
    LightingRefused { problem: LightingProblem },

    /// Nothing can stand as asked.
    #[error("it can't stand so: {problem}")]
    TransformRefused { problem: TransformProblem },

    /// The project has no Character with this id.
    #[error("Character {character} does not exist")]
    CharacterNotFound { character: CharacterId },

    /// No Character can be as asked.
    #[error("the Character can't be that: {problem}")]
    CharacterRefused { problem: CharacterProblem },

    /// The project has no Voice with this id.
    #[error("Voice {voice} does not exist")]
    VoiceNotFound { voice: VoiceId },

    /// No Voice can be as asked.
    #[error("the Voice can't be that: {problem}")]
    VoiceRefused { problem: VoiceProblem },

    /// The Voice can't be cloned, or the clone not be removed.
    #[error("that can't be done: {why}")]
    CloneRefused {
        #[serde(flatten)]
        why: CloneRefusal,
    },

    /// The project has no clone by this.
    #[error("the project has no clone {:?} with {}", clone.voice_id, clone.provider.0)]
    CloneNotFound { clone: ProviderVoice },

    /// The Node Graph has no Node with this id.
    #[error("Node {node} does not exist")]
    NodeNotFound { node: NodeId },

    /// The Node has no output of this name.
    #[error("Node {} of {owner} has no output {:?}", output.node, output.port)]
    OutputNotFound {
        #[serde(flatten)]
        owner: Owner,
        output: PortRef,
    },

    /// `keep_as_asset` was asked to keep what isn't media.
    #[error(
        "{output} of {owner} can't be kept as an Asset: it gives {makes}, and only pictures, \
         video, audio and 3D are media"
    )]
    OutputIsNotMedia {
        #[serde(flatten)]
        owner: Owner,
        output: PortRef,
        makes: PortType,
    },

    /// `keep_as_asset` was asked to keep a result that isn't there: the Node
    /// never ran as it is now, or what it made is gone.
    #[error(
        "{output} of {owner} has no result to keep as it is now: run Node {} first",
        output.node
    )]
    NoResultToKeep {
        #[serde(flatten)]
        owner: Owner,
        output: PortRef,
    },

    /// The Node Graph has no such connection.
    #[error("{from} is not connected to {to}")]
    ConnectionNotFound { from: PortRef, to: PortRef },

    /// An input takes one connection, and this one already has it.
    #[error("{input} is already fed by {from}")]
    InputAlreadyConnected { input: PortRef, from: PortRef },

    /// The Node Graph does not compile, for every listed reason.
    #[error(
        "the Node Graph of {owner} does not compile: {}",
        errors.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")
    )]
    GraphInvalid {
        #[serde(flatten)]
        owner: Owner,
        errors: Vec<CompileError>,
    },
    /// `import_media` could not read the file: it is missing, a folder, or
    /// refused. Nothing was imported.
    #[error("cannot import {}: {reason}", path.display())]
    MediaUnreadable { path: PathBuf, reason: String },

    /// `import_media` read the file, but it is not an image, video, audio or 3D
    /// file this engine decodes. Nothing was imported.
    #[error(
        "cannot import {}: it is not a supported image, video, audio or 3D file: {reason}",
        path.display()
    )]
    MediaUnsupported { path: PathBuf, reason: String },

    /// The Shot or Cue has no Take with this id.
    #[error("{owner} has no Take {take}")]
    TakeNotFound {
        #[serde(flatten)]
        owner: Owner,
        take: TakeId,
    },

    /// The project has no Run with this id in progress: it finished, or
    /// there never was one.
    #[error("Run {run} is not in progress")]
    RunNotRunning { run: RunId },

    /// The project's Job ledger has no Job with this id.
    #[error("Job {job} does not exist")]
    JobNotFound { job: JobRecordId },

    /// The Job is over, as `state` says, so there is nothing to cancel.
    #[error("Job {job} is over: {state}")]
    JobIsOver { job: JobRecordId, state: JobState },

    /// A Run, of this project or another one, is waiting for the Job.
    /// Cancelling the last such Run cancels the Job.
    #[error("Job {job} is needed by a Run in progress")]
    JobInUse { job: JobRecordId },

    /// Only an `unknown` Job can be dismissed, and this one is in `state`.
    #[error("Job {job} is not unknown but {state}, so there is nothing to dismiss")]
    JobNotUnknown { job: JobRecordId, state: JobState },

    /// The Run needs its user to agree to something first. Nothing was
    /// submitted. Send it again with a `RunAcceptance` of what they agree to.
    #[error("the Run needs your agreement: {}", in_words(*new_cost, needs))]
    AcceptanceRequired {
        /// What the Run would add to what is already paid for, whether or
        /// not that is among its `needs`.
        new_cost: Estimate,
        /// Everything it needs, including what the refused acceptance
        /// already covered.
        needs: Vec<RunNeed>,
    },

    /// The Run, or one Job of it, would pass the project's budget. Nothing
    /// was submitted. No acceptance covers it: only a higher budget does.
    #[error("{}", over_budget(*budget, spent, *new_cost))]
    OverBudget {
        budget: Usd,
        /// What the project has spent, or set aside for its Jobs.
        spent: Spend,
        /// What the Run or the Job would add to that.
        new_cost: Estimate,
    },

    /// The project has no Export with this id in progress: it finished, is
    /// past the point of being cancelled, or there never was one.
    #[error("Export {export} is not in progress")]
    ExportNotRunning { export: ExportId },

    /// The project has no playback session on this stream: it stopped, or
    /// there never was one.
    #[error("the playback session is not running")]
    PlaybackNotRunning { stream: FrameStreamId },

    /// The playback failed, for `reason`.
    #[error("{reason}")]
    PlaybackFailed { reason: String },

    /// The engine could not start a frame subscription, for `reason`.
    #[error("{reason}")]
    FrameSubscriptionFailed { reason: String },

    /// The Timeline has no Track with this id.
    #[error("Track {track} does not exist")]
    TrackNotFound { track: TrackId },

    /// The Timeline has no Clip with this id.
    #[error("Clip {clip} does not exist")]
    ClipNotFound { clip: ClipId },

    /// Clips on one Track can't overlap, and `clip` is already showing then.
    #[error("it would overlap Clip {clip} on the same Track")]
    ClipOverlap { clip: ClipId },

    /// The Shot can't be deleted while a Clip places it.
    #[error("Clip {clip} uses Shot {shot}")]
    ShotInUse { shot: ShotId, clip: ClipId },

    /// The Cue can't be deleted while a Clip places it.
    #[error("Clip {clip} uses Cue {cue}")]
    CueInUse { cue: CueId, clip: ClipId },

    /// The Clip's Shot or Cue has no Take yet, so an Export can't show it or
    /// let it be heard, nor has it a sound to place.
    #[error("Clip {clip} has no media: what it places has no Take")]
    ClipHasNoMedia { clip: ClipId },

    /// The project has no Asset with this id.
    #[error("Asset {asset} does not exist")]
    AssetNotFound { asset: AssetId },

    /// The Asset has no sound.
    #[error("Asset {asset} has no sound")]
    AssetIsSilent { asset: AssetId },

    /// The Asset has sound that can't be read, for this reason.
    #[error("the sound of Asset {asset} can't be read: {reason}")]
    SoundUnreadable { asset: AssetId, reason: String },

    /// The Asset is audio, which has no picture, where one is needed: on a
    /// video Track, for one.
    #[error("Asset {asset} is audio, which has no picture to place on the Timeline")]
    AssetIsAudio { asset: AssetId },

    /// The Asset is a mesh or a splat, which is neither seen nor heard by
    /// itself, where a picture or a sound is needed: on a Track, for one.
    #[error("Asset {asset} is 3D: it is seen in a Set, and can't be played or go on the Timeline")]
    AssetIsThreeD { asset: AssetId },

    /// The Asset is no mesh or splat, where one is needed: in a Set, for one.
    #[error("Asset {asset} isn't 3D: only a mesh or a splat can stand in a Set")]
    AssetIsNotThreeD { asset: AssetId },

    /// The Asset is no picture of all directions, which an environment needs.
    #[error("Asset {asset} can't be an environment: it isn't a picture twice as wide as high")]
    AssetIsNotAnEnvironment { asset: AssetId },

    /// The Take's media is all audio, which has no picture, where one is
    /// needed: on a video Track, for one.
    #[error(
        "Take {take} of {owner} holds only audio, which has no picture to place on the Timeline"
    )]
    TakeIsAudioOnly {
        #[serde(flatten)]
        owner: Owner,
        take: TakeId,
    },

    /// The Take has no sound, where one is needed: on an audio Track, for one.
    #[error("Take {take} of {owner} has no sound to place on the Timeline")]
    TakeIsSilent {
        #[serde(flatten)]
        owner: Owner,
        take: TakeId,
    },

    /// The Node made no audio for the Take, where that was asked for.
    #[error("Node {node} of {owner} made no audio for Take {take}")]
    OutputIsSilent {
        #[serde(flatten)]
        owner: Owner,
        take: TakeId,
        node: NodeId,
    },

    /// The fades of the Clip are longer than it together, or one of them
    /// overlaps a crossfade.
    #[error("the fades of Clip {clip} overlap, or are longer than it")]
    FadesTooLong { clip: ClipId },

    /// No Clip ends where the Clip starts, and it was to be crossfaded with that.
    #[error("no Clip ends where Clip {clip} starts, to crossfade it with")]
    NothingToCrossfade { clip: ClipId },

    /// The Clip is linked with another, and was to be linked or given a sound.
    #[error("Clip {clip} is linked already")]
    ClipIsLinked { clip: ClipId },

    /// The Clip is linked with none.
    #[error("Clip {clip} isn't linked")]
    ClipIsNotLinked { clip: ClipId },

    /// What was asked of a Clip can't be done to the one linked with it, so it is
    /// done to neither.
    #[error("Clip {clip}, which is linked with it, can't follow: {reason}")]
    LinkedClipStays { clip: ClipId, reason: String },

    /// The Clip's sound was to be placed, and this Clip lets it be heard over
    /// the same time.
    #[error("Clip {clip} plays that sound already")]
    SoundIsPlaced { clip: ClipId },

    /// The Clip's sound was to be placed or Exported, and its video is from
    /// before M5 and hasn't been measured since.
    #[error("it isn't known yet whether Clip {clip} has sound: try again in a moment")]
    SoundUnmeasured { clip: ClipId },

    /// The Track holds sound, and pictures were to go on it.
    #[error("Track {track} holds sound, not pictures")]
    TrackIsAudio { track: TrackId },

    /// The Track holds pictures, and sound was to go on it.
    #[error("Track {track} holds pictures, not sound")]
    TrackIsVideo { track: TrackId },

    /// No Provider with this id takes a Provider Key.
    #[error("no Provider {} takes a Provider Key", provider.0)]
    ProviderTakesNoKey { provider: ProviderId },

    /// The engine reads this Provider's key from an environment variable,
    /// which wins over a stored one. Nothing was changed.
    #[error(
        "the engine's environment variable {variable} holds the Provider Key of {} and wins over \
         a stored one; unset it and restart the engine to manage the key here",
        provider.0
    )]
    ProviderKeyOverridden {
        provider: ProviderId,
        variable: String,
    },

    /// The store that keeps Provider Keys can't be used; `reason` says what
    /// to do about it. Nothing was changed.
    #[error("{reason}")]
    SecretStoreUnavailable { reason: String },

    /// There is no Provider Key to check.
    #[error("no Provider Key is set for {}, so there is nothing to check", provider.0)]
    ProviderKeyMissing { provider: ProviderId },

    /// The Provider's ready-made voices could not be listed.
    #[error("couldn't list ready-made voices of {}: {reason}", provider.0)]
    VoicesUnavailable {
        provider: ProviderId,
        /// What kind of failure stopped the Provider from answering, if known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<FailureKind>,
        reason: String,
    },

    /// The catalog has no local Endpoint with this id.
    #[error("there is no local Model {endpoint}")]
    ModelNotFound { endpoint: EndpointId },

    /// The Model's weights come under licences that the user must accept
    /// first. Nothing was downloaded.
    #[error(
        "{endpoint} can be downloaded once you accept its licence: {}",
        licences
            .iter()
            .map(|licence| format!("{} ({})", licence.name, licence.url))
            .collect::<Vec<_>>()
            .join(", ")
    )]
    LicenceNotAccepted {
        endpoint: EndpointId,
        licences: Vec<Licence>,
    },

    /// The Model's weights, or some of them, aren't on this machine.
    #[error("the weights of {endpoint} are not downloaded")]
    ModelNotDownloaded { endpoint: EndpointId },

    /// Something on this machine, such as a Job, is using the Model's files.
    /// Nothing was changed.
    #[error("{endpoint} is in use; try again when it is not")]
    ModelInUse { endpoint: EndpointId },

    /// The Model is being downloaded or verified. Nothing was changed.
    #[error("{endpoint} is being downloaded or verified")]
    ModelBusy { endpoint: EndpointId },

    /// This engine isn't downloading the Model: it is done, or never began.
    #[error("{endpoint} is not being downloaded by this engine")]
    ModelDownloadNotRunning { endpoint: EndpointId },

    /// The Model's weights could not be downloaded, verified or deleted.
    #[error("{failure}")]
    WeightsFailed {
        endpoint: EndpointId,
        failure: WeightFailure,
    },

    /// No Endpoint on this machine can do what an analysis needs, and it may
    /// go nowhere else. `rejected` says why of each that offers it.
    #[error("{}", no_local_endpoint(*capability, rejected))]
    NoLocalEndpoint {
        capability: Capability,
        rejected: Vec<Rejection>,
    },

    /// The analysis is over, or there never was one with this id.
    #[error("analysis {analysis} is not running")]
    AnalysisNotRunning { analysis: AnalysisId },

    /// The Voice isn't being cloned, or no longer.
    #[error("voice {voice} is not being cloned")]
    CloningNotRunning { voice: VoiceId },

    /// Reading or writing the bundle, or a file of the user's settings, failed.
    #[error("storage error: {message}")]
    Storage { message: String },

    /// The engine broke an invariant of its own.
    #[error("internal error: {message}")]
    Internal { message: String },
}

/// Why `budget` has no room for `new_cost`, in words.
pub(crate) fn over_budget(budget: Usd, spent: &Spend, new_cost: Estimate) -> String {
    let words = |cost: Estimate| {
        let at_least = if cost.minimum { "at least " } else { "" };
        format!("{at_least}${}", cost.usd)
    };
    format!(
        "it would cost {}, and {} of the project's budget of ${budget} is already spent",
        words(new_cost),
        words(spent.total())
    )
}

fn no_local_endpoint(capability: Capability, rejected: &[Rejection]) -> String {
    let short = format!("nothing on this machine can do {capability}, which goes nowhere else");
    match rejected {
        [] => format!("{short}: no Endpoint here offers it"),
        rejected => format!("{short}: {}", reasons(rejected)),
    }
}

impl Error {
    /// The stable numeric code, used as the JSON-RPC error code. It stays
    /// outside JSON-RPC's reserved range (-32768 to -32000).
    pub fn code(&self) -> i32 {
        match self {
            Error::InvalidRequest { .. } => 1000,
            Error::InvalidArgument { .. } => 1001,
            Error::IncompatibleProtocol { .. } => 1002,
            Error::HandshakeRequired => 1003,
            Error::ProjectExists { .. } => 1100,
            Error::NotAProject { .. } => 1101,
            Error::ProjectTooNew { .. } => 1102,
            Error::ProjectLocked { .. } => 1103,
            Error::ProjectAlreadyOpen { .. } => 1104,
            Error::ProjectNotOpen { .. } => 1105,
            Error::StaleRevision { .. } => 1200,
            Error::NothingToUndo => 1201,
            Error::NothingToRedo => 1202,
            Error::Storage { .. } => 1300,
            Error::SceneNotFound { .. } => 1400,
            Error::ShotNotFound { .. } => 1401,
            Error::CameraRefused { .. } => 1402,
            Error::CharacterNotFound { .. } => 1403,
            Error::CharacterRefused { .. } => 1404,
            Error::CueNotFound { .. } => 1405,
            Error::VoiceNotFound { .. } => 1406,
            Error::VoiceRefused { .. } => 1407,
            Error::CloneRefused { .. } => 1408,
            Error::CloningNotRunning { .. } => 1410,
            Error::CloneNotFound { .. } => 1409,
            Error::SetItemNotFound { .. } => 1411,
            Error::SetItemNotInherited { .. } => 1412,
            Error::TransformRefused { .. } => 1413,
            Error::SetItemIsHidden { .. } => 1414,
            Error::SetItemIsOfAnotherKind { .. } => 1415,
            Error::LightingRefused { .. } => 1416,
            Error::NodeNotFound { .. } => 1500,
            Error::ConnectionNotFound { .. } => 1501,
            Error::InputAlreadyConnected { .. } => 1502,
            Error::GraphInvalid { .. } => 1503,
            Error::MediaUnreadable { .. } => 1600,
            Error::MediaUnsupported { .. } => 1601,
            Error::TakeNotFound { .. } => 1700,
            Error::RunNotRunning { .. } => 1800,
            Error::JobNotFound { .. } => 1801,
            Error::JobIsOver { .. } => 1802,
            Error::JobInUse { .. } => 1803,
            Error::JobNotUnknown { .. } => 1804,
            Error::AcceptanceRequired { .. } => 1805,
            Error::OverBudget { .. } => 1806,
            Error::Internal { .. } => 1900,
            Error::TrackNotFound { .. } => 2000,
            Error::ClipNotFound { .. } => 2001,
            Error::ClipOverlap { .. } => 2002,
            Error::ShotInUse { .. } => 2003,
            Error::AssetNotFound { .. } => 2004,
            Error::ClipHasNoMedia { .. } => 2005,
            Error::AssetIsAudio { .. } => 2006,
            Error::TakeIsAudioOnly { .. } => 2007,
            Error::AssetIsSilent { .. } => 2008,
            Error::SoundUnreadable { .. } => 2009,
            Error::TakeIsSilent { .. } => 2010,
            Error::TrackIsAudio { .. } => 2011,
            Error::TrackIsVideo { .. } => 2012,
            Error::OutputIsSilent { .. } => 2013,
            Error::FadesTooLong { .. } => 2014,
            Error::NothingToCrossfade { .. } => 2015,
            Error::ClipIsLinked { .. } => 2016,
            Error::ClipIsNotLinked { .. } => 2017,
            Error::LinkedClipStays { .. } => 2018,
            Error::SoundIsPlaced { .. } => 2019,
            Error::SoundUnmeasured { .. } => 2020,
            Error::CueInUse { .. } => 2021,
            Error::AssetIsThreeD { .. } => 2022,
            Error::OutputNotFound { .. } => 2023,
            Error::OutputIsNotMedia { .. } => 2024,
            Error::NoResultToKeep { .. } => 2025,
            Error::AssetIsNotThreeD { .. } => 2026,
            Error::AssetIsNotAnEnvironment { .. } => 2027,
            Error::ExportNotRunning { .. } => 2100,
            Error::PlaybackNotRunning { .. } => 2200,
            Error::PlaybackFailed { .. } => 2201,
            Error::FrameSubscriptionFailed { .. } => 2300,
            Error::ProviderTakesNoKey { .. } => 2400,
            Error::ProviderKeyOverridden { .. } => 2401,
            Error::SecretStoreUnavailable { .. } => 2402,
            Error::ProviderKeyMissing { .. } => 2403,
            Error::VoicesUnavailable { .. } => 2404,
            Error::ModelNotFound { .. } => 2500,
            Error::LicenceNotAccepted { .. } => 2501,
            Error::ModelNotDownloaded { .. } => 2502,
            Error::ModelInUse { .. } => 2503,
            Error::ModelBusy { .. } => 2504,
            Error::ModelDownloadNotRunning { .. } => 2505,
            Error::WeightsFailed { .. } => 2506,
            Error::NoLocalEndpoint { .. } => 2600,
            Error::AnalysisNotRunning { .. } => 2601,
        }
    }

    pub(crate) fn storage(error: impl std::fmt::Display) -> Error {
        Error::Storage {
            message: error.to_string(),
        }
    }
}

impl From<CameraProblem> for Error {
    fn from(problem: CameraProblem) -> Error {
        Error::CameraRefused { problem }
    }
}

impl From<LightingProblem> for Error {
    fn from(problem: LightingProblem) -> Error {
        Error::LightingRefused { problem }
    }
}

impl From<TransformProblem> for Error {
    fn from(problem: TransformProblem) -> Error {
        Error::TransformRefused { problem }
    }
}

impl From<CharacterProblem> for Error {
    fn from(problem: CharacterProblem) -> Error {
        Error::CharacterRefused { problem }
    }
}

impl From<VoiceProblem> for Error {
    fn from(problem: VoiceProblem) -> Error {
        Error::VoiceRefused { problem }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Codes are part of the protocol: this table changes only additively.
    #[test]
    fn codes_and_tags_are_stable() {
        let path = PathBuf::from("p.studio");
        let endpoint = EndpointId("test/weights".to_owned());
        let cases = [
            (
                Error::InvalidRequest {
                    reason: String::new(),
                },
                1000,
                "invalid_request",
            ),
            (
                Error::InvalidArgument {
                    reason: String::new(),
                },
                1001,
                "invalid_argument",
            ),
            (
                Error::IncompatibleProtocol {
                    client: ProtocolVersion { major: 2, minor: 0 },
                    engine: ProtocolVersion { major: 1, minor: 0 },
                },
                1002,
                "incompatible_protocol",
            ),
            (Error::HandshakeRequired, 1003, "handshake_required"),
            (
                Error::ProjectExists { path: path.clone() },
                1100,
                "project_exists",
            ),
            (
                Error::NotAProject {
                    path: path.clone(),
                    reason: String::new(),
                },
                1101,
                "not_a_project",
            ),
            (
                Error::ProjectTooNew {
                    path: path.clone(),
                    project_version: 2,
                    engine_version: 1,
                },
                1102,
                "project_too_new",
            ),
            (
                Error::ProjectLocked { path: path.clone() },
                1103,
                "project_locked",
            ),
            (
                Error::ProjectAlreadyOpen {
                    path: path.clone(),
                    project: ProjectId(1),
                },
                1104,
                "project_already_open",
            ),
            (
                Error::ProjectNotOpen {
                    project: ProjectId(1),
                },
                1105,
                "project_not_open",
            ),
            (
                Error::StaleRevision {
                    expected: Revision(1),
                    current: Revision(2),
                },
                1200,
                "stale_revision",
            ),
            (Error::NothingToUndo, 1201, "nothing_to_undo"),
            (Error::NothingToRedo, 1202, "nothing_to_redo"),
            (
                Error::Storage {
                    message: String::new(),
                },
                1300,
                "storage",
            ),
            (
                Error::SceneNotFound { scene: SceneId(1) },
                1400,
                "scene_not_found",
            ),
            (
                Error::ShotNotFound { shot: ShotId(1) },
                1401,
                "shot_not_found",
            ),
            (Error::CueNotFound { cue: CueId(1) }, 1405, "cue_not_found"),
            (
                Error::VoiceNotFound { voice: VoiceId(1) },
                1406,
                "voice_not_found",
            ),
            (
                Error::VoiceRefused {
                    problem: VoiceProblem::BlankName,
                },
                1407,
                "voice_refused",
            ),
            (
                Error::CloneRefused {
                    why: CloneRefusal::NoReferences,
                },
                1408,
                "clone_refused",
            ),
            (
                Error::CloneNotFound {
                    clone: ProviderVoice {
                        provider: ProviderId("test".to_owned()),
                        set: None,
                        voice_id: "clone-1".to_owned(),
                    },
                },
                1409,
                "clone_not_found",
            ),
            (
                Error::CloningNotRunning { voice: VoiceId(1) },
                1410,
                "cloning_not_running",
            ),
            (
                Error::CameraRefused {
                    problem: CameraProblem::NoKeys,
                },
                1402,
                "camera_refused",
            ),
            (
                Error::SetItemNotFound { item: SetItemId(1) },
                1411,
                "set_item_not_found",
            ),
            (
                Error::SetItemNotInherited {
                    shot: ShotId(1),
                    item: SetItemId(2),
                },
                1412,
                "set_item_not_inherited",
            ),
            (
                Error::TransformRefused {
                    problem: TransformProblem::NoScale,
                },
                1413,
                "transform_refused",
            ),
            (
                Error::SetItemIsHidden {
                    shot: ShotId(1),
                    item: SetItemId(2),
                },
                1414,
                "set_item_is_hidden",
            ),
            (
                Error::SetItemIsOfAnotherKind {
                    item: SetItemId(1),
                    kind: SetItemKind::Light,
                },
                1415,
                "set_item_is_of_another_kind",
            ),
            (
                Error::LightingRefused {
                    problem: LightingProblem::NotACone,
                },
                1416,
                "lighting_refused",
            ),
            (
                Error::CharacterNotFound {
                    character: CharacterId(1),
                },
                1403,
                "character_not_found",
            ),
            (
                Error::CharacterRefused {
                    problem: CharacterProblem::BlankName,
                },
                1404,
                "character_refused",
            ),
            (
                Error::NodeNotFound { node: NodeId(1) },
                1500,
                "node_not_found",
            ),
            (
                Error::ConnectionNotFound {
                    from: PortRef::new(NodeId(1), "text"),
                    to: PortRef::new(NodeId(2), "prompt"),
                },
                1501,
                "connection_not_found",
            ),
            (
                Error::InputAlreadyConnected {
                    input: PortRef::new(NodeId(2), "prompt"),
                    from: PortRef::new(NodeId(1), "text"),
                },
                1502,
                "input_already_connected",
            ),
            (
                Error::GraphInvalid {
                    owner: ShotId(1).into(),
                    errors: Vec::new(),
                },
                1503,
                "graph_invalid",
            ),
            (
                Error::MediaUnreadable {
                    path: path.clone(),
                    reason: String::new(),
                },
                1600,
                "media_unreadable",
            ),
            (
                Error::MediaUnsupported {
                    path,
                    reason: String::new(),
                },
                1601,
                "media_unsupported",
            ),
            (
                Error::TakeNotFound {
                    owner: ShotId(1).into(),
                    take: TakeId(2),
                },
                1700,
                "take_not_found",
            ),
            (
                Error::RunNotRunning { run: RunId(1) },
                1800,
                "run_not_running",
            ),
            (
                Error::JobNotFound {
                    job: JobRecordId(1),
                },
                1801,
                "job_not_found",
            ),
            (
                Error::JobIsOver {
                    job: JobRecordId(1),
                    state: JobState::Succeeded,
                },
                1802,
                "job_is_over",
            ),
            (
                Error::JobInUse {
                    job: JobRecordId(1),
                },
                1803,
                "job_in_use",
            ),
            (
                Error::JobNotUnknown {
                    job: JobRecordId(1),
                    state: JobState::Submitted,
                },
                1804,
                "job_not_unknown",
            ),
            (
                Error::AcceptanceRequired {
                    new_cost: Estimate::default(),
                    needs: Vec::new(),
                },
                1805,
                "acceptance_required",
            ),
            (
                Error::OverBudget {
                    budget: Usd::ZERO,
                    spent: Spend::default(),
                    new_cost: Estimate::default(),
                },
                1806,
                "over_budget",
            ),
            (
                Error::Internal {
                    message: String::new(),
                },
                1900,
                "internal",
            ),
            (
                Error::TrackNotFound { track: TrackId(1) },
                2000,
                "track_not_found",
            ),
            (
                Error::ClipNotFound { clip: ClipId(1) },
                2001,
                "clip_not_found",
            ),
            (Error::ClipOverlap { clip: ClipId(1) }, 2002, "clip_overlap"),
            (
                Error::CueInUse {
                    cue: CueId(1),
                    clip: ClipId(2),
                },
                2021,
                "cue_in_use",
            ),
            (
                Error::ShotInUse {
                    shot: ShotId(1),
                    clip: ClipId(2),
                },
                2003,
                "shot_in_use",
            ),
            (
                Error::AssetNotFound { asset: AssetId(1) },
                2004,
                "asset_not_found",
            ),
            (
                Error::ClipHasNoMedia { clip: ClipId(1) },
                2005,
                "clip_has_no_media",
            ),
            (
                Error::AssetIsAudio { asset: AssetId(1) },
                2006,
                "asset_is_audio",
            ),
            (
                Error::TakeIsAudioOnly {
                    owner: ShotId(1).into(),
                    take: TakeId(2),
                },
                2007,
                "take_is_audio_only",
            ),
            (
                Error::AssetIsSilent { asset: AssetId(1) },
                2008,
                "asset_is_silent",
            ),
            (
                Error::SoundUnreadable {
                    asset: AssetId(1),
                    reason: "it is damaged".to_owned(),
                },
                2009,
                "sound_unreadable",
            ),
            (
                Error::TakeIsSilent {
                    owner: ShotId(1).into(),
                    take: TakeId(2),
                },
                2010,
                "take_is_silent",
            ),
            (
                Error::TrackIsAudio { track: TrackId(1) },
                2011,
                "track_is_audio",
            ),
            (
                Error::TrackIsVideo { track: TrackId(1) },
                2012,
                "track_is_video",
            ),
            (
                Error::OutputIsSilent {
                    owner: ShotId(1).into(),
                    take: TakeId(2),
                    node: NodeId(3),
                },
                2013,
                "output_is_silent",
            ),
            (
                Error::FadesTooLong { clip: ClipId(1) },
                2014,
                "fades_too_long",
            ),
            (
                Error::NothingToCrossfade { clip: ClipId(1) },
                2015,
                "nothing_to_crossfade",
            ),
            (
                Error::ClipIsLinked { clip: ClipId(1) },
                2016,
                "clip_is_linked",
            ),
            (
                Error::ClipIsNotLinked { clip: ClipId(1) },
                2017,
                "clip_is_not_linked",
            ),
            (
                Error::LinkedClipStays {
                    clip: ClipId(1),
                    reason: "it would start before 0".to_owned(),
                },
                2018,
                "linked_clip_stays",
            ),
            (
                Error::SoundIsPlaced { clip: ClipId(1) },
                2019,
                "sound_is_placed",
            ),
            (
                Error::SoundUnmeasured { clip: ClipId(1) },
                2020,
                "sound_unmeasured",
            ),
            (
                Error::AssetIsThreeD { asset: AssetId(1) },
                2022,
                "asset_is_three_d",
            ),
            (
                Error::OutputNotFound {
                    owner: ShotId(1).into(),
                    output: PortRef::new(NodeId(2), "depth"),
                },
                2023,
                "output_not_found",
            ),
            (
                Error::OutputIsNotMedia {
                    owner: ShotId(1).into(),
                    output: PortRef::new(NodeId(2), "text"),
                    makes: PortType::Text,
                },
                2024,
                "output_is_not_media",
            ),
            (
                Error::NoResultToKeep {
                    owner: ShotId(1).into(),
                    output: PortRef::new(NodeId(2), "image"),
                },
                2025,
                "no_result_to_keep",
            ),
            (
                Error::AssetIsNotThreeD { asset: AssetId(1) },
                2026,
                "asset_is_not_three_d",
            ),
            (
                Error::AssetIsNotAnEnvironment { asset: AssetId(1) },
                2027,
                "asset_is_not_an_environment",
            ),
            (
                Error::ExportNotRunning {
                    export: ExportId(1),
                },
                2100,
                "export_not_running",
            ),
            (
                Error::PlaybackNotRunning {
                    stream: FrameStreamId(1),
                },
                2200,
                "playback_not_running",
            ),
            (
                Error::PlaybackFailed {
                    reason: String::new(),
                },
                2201,
                "playback_failed",
            ),
            (
                Error::FrameSubscriptionFailed {
                    reason: String::new(),
                },
                2300,
                "frame_subscription_failed",
            ),
            (
                Error::ProviderTakesNoKey {
                    provider: ProviderId("test".to_owned()),
                },
                2400,
                "provider_takes_no_key",
            ),
            (
                Error::ProviderKeyOverridden {
                    provider: ProviderId("fal".to_owned()),
                    variable: "FAL_KEY".to_owned(),
                },
                2401,
                "provider_key_overridden",
            ),
            (
                Error::SecretStoreUnavailable {
                    reason: String::new(),
                },
                2402,
                "secret_store_unavailable",
            ),
            (
                Error::ProviderKeyMissing {
                    provider: ProviderId("fal".to_owned()),
                },
                2403,
                "provider_key_missing",
            ),
            (
                Error::VoicesUnavailable {
                    provider: ProviderId("elevenlabs".to_owned()),
                    kind: Some(FailureKind::BadKey),
                    reason: String::new(),
                },
                2404,
                "voices_unavailable",
            ),
            (
                Error::ModelNotFound {
                    endpoint: endpoint.clone(),
                },
                2500,
                "model_not_found",
            ),
            (
                Error::LicenceNotAccepted {
                    endpoint: endpoint.clone(),
                    licences: Vec::new(),
                },
                2501,
                "licence_not_accepted",
            ),
            (
                Error::ModelNotDownloaded {
                    endpoint: endpoint.clone(),
                },
                2502,
                "model_not_downloaded",
            ),
            (
                Error::ModelInUse {
                    endpoint: endpoint.clone(),
                },
                2503,
                "model_in_use",
            ),
            (
                Error::ModelBusy {
                    endpoint: endpoint.clone(),
                },
                2504,
                "model_busy",
            ),
            (
                Error::ModelDownloadNotRunning {
                    endpoint: endpoint.clone(),
                },
                2505,
                "model_download_not_running",
            ),
            (
                Error::WeightsFailed {
                    endpoint,
                    failure: WeightFailure::NoSpace {
                        needed: 2,
                        available: 1,
                    },
                },
                2506,
                "weights_failed",
            ),
        ];
        for (error, code, tag) in cases {
            assert_eq!(error.code(), code, "{error:?}");
            assert_eq!(serde_json::to_value(&error).unwrap()["error"], tag);
        }
    }
}
