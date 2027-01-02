//! Kernel: ids, rational time, project model, Node Graph, Execution DAG, Command/Event API and the core traits. Depends on no workspace crate (ADR-0001).

mod acceptance;
mod accounts;
mod analysis;
pub mod api;
mod asset;
mod blobs;
mod bounds;
mod bundle;
mod cache;
mod camera;
mod camera_fit;
mod camera_moves;
mod character;
mod character_lock;
mod cloning;
mod compile;
mod consents;
mod control;
mod control_map;
mod crop;
mod cue;
mod cue_fit;
mod date;
mod depth_range;
mod drift;
mod edit;
mod engine;
mod error;
mod events;
mod excerpt;
mod exec;
mod export;
mod faces;
mod fades;
mod fallback;
mod fitting;
mod frame_subscriptions;
mod frames;
mod graph;
mod image_to_3d;
mod in_flight;
mod job_cancel;
mod job_layer;
mod job_slots;
mod job_watch;
mod jobs;
mod keep;
mod ledger;
mod lights;
mod links;
mod live_jobs;
mod machine;
mod made_with;
mod map_frames;
mod matching;
mod media;
mod mixing;
mod model;
mod models;
mod money;
mod node_types;
mod ordered;
mod owner;
mod place;
mod playback;
mod playbacks;
mod pool;
mod poses;
mod positions;
mod preview;
mod price_watch;
mod pricing;
mod provider_keys;
mod providers;
mod references;
mod reuse;
mod routing;
mod run;
mod samples;
mod secrets;
mod seed;
mod services;
mod sets;
mod simple_shape;
mod sound_fill;
mod sound_io;
mod sounds;
mod speech;
mod storyboard;
mod take;
mod tensor;
mod time;
mod timeline;
mod voice;
mod waveforms;
mod weights;
mod words;
mod writer;

pub use acceptance::{RunAcceptance, RunNeed};
pub use accounts::{
    AccountError, AccountHash, CloneState, KeyAccount, KnownAccounts, VoiceCloner, VoiceDirectory,
};
pub use analysis::{
    AnalysisId, AnalysisOutcome, AnalysisSubject, Findings, JobAnalysis, ReferenceFindings,
};
pub use asset::{Asset, AssetId};
pub use blobs::BlobHash;
pub use camera::{
    Camera, CameraAngles, CameraKey, CameraPath, CameraProblem, CameraSample, CameraTimes, Framing,
    Millionths, Sensor,
};
pub use camera_fit::{CameraFit, CameraForm, CameraLoss, CameraWish};
pub use camera_moves::{CameraMove, CameraReading, MoveDirection, Unexpressed};
pub use character::{Character, CharacterId, CharacterProblem, CharacterReference, Crop};
pub use character_lock::{
    CharacterLimits, CharacterWish, DagCharacter, DagReference, TakeCharacter,
};
pub use cloning::{
    CloneGap, CloneRefusal, CloneStanding, CloningOutcome, JobCloning, MadeClone, VoiceClone,
};
pub use compile::{
    CAMERA_FIT_PARAM, CHARACTERS_PARAM, CacheKey, CompileError, CompileWarning, DURATION_PARAM,
    DagInput, DagNode, EDIT_RATE_PARAM, ExecutionDag, FOCAL_LENGTH_PARAM, FRAME_RATE_PARAM,
    FRAME_SIZE_PARAM, INSTRUMENTAL_PARAM, LANGUAGE_PARAM, RESOLUTION_PARAM, SUBJECT_DISTANCE_PARAM,
    VOICE_PARAM, WORDS_PARAM, compile,
};
pub use control::{
    ControlKind, ControlLimits, ControlMap, ControlWish, FittedControl, Share, Strength,
    StrengthRange,
};
pub use cue::{Cue, CueId};
pub use cue_fit::{CueFit, CueLacks, FitOfCue, UnplacedCue};
pub use date::Date;
pub use depth_range::DepthRange;
pub use drift::{CharacterDrift, Drift, DriftSource, DriftVerdict, Likeness, NotScorable};
pub use engine::Engine;
pub use error::Error;
pub use exec::{ExecCtx, ExecError, Executor, JobNode, MediaRef, SoundLengths, Value, Values};
pub use export::{
    ExportCodec, ExportControl, ExportError, ExportId, ExportPlan, ExportRecord, ExportSettings,
    Exported, PlannedClip, SessionHost,
};
pub use faces::{Face, FaceEmbedding, FaceLandmarks, Faces, FacesInFrame, SamePerson, Similarity};
pub use fades::{Fade, FadeShape, FadesInEffect};
pub use fallback::{ChangedParam, FailedTry, Fallback, MissedFallback, TakeFallback, WhyMissed};
pub use fitting::{
    Aspect, DrivingAudio, Durations, Fitted, FrameCounts, LimitUnmet, Limits, PictureLimits,
    RequestPart, ResolutionChoice, ShapeRange, SideRange, SoundWish, Wishes,
};
pub use frames::{
    DEFAULT_JPEG_QUALITY, EncodedFrame, FRAME_FORMAT_VERSION, FRAME_HEADER_LEN, FrameError,
    FrameOptions, FramePublisher, FrameRecvError, FrameSubscription, FrameSubscriptionHost,
    decode_frame_message, encode_frame_message, frame_channel,
};
pub use graph::{
    Connection, EditorPosition, Node, NodeEditor, NodeGraph, NodeId, NodePin, ParamKind,
    ParamValue, PortRef,
};
pub use image_to_3d::{
    FRONT_INPUT, KIND_PARAM, PBR_MATERIALS_PARAM, SideView, ThreeDKind, ThreeDLimits, ThreeDWish,
};
pub use job_slots::JobLimit;
pub use jobs::{
    CancelOutcome, CancelSignal, CharacterImages, FailureKind, JobFailure, JobHandle, JobId,
    JobInput, JobOutput, JobPhase, JobRequest, JobStatus, JobWorkspace, PhaseSink, SideImage,
    VoiceSource,
};
pub use ledger::{JobRecord, JobRecordId, JobState, Spend, Timestamp};
pub use lights::{
    Color, Environment, EnvironmentKind, Light, LightChange, LightKind, LightSettings,
    LightingProblem,
};
pub use machine::{ComputeDevice, DeviceNeed, DeviceTier, Machine, UnavailableTier};
pub use made_with::MadeWith;
pub use map_frames::{FramesOf, Together, Unkept};
pub use media::{
    AudioSpec, BoundingBox, ColorMeta, ColorRange, Correction, Frame, FrameRequest, FrameStream,
    ImageSpec, MediaError, MediaKind, MediaReader, MediaSink, MediaSpec, MediaWriter, MeshSpec,
    PixelFormat, PlaybackStream, SampleDepth, SampleSink, SampleStream, SoundFormat, SoundLayout,
    SplatSpec, ThreeDReader, VideoCodec, VideoEncoding, VideoSound, VideoSpec, YuvMatrix,
};
pub use mixing::{ClipSound, ClipSoundChange, Gain, Pan, TrackSound};
pub use model::{EditRate, Format, Project, ProjectId, Resolution, Revision};
pub use money::Usd;
pub use node_types::{
    CostClass, NodeRegistry, NodeTypeDescriptor, NodeTypeId, NodeVersion, ParamRange, ParamUnit,
    PortDecl, PortType,
};
pub use owner::{Owned, Owner};
pub use place::Place;
pub use playback::{
    HeardClip, ListeningVolume, PlaybackClip, PlaybackError, PlaybackObserver, PlaybackPlan,
    PlaybackSession, PlaybackSink, PlaybackSound, PlaybackSource, PlaybackStopReason,
    PlaybackTrack, SeenAndHeard, SilentReason, SoundLevel, SoundLevels,
};
pub use poses::{Keypoint, Pose, PoseTrack, PosesInFrame};
pub use positions::{Confidence, Coordinate, Point};
pub use preview::{FrameStreamId, PreviewSink};
pub use pricing::{Estimate, Extent, Price, PriceUnit, ResolutionPrice};
pub use providers::{
    Capability, EndpointDescriptor, EndpointId, KeyedProvider, ModelId, OutputRights, Provider,
    ProviderError, ProviderFuture, ProviderId, ProviderRegistry, Quote, Retirement, UsageTerms,
};
pub use references::ReferenceNote;
pub use reuse::{CachedOutputs, Reuse};
pub use routing::{
    Circumstances, EndpointChoice, KeyGap, ModelChoice, NoDownload, Reach, Rejection,
    RejectionReason, RoutingPolicy, RoutingPreset,
};
pub use run::{NodeHarness, RunId, Workers};
pub use secrets::{
    InvalidProviderKey, KeyCheck, KeyChecker, KeyMark, KeyReader, KeySource, KeyStatus,
    ProviderKey, ProviderStatus, SecretError, SecretStore,
};
pub use services::Services;
pub use sets::{
    Location, ResolvedEnvironment, ResolvedSet, ResolvedSetPiece, Set, SetHolder, SetItemId,
    SetItemKind, SetItems, SetPiece, SetPieceChange, Transform, TransformProblem,
};
pub use simple_shape::SimpleShape;
pub use speech::{
    DagVoice, DagVoiceReference, FittedVoice, ReferenceLengths, SpeechLimits, SpeechWish,
    ToldVoice, VoiceChoice, VoiceGap, VoiceRecording, VoiceSet, VoiceWish, offered_language,
    spoken_language, text_length,
};
pub use storyboard::{Scene, SceneId, Shot, ShotId, Storyboard};
pub use take::{Take, TakeId, TakeOutput};
pub use tensor::{DType, Device, HostStager, StageError, SyncToken, TensorHandle};
pub use time::{Rational, TimeRange};
pub use timeline::{
    Clip, ClipId, ClipSource, Placed, PlacedTake, Timeline, Track, TrackId, TrackKind,
};
pub use voice::{
    ProviderVoice, ReadyMadeVoice, SpokenVoice, Voice, VoiceBinding, VoiceId, VoiceMade,
    VoiceProblem, VoiceReference,
};
pub use waveforms::Waveform;
pub use weights::{
    ConsentGap, ConvertedFrom, EndpointWeights, Licence, ModelState, ModelStatus, OriginalFile,
    WeightError, WeightFailure, WeightFile, WeightFormat, WeightHash, WeightManifest,
    WeightProgress, WeightStore, WeightWatch, size_in_words,
};
pub use words::{MistimedWords, Word, WordTimings};
