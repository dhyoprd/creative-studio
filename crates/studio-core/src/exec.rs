//! Executors: what runs one Node of a Run (ADR-0006, ADR-0019). They are
//! synchronous and run on a worker pool; a Node that needs a Provider Job
//! blocks its worker on [`ExecCtx::submit_job`] while the Job runs async in
//! core's Job layer.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::blobs::BlobHash;
use crate::camera::CameraPath;
use crate::character_lock::DagReference;
use crate::compile::{DURATION_PARAM, DagNode, FRAME_SIZE_PARAM};
use crate::control::{ControlKind, ControlMap, is_short};
use crate::faces::{FaceEmbedding, Faces};
use crate::fallback::{Attempt, Fallback, WhyMissed};
use crate::fitting::{LimitUnmet, Limits, seconds};
use crate::graph::ParamValue;
use crate::job_layer::JobOrder;
use crate::jobs::{CharacterImages, FailureKind, JobId, JobPhase, JobRequest, VoiceSource};
use crate::map_frames::{Together, Unkept};
use crate::media::{
    Frame, FrameRequest, MediaKind, MediaReader, MediaSpec, SampleDepth, SampleStream, SoundFormat,
};
use crate::node_types::{PortDecl, PortType};
use crate::poses::PoseTrack;
use crate::preview::FrameStreamId;
use crate::pricing::Estimate;
use crate::providers::EndpointId;
use crate::routing::RejectionReason;
use crate::run::{NodeEnv, RunId};
use crate::sets::ResolvedSet;
use crate::sound_fill::{outlasts, outlasts_message};
use crate::speech::insists_on_words;
use crate::time::Rational;
use crate::words::WordTimings;

/// Media by reference (ADR-0015): bytes kept as a blob of the project's
/// bundle, and what a probe of them found.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct MediaRef {
    pub blob: BlobHash,
    pub spec: MediaSpec,
}

impl MediaRef {
    pub fn kind(&self) -> MediaKind {
        self.spec.kind()
    }
}

/// A whole value: what a port carries, or what an analysis found. Media flows
/// by reference. Its serde form is what the disk cache keeps, so it changes
/// only by additions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Value {
    Text(String),
    Media(MediaRef),
    /// The faces in an image or a video.
    Faces(Faces),
    /// What tells one face from others. No port carries it, and the cache
    /// never writes it to disk.
    FaceEmbedding(FaceEmbedding),
    PoseTrack(PoseTrack),
    Camera(CameraPath),
    Set(ResolvedSet),
    /// When each word is said in the sound that is put out beside it.
    Words(WordTimings),
}

impl Value {
    /// The text, if this is text.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Value::Text(text) => Some(text),
            _ => None,
        }
    }

    /// The media, if this is media.
    pub fn as_media(&self) -> Option<&MediaRef> {
        match self {
            Value::Media(media) => Some(media),
            _ => None,
        }
    }

    /// The media, if this is media.
    pub(crate) fn into_media(self) -> Option<MediaRef> {
        match self {
            Value::Media(media) => Some(media),
            _ => None,
        }
    }

    /// The Camera Path, if this is one.
    pub fn as_camera(&self) -> Option<&CameraPath> {
        match self {
            Value::Camera(camera) => Some(camera),
            _ => None,
        }
    }

    /// The resolved Set, if this is one.
    pub fn as_set(&self) -> Option<&ResolvedSet> {
        match self {
            Value::Set(set) => Some(set),
            _ => None,
        }
    }

    /// The Word Timings, if these are some.
    pub fn as_words(&self) -> Option<&WordTimings> {
        match self {
            Value::Words(words) => Some(words),
            _ => None,
        }
    }

    /// Whether this is what a port of type `ty` carries.
    pub(crate) fn fits(&self, ty: PortType) -> bool {
        let media = match self {
            Value::Text(_) => return ty == PortType::Text,
            Value::Media(media) => media,
            Value::PoseTrack(_) => return ty == PortType::PoseTrack,
            Value::Camera(_) => return ty == PortType::Camera,
            Value::Set(_) => return ty == PortType::Set,
            Value::Faces(_) => return ty == PortType::Faces,
            Value::FaceEmbedding(_) => return ty == PortType::FaceEmbedding,
            Value::Words(_) => return ty == PortType::Words,
        };
        ty.carries(match media.spec.kind() {
            MediaKind::Video => PortType::Video,
            MediaKind::Image => PortType::Image,
            MediaKind::Audio => PortType::Audio,
            MediaKind::Mesh | MediaKind::Splat => PortType::ThreeD,
        })
    }
}

/// Values by port name: a Node's inputs, or its outputs.
pub type Values = BTreeMap<String, Value>;

/// Why a Node produced no outputs.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExecError {
    /// The Run was cancelled, and the executor stopped.
    #[error("cancelled")]
    Cancelled,
    /// The Node failed for `reason`. `failure` is what went wrong with its
    /// Job, if that is why and a kind fits.
    #[error("{reason}")]
    Failed {
        reason: String,
        failure: Option<FailureKind>,
    },
}

impl ExecError {
    /// A failure for `reason`.
    pub fn failed(reason: impl Into<String>) -> ExecError {
        ExecError::Failed {
            reason: reason.into(),
            failure: None,
        }
    }

    /// What a Node that needs sound says when nothing can be heard on the
    /// `media` it is given.
    pub fn silent(media: &MediaSpec) -> ExecError {
        ExecError::failed(match media.unreadable_sound() {
            Some(note) => format!("the sound of the video it is given can't be read: {note}"),
            None => "the video it is given has no sound".to_owned(),
        })
    }
}

/// What runs Nodes of one type. Only the composition root registers
/// executors (ADR-0003, ADR-0018). An executor must give the same outputs
/// for the same key, and stop with [`ExecError::Cancelled`] once its
/// context is cancelled.
pub trait Executor: Send + Sync {
    /// Runs the Node with `inputs` on its input ports, returning a value for
    /// each of its type's output ports that isn't optional. Blocks until done.
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError>;

    /// How long, in seconds, the sound is that a Node with these `params`
    /// makes of `sounds`, for compile to know before it runs. `None` if that
    /// can't be told yet, or it makes none. An error is why it can't make any.
    fn sound_length(
        &self,
        params: &BTreeMap<String, ParamValue>,
        sounds: &SoundLengths,
    ) -> Result<Option<Rational>, String> {
        let _ = (params, sounds);
        Ok(None)
    }

    /// The text that a Node with these `params` puts out, for compile to know
    /// before it runs. `None` if that can't be told yet, or it puts out none.
    fn text(&self, params: &BTreeMap<String, ParamValue>) -> Option<String> {
        let _ = params;
        None
    }
}

/// How long the sound on each audio input that something feeds is, in
/// seconds, by port name. `None` where that isn't known yet.
pub type SoundLengths = BTreeMap<String, Option<Rational>>;

/// Whether a cancelled executor gives its Job up, for whoever has to know
/// before the executor has noticed that it is to stop.
pub(crate) type GivesUp = Box<dyn Fn() -> bool + Send>;

/// Whoever an executing Node answers to: whether it should stop, and who
/// hears about its Job.
pub(crate) trait Supervisor: Sync {
    /// Whether nobody wants the result any more, so the executor should stop.
    fn is_cancelled(&self) -> bool;

    /// Whether the Job a cancelled executor was waiting for is to be
    /// cancelled too, unless somebody else waits for it. A project that
    /// closes leaves its Jobs be.
    fn gives_up_its_job(&self) -> bool {
        self.is_cancelled()
    }

    /// Answers as `gives_up_its_job` does at the time it is asked.
    fn gives_up(&self) -> GivesUp;

    /// The Job went to another Endpoint than the one compiled, where it is
    /// estimated to cost `_cost`. Told before `submitted`.
    fn fell_back(&self, _fallback: &Fallback, _cost: Estimate) {}

    /// The project's ledger has the Job, which is submitted from here on.
    fn recorded(&self) {}

    /// The Provider of `_endpoint` accepted the Job as `_job`.
    fn submitted(&self, _job: &JobId, _endpoint: &EndpointId) {}

    /// The Job is `progress` of the way through, from 0 to 1, and in `phase`
    /// if its Provider has said so.
    fn progress(&self, _progress: f32, _phase: Option<JobPhase>) {}

    /// The executor, or its Job, previewed the Frame at `pts`, on `stream`.
    fn previewed(&self, _stream: FrameStreamId, _pts: Rational) {}
}

/// A lone caller's cancel flag, with nobody listening.
impl Supervisor for AtomicBool {
    fn is_cancelled(&self) -> bool {
        self.load(Ordering::Relaxed)
    }

    fn gives_up(&self) -> GivesUp {
        // Only its caller can say, who has no project to close.
        Box::new(|| false)
    }
}

/// What an executor gets for one Node of one Run.
pub struct ExecCtx<'a> {
    /// The Run this Node is part of.
    pub run: RunId,
    /// The Node as compiled: its resolved params, seed, routed Endpoint and
    /// key. If that Endpoint failed, this is run again with another, and with
    /// the params as fitted to that one.
    pub node: &'a DagNode,
    /// The output ports of the Node's type.
    pub(crate) outputs: &'a [PortDecl],
    /// When `Some`, only these output ports are needed by the current Run (for
    /// multi-pass Set render Nodes). When `None`, every required output is needed.
    pub(crate) wanted: Option<&'a BTreeSet<String>>,
    /// This go at running the Node, which hears how its Job ends.
    pub(crate) attempt: &'a Attempt,
    pub(crate) env: &'a NodeEnv,
    pub(crate) supervisor: &'a dyn Supervisor,
}

/// How long the sound of `media` is.
fn length_of(media: &MediaRef) -> Result<Rational, ExecError> {
    let spec = media.spec.sound();
    Ok(spec.ok_or_else(|| ExecError::silent(&media.spec))?.duration)
}

impl ExecCtx<'_> {
    /// The resolved param `name`.
    pub fn param(&self, name: &str) -> Option<&ParamValue> {
        self.node.params.get(name)
    }

    /// The media of the Asset param `name`, by reference.
    pub fn asset(&self, name: &str) -> Option<&MediaRef> {
        self.node.assets.get(name)
    }

    /// The resolved Set of the Node's Shot, as of compile, if its type reads it.
    pub fn set(&self) -> Option<&ResolvedSet> {
        self.node.set.as_ref()
    }

    /// The Characters compile resolved for the Node, in order, with the images
    /// its Endpoint is sent. A reference with a crop is cut from its original
    /// at full quality, and one without is as it is.
    pub fn characters(&self) -> Result<Vec<CharacterImages>, ExecError> {
        let image = |sent: &DagReference| match sent.crop {
            Some(crop) => self.env.cut_out(&sent.media, crop),
            None => Ok(sent.media.clone()),
        };
        let shown = self.node.characters.iter().map(|character| {
            Ok(CharacterImages {
                name: character.name.clone(),
                images: character.sent.iter().map(image).collect::<Result<_, _>>()?,
            })
        });
        shown.collect()
    }

    /// The Voice compile resolved for the Node, as its Endpoint is told it. A
    /// reference with a range is cut out as 16-bit WAV, and one without is as
    /// it is.
    pub fn voice(&self) -> Result<VoiceSource, ExecError> {
        let voice = self.node.voice.as_ref();
        let voice = voice.ok_or_else(|| ExecError::failed("the Node has no Voice"))?;
        self.env.told_voice(voice, self.supervisor)
    }

    /// The Control Maps on the Node's `inputs`, each as strong as compile
    /// resolved and scaled to the frame size it resolved. A video is cut to
    /// the length compile resolved, and one that is shorter is an error.
    pub fn controls(&self, inputs: &Values) -> Result<Vec<ControlMap>, ExecError> {
        let maps = ControlKind::ALL.into_iter().filter_map(|kind| {
            let map = inputs.get(kind.input()).and_then(Value::as_media)?;
            Some((kind, map))
        });
        let sent = maps.map(|(kind, map)| {
            let Some(ParamValue::FrameSize(size)) = self.param(FRAME_SIZE_PARAM) else {
                return Err(ExecError::failed("there is no size to scale a map to"));
            };
            let strength = match self.param(kind.strength_param()) {
                Some(ParamValue::Number(strength)) => Some(*strength),
                _ => None,
            };
            let media = match (&map.spec, self.param(DURATION_PARAM)) {
                (MediaSpec::Video(video), Some(ParamValue::Rational(clip))) => {
                    let given = video.duration;
                    if is_short(given, *clip) {
                        return Err(ExecError::failed(format!(
                            "the {kind} map is {}, and the video it is to steer is {}",
                            seconds(given),
                            seconds(*clip)
                        )));
                    }
                    self.env
                        .scaled_video_map(map, *size, *clip, self.supervisor)?
                }
                _ => self.env.scaled_map(map, *size)?,
            };
            Ok(ControlMap {
                kind,
                strength,
                media,
            })
        });
        sent.collect()
    }

    /// `sound`, an audio file's or a video's, as it is sent along with a
    /// picture of `length` seconds: as 16-bit WAV that is just as long, with
    /// silence after it. One that goes on for longer is an error, and so is a
    /// `length` the Node's Endpoint takes no sound of. Compile says the same
    /// where it knows both lengths.
    pub fn sound_to_go_with(
        &self,
        sound: &MediaRef,
        length: Rational,
    ) -> Result<MediaRef, ExecError> {
        let given = length_of(sound)?;
        if outlasts(given, length) {
            return Err(ExecError::failed(outlasts_message(given, length)));
        }
        self.hold_to_limits(|limits| limits.take_sound(length))?;
        self.env.filled_up(sound, length, self.supervisor)
    }

    /// `sound` as it is sent along with a picture that is to last for just as
    /// long. An audio file goes as it is, for the Provider to copy only if it has
    /// to, and a video's sound as by [`ExecCtx::sound_to_go_with`].
    pub fn sound_to_send(&self, sound: &MediaRef) -> Result<MediaRef, ExecError> {
        let length = length_of(sound)?;
        if let MediaSpec::Audio(_) = sound.spec {
            self.hold_to_limits(|limits| limits.take_sound(length))?;
            return Ok(sound.clone());
        }
        self.sound_to_go_with(sound, length)
    }

    /// What `take` says of the limits of the Node's Endpoint, for an input that
    /// may not have been known at compile. Nothing is submitted if that is past
    /// one. If the Endpoint stands in for another, the next one is tried.
    pub fn hold_to_limits(
        &self,
        take: impl FnOnce(&Limits) -> Result<(), LimitUnmet>,
    ) -> Result<(), ExecError> {
        let Some(endpoint) = &self.node.endpoint else {
            return Ok(());
        };
        take(&endpoint.limits).map_err(|unmet| {
            let error = ExecError::failed(format!("{}: {unmet}", endpoint.id));
            let reason = RejectionReason::LimitUnmet { unmet };
            self.attempt.bar(WhyMissed::RuledOut { reason });
            error
        })
    }

    /// Whether the executor should stop because nobody wants its result any
    /// more. Executors check it between steps. A Job the Node submitted is
    /// not theirs to stop: [`ExecCtx::submit_job`] returns once this is
    /// `true`, and the Job layer sees to the Job.
    pub fn is_cancelled(&self) -> bool {
        self.supervisor.is_cancelled()
    }

    /// Lifts a per-frame operation over `input`: its Frames are read as
    /// `request` asks, and what `map` makes of each is written as media of the
    /// input's kind, one Frame at a time. It is lossless, each Frame keeps its
    /// time, and it is ingested into the project's bundle. Stops between
    /// Frames once cancelled.
    pub fn map_frames(
        &self,
        input: &MediaRef,
        request: FrameRequest,
        map: impl FnMut(Frame) -> Result<Frame, ExecError>,
    ) -> Result<MediaRef, ExecError> {
        self.env.map_frames(input, request, map, self.supervisor)
    }

    /// Lifts a per-frame operation over several media as [`ExecCtx::map_frames`] does
    /// over one: `map` makes a Frame of each Frame of the lead and of what shows
    /// beside it at the same time, in their order. That is `None` for a video which is
    /// over by then.
    pub fn map_together(
        &self,
        read: &Together<'_>,
        map: impl FnMut(Frame, &[Option<&Frame>]) -> Result<Frame, ExecError>,
    ) -> Result<MediaRef, ExecError> {
        self.env.map_together(read, map, self.supervisor)
    }

    /// Makes a video of `frames` Frames at `rate` per second: `draw` draws each, by its
    /// number from 0 on and its time, one at a time. It is lossless. Stops between
    /// Frames once cancelled. What is made goes to [`ExecCtx::keep_outputs`].
    pub fn make_video(
        &self,
        rate: Rational,
        frames: u32,
        draw: impl FnMut(u32, Rational) -> Result<Frame, ExecError>,
    ) -> Result<Unkept, ExecError> {
        self.env.make_video(rate, frames, draw, self.supervisor)
    }

    /// Makes a lossless PNG still from `frame`, unless cancelled. What is made goes to
    /// [`ExecCtx::keep_outputs`].
    pub fn make_still(&self, frame: Frame) -> Result<Unkept, ExecError> {
        self.env.make_still(frame, self.supervisor)
    }

    /// Keeps the `.glb` in `bytes`, ingested into the project's bundle. Not once
    /// cancelled.
    pub fn make_three_d(&self, bytes: &[u8]) -> Result<MediaRef, ExecError> {
        self.env.make_three_d(bytes, self.supervisor)
    }

    /// Ingests what was `made` for each output port into the project's bundle, as the
    /// Node's outputs. None of it stays if the Node is cancelled before all of it is
    /// ready to, or if any of it is refused.
    pub fn keep_outputs(&self, made: &[(&str, Unkept)]) -> Result<Values, ExecError> {
        self.env.keep_outputs(made, self.supervisor)
    }

    /// Where the bytes of `blob` are, for an executor that reads them by itself.
    pub fn file(&self, blob: &BlobHash) -> PathBuf {
        self.env.file(blob)
    }

    /// Whether the current Run needs the output `port` to be produced.
    pub fn wants_output(&self, port: &str) -> bool {
        self.wanted.is_none_or(|wanted| wanted.contains(port))
    }

    /// The engine's media reader, for an executor that decodes images such as
    /// environment panoramas.
    pub fn media_reader(&self) -> Arc<dyn MediaReader> {
        self.env.media_reader()
    }

    /// Tells whoever watches the Run that the Node is `progress` of the way through,
    /// from 0 to 1. Each time is an event.
    pub fn progress(&self, progress: f32) {
        self.supervisor.progress(progress, None);
    }

    /// Opens the sound of `input`, an audio file or a video, as `format`
    /// says.
    pub fn open_sound(
        &self,
        input: &MediaRef,
        format: SoundFormat,
    ) -> Result<Box<dyn SampleStream>, ExecError> {
        self.env.sound_io().open(input, format)
    }

    /// Writes a sound in `format`, block by block: `fill` puts the next
    /// samples in the room it is given, interleaved, and returns how many of
    /// each channel those are, which is 0 only at the end. It is lossless,
    /// what is over full scale included, and is ingested into the project's
    /// bundle. Stops between blocks once cancelled.
    pub fn make_sound(
        &self,
        format: SoundFormat,
        fill: impl FnMut(&mut [f32]) -> Result<usize, ExecError>,
    ) -> Result<MediaRef, ExecError> {
        let exactly = SampleDepth::Float32;
        self.env
            .sound_io()
            .make(self.supervisor, format, exactly, fill)
    }

    /// Submits `request` to the Node's routed Endpoint and blocks this
    /// worker until the Job is over (ADR-0019). What the Job makes is the
    /// Node's outputs, on the output ports named in `ports`, in order, after
    /// the media that the request [passes on](JobRequest::passed_on): it is
    /// cached as that even if the engine stops before this returns and
    /// another picks the Job up. Its media comes back already ingested
    /// byte-exact into the project's bundle. If a Job is already making
    /// these outputs, this waits for that one and submits nothing. Once the
    /// Node is cancelled it returns [`ExecError::Cancelled`] at once, and the
    /// Job is cancelled at its Provider unless another Run needs it. A result
    /// that arrives anyway is still cached.
    pub fn submit_job(&self, request: JobRequest, ports: &[String]) -> Result<Values, ExecError> {
        let endpoint = self.node.endpoint.as_ref().ok_or_else(|| {
            ExecError::failed(format!(
                "Node {} has no routed Endpoint to submit a Job to",
                self.node.id
            ))
        })?;
        let port = |name: &String| {
            let declared = self.outputs.iter().find(|port| port.name == *name);
            let declared = declared.ok_or_else(|| {
                ExecError::failed(format!(
                    "the Node type {} has no output port {name:?}",
                    self.node.node_type
                ))
            })?;
            // A line may have no word in it, such as a sigh, and is still the
            // speech that was paid for.
            let insists = declared.ty == PortType::Words && insists_on_words(&self.node.params);
            Ok(PortDecl {
                optional: declared.optional && !insists,
                ..declared.clone()
            })
        };
        let order = JobOrder {
            node: self.node,
            endpoint,
            fallbacks: &self.attempt.fallbacks,
            asks: self.env.asks(),
            request,
            ports: ports.iter().map(port).collect::<Result<_, _>>()?,
            live: self.attempt.live.clone(),
        };
        let paid = self.attempt.paid;
        let result = self.env.run_job(order, paid, self.supervisor);
        self.attempt.note(result)
    }
}

/// The generic executor of a Node that asks for a Capability: it builds the
/// Capability's request from the Node's inputs and params, submits it as a
/// Job, and puts the Job's outputs on its output ports, in order.
pub struct JobNode<F> {
    request: F,
    outputs: Vec<String>,
}

impl<F> JobNode<F>
where
    F: Fn(&ExecCtx<'_>, &Values) -> Result<JobRequest, ExecError> + Send + Sync,
{
    /// A Job Node building its request with `request`, with the Job's
    /// outputs on the ports named in `outputs`.
    pub fn new(request: F, outputs: &[&str]) -> JobNode<F> {
        JobNode {
            request,
            outputs: outputs.iter().map(|&port| port.to_owned()).collect(),
        }
    }
}

impl<F> Executor for JobNode<F>
where
    F: Fn(&ExecCtx<'_>, &Values) -> Result<JobRequest, ExecError> + Send + Sync,
{
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let request = (self.request)(ctx, inputs)?;
        ctx.submit_job(request, &self.outputs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Millionths;
    use crate::media::{AudioSpec, BoundingBox, ImageSpec, SplatSpec, VideoSpec};

    /// What a Job made is known, so unlike an Asset source not yet set, it
    /// fits only the ports that take its kind.
    #[test]
    fn a_value_fits_the_ports_that_take_its_kind() {
        let still = MediaSpec::Image(ImageSpec {
            width: 2,
            height: 2,
            codec: "png".to_owned(),
        });
        let video = MediaSpec::Video(VideoSpec {
            width: 2,
            height: 2,
            codec: "ffv1".to_owned(),
            frame_rate: Rational::whole(24),
            frames: 24,
            duration: Rational::whole(1),
            sound: None,
        });
        let audio = MediaSpec::Audio(AudioSpec {
            codec: "opus".to_owned(),
            sample_rate: 48_000,
            channels: 2,
            duration: Rational::whole(1),
        });
        let splat = MediaSpec::Splat(SplatSpec {
            gaussians: 1,
            degree: 0,
            upright: Default::default(),
            bounds: BoundingBox {
                from: [Millionths::ZERO; 3],
                to: [Millionths::ZERO; 3],
            },
        });
        let media = |spec| {
            let blob = BlobHash::of(b"made");
            Value::Media(MediaRef { blob, spec })
        };
        let fitted = |value: Value| {
            let ports = [
                PortType::Text,
                PortType::Image,
                PortType::Video,
                PortType::Audio,
                PortType::Frames,
                PortType::PoseTrack,
                PortType::Camera,
                PortType::Set,
                PortType::ThreeD,
            ];
            let fits = ports.map(|port| value.fits(port));
            fits.map(u8::from)
        };

        let text = Value::Text("made".to_owned());
        assert_eq!(fitted(text), [1, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(fitted(media(still)), [0, 1, 0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(fitted(media(video)), [0, 0, 1, 0, 1, 0, 0, 0, 0]);
        assert_eq!(fitted(media(audio)), [0, 0, 0, 1, 0, 0, 0, 0, 0]);
        assert_eq!(fitted(media(splat)), [0, 0, 0, 0, 0, 0, 0, 0, 1]);
        let poses = Value::PoseTrack(PoseTrack::new(vec![]).unwrap());
        assert_eq!(fitted(poses), [0, 0, 0, 0, 0, 1, 0, 0, 0]);
        let camera = Value::Camera(CameraPath::default());
        assert_eq!(fitted(camera), [0, 0, 0, 0, 0, 0, 1, 0, 0]);
        let set = Value::Set(ResolvedSet::default());
        assert_eq!(fitted(set), [0, 0, 0, 0, 0, 0, 0, 1, 0]);
    }
}
