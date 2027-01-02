//! Playback (ADR-0018): playing a Shot's or a Cue's Take, an imported Asset or the
//! Timeline, as frames on a stream and as sound, without changing the project
//! or its revision.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::{Asset, AssetId};
use crate::blobs::{BlobHash, BlobStore};
use crate::cue::CueId;
use crate::error::Error;
use crate::fades::{Fade, FadeShape, FadesInEffect};
use crate::graph::PortRef;
use crate::media::{Frame, MediaKind, MediaSpec, SoundFormat};
use crate::mixing::{Gain, TrackSound};
use crate::model::{Format, Project};
use crate::owner::Owner;
use crate::preview::FrameStreamId;
use crate::storyboard::ShotId;
use crate::take::TakeId;
use crate::time::{Rational, TimeRange};
use crate::timeline::{Track, TrackKind};
use crate::voice::ProviderVoice;

/// What a client asked to play: a Shot's or a Cue's Take, an imported Asset,
/// a Provider's voice sample, or the Timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PlaybackSource {
    /// A Shot's Take: `take` if given, else the Shot's selected Take.
    Shot {
        shot: ShotId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        take: Option<TakeId>,
    },
    /// A Cue's Take: `take` if given, else the Cue's selected Take.
    Cue {
        cue: CueId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        take: Option<TakeId>,
    },
    /// An imported Asset on its own.
    Asset { asset: AssetId },
    /// A Provider's ready-made voice sample, played outside the project's
    /// Assets.
    VoiceSample { voice: ProviderVoice },
    /// One cached media output of a Node (such as a rendered pass in the
    /// Inspector), played without creating a Take or an Asset.
    NodeOutput {
        #[serde(flatten)]
        owner: Owner,
        output: PortRef,
    },
    /// The Timeline as it stands, Track upon Track.
    Timeline,
}

impl PlaybackSource {
    /// `owner`'s Take: `take` if given, else its selected Take.
    pub fn take_of(owner: Owner, take: Option<TakeId>) -> PlaybackSource {
        match owner {
            Owner::Shot(shot) => PlaybackSource::Shot { shot, take },
            Owner::Cue(cue) => PlaybackSource::Cue { cue, take },
        }
    }
}

/// What is seen and what is heard of a source that isn't the Timeline. There is
/// at least one of the two. This is the one rule for that, which clients use
/// too.
#[derive(Debug, Clone, Copy)]
pub struct SeenAndHeard<'a> {
    pub picture: Option<&'a Asset>,
    pub sound: Option<&'a Asset>,
}

impl<'a> SeenAndHeard<'a> {
    /// What `source` plays now, or `None` if it is the Timeline. An error says
    /// why there is nothing to play.
    pub fn of(
        project: &'a Project,
        source: &PlaybackSource,
    ) -> Result<Option<SeenAndHeard<'a>>, Error> {
        match source {
            PlaybackSource::Shot { shot, take } => Self::of_take(project, (*shot).into(), *take),
            PlaybackSource::Cue { cue, take } => Self::of_take(project, Owner::Cue(*cue), *take),
            PlaybackSource::Asset { asset } => Self::of_asset(project, *asset),
            PlaybackSource::VoiceSample { .. } | PlaybackSource::NodeOutput { .. } => {
                Err(Error::InvalidArgument {
                    reason: "this source is not project media".to_owned(),
                })
            }
            PlaybackSource::Timeline => return Ok(None),
        }
        .map(Some)
    }

    fn of_asset(project: &'a Project, id: AssetId) -> Result<SeenAndHeard<'a>, Error> {
        let asset = project.asset(id)?;
        if asset.kind().is_three_d() {
            return Err(Error::AssetIsThreeD { asset: id });
        }
        Ok(SeenAndHeard {
            picture: Some(asset).filter(|asset| asset.kind().has_picture()),
            sound: Some(asset).filter(|asset| asset.spec.sound().is_some()),
        })
    }

    /// Of `take` of `owner`, or of its selected Take without one.
    fn of_take(
        project: &'a Project,
        owner: Owner,
        take: Option<TakeId>,
    ) -> Result<SeenAndHeard<'a>, Error> {
        let invalid = |reason: String| Error::InvalidArgument { reason };
        let owned = project.owned(owner)?;
        let take = take
            .or(owned.selected_take)
            .ok_or_else(|| invalid(format!("{owner} has no Take to play")))?;
        let found = (owned.take(take)).ok_or(Error::TakeNotFound { owner, take })?;
        let picture = match project.take_picture(owner, found) {
            Err(Error::TakeIsAudioOnly { .. }) => None,
            picture => picture?,
        };
        let sound = project.take_sound(owner, found).ok().flatten();
        if picture.is_none() && sound.is_none() {
            return Err(invalid(format!(
                "{owner} Take {take} has no output to play"
            )));
        }
        Ok(SeenAndHeard { picture, sound })
    }

    /// How long it plays: for as long as the longer of the two. A still has no
    /// length of its own where there is sound.
    pub fn length(&self, project: &Project) -> Rational {
        let sound = self.sound_length();
        let is_still = |asset: &Asset| asset.kind() == MediaKind::Image;
        match self.picture {
            None => sound,
            Some(picture) if is_still(picture) && sound > Rational::ZERO => sound,
            Some(picture) => project.picture_length(picture).max(sound),
        }
    }

    fn sound_length(&self) -> Rational {
        let sound = self.sound.and_then(|asset| asset.spec.sound());
        sound.map_or(Rational::ZERO, |sound| sound.duration)
    }
}

/// One planned stretch of a source's media, with its file resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackClip {
    /// The bytes of the media, by hash.
    pub blob: BlobHash,
    /// Where those bytes are in the bundle.
    pub file: PathBuf,
    /// When the Clip starts in the source's time, in seconds.
    pub start: Rational,
    /// When the Clip stops, in seconds.
    pub end: Rational,
    /// Where in its media the Clip starts, in seconds.
    pub in_point: Rational,
}

/// One planned stretch of a source's sound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeardClip {
    /// It is heard for as long as it lasts, or until its media runs out.
    pub clip: PlaybackClip,
    /// How many of the project's samples it is heard before it starts, and after
    /// it stops, where it is crossfaded: as far as its media goes.
    pub lead: u64,
    pub tail: u64,
    pub gain: Gain,
    /// How it starts, if it is faded in.
    pub rises: Option<Fade>,
    /// How it ends, if it is faded out.
    pub falls: Option<Fade>,
}

impl HeardClip {
    /// `clip` as its media is.
    pub fn plain(clip: PlaybackClip) -> HeardClip {
        HeardClip {
            clip,
            lead: 0,
            tail: 0,
            gain: Gain::NONE,
            rises: None,
            falls: None,
        }
    }
}

/// What is heard of a Track, or of a source on its own: its Clips, all at once
/// where they overlap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackTrack {
    /// Its Clips are read in its layout. A muted Track is here too, so that it
    /// can be heard again at once.
    pub sound: TrackSound,
    pub clips: Vec<HeardClip>,
}

/// Everything a playback session needs to show a source and let it be heard:
/// its frame rate, Format, and the media to play.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackPlan {
    /// The Edit Rate, in frames per second.
    pub frame_rate: Rational,
    /// The primary Format.
    pub format: Format,
    /// The Clips to show, bottom-most first; one hidden under a higher Clip
    /// is among them.
    pub clips: Vec<PlaybackClip>,
    /// What is heard, all Tracks at once. Each has something to be heard.
    pub sounds: Vec<PlaybackTrack>,
    /// Where in the source's time playback starts, in seconds.
    pub start: Rational,
    /// The part of the source to play, or all of it if `None`.
    pub range: Option<TimeRange>,
    /// Whether to start over at the beginning of the window when it ends.
    pub looping: bool,
    /// Whether playback starts paused at `start`.
    pub paused: bool,
    /// When the source ends, in seconds.
    pub source_end: Rational,
}

impl PlaybackPlan {
    /// The part of the source's time playback plays: `range`, or all of it.
    pub fn window(&self) -> TimeRange {
        self.range.unwrap_or(TimeRange {
            start: Rational::ZERO,
            end: self.source_end,
        })
    }

    /// The Clip showing at source time `time`, as its place in
    /// [`PlaybackPlan::clips`] and the time in its media: of the Clips showing
    /// then, the one on the top-most Clip. `None` where no Clip shows.
    pub fn showing(&self, time: Rational) -> Option<(usize, Rational)> {
        let (index, clip) = self
            .clips
            .iter()
            .enumerate()
            .rev()
            .find(|(_, clip)| clip.start <= time && time < clip.end)?;
        let into = time.checked_sub(clip.start)?;
        Some((index, clip.in_point.checked_add(into)?))
    }

    /// Plans playback of `request`'s source in `project`. Refused if the
    /// source doesn't exist, has no Take or media, or if `start` or `range`
    /// doesn't fall in it.
    pub(crate) fn new(
        project: &Project,
        blobs: &BlobStore,
        request: &PlaybackRequest,
    ) -> Result<PlaybackPlan, Error> {
        let invalid = |reason: String| Error::InvalidArgument { reason };
        let rate = project.edit_rate;
        let frame_rate = Rational::new(i64::from(rate.num()), rate.den())?;
        let whole = |asset: Option<&Asset>, end: Rational| {
            let clip = asset.map(|asset| PlaybackClip {
                blob: asset.blob,
                file: blobs.path(&asset.blob),
                start: Rational::ZERO,
                end,
                in_point: Rational::ZERO,
            });
            Vec::from_iter(clip)
        };

        let (clips, sounds, source_end) = match SeenAndHeard::of(project, &request.source)? {
            Some(media) => {
                let end = media.length(project);
                // A video holds its last frame while its sound goes on.
                let picture = whole(media.picture, end);
                let sound = whole(media.sound, media.sound_length());
                let heard = sound.into_iter().map(HeardClip::plain);
                let sounds = planned(TrackSound::default(), heard.collect());
                (picture, Vec::from_iter(sounds), end)
            }
            None => {
                if project.timeline.clips().next().is_none() {
                    return Err(invalid("the Timeline has nothing to play".to_owned()));
                }
                let mut pictures = Vec::new();
                let mut source_end = Rational::ZERO;
                for track in &project.timeline.tracks {
                    let (clips, end) = planned_clips(project, blobs, track)?;
                    source_end = source_end.max(end);
                    if !track.kind.is_audio() {
                        pictures.extend(clips.into_iter().map(|heard| heard.clip));
                    }
                }
                (pictures, heard_tracks(project, blobs)?, source_end)
            }
        };
        PlaybackPlan::validate(
            frame_rate,
            project.primary_format,
            clips,
            sounds,
            source_end,
            request,
        )
    }

    /// Plans playback of a standalone audio file (such as a ready-made voice
    /// sample) that is not an Asset of any project.
    pub(crate) fn of_sample(
        project: &Project,
        file: PathBuf,
        blob: BlobHash,
        duration: Rational,
        request: &PlaybackRequest,
    ) -> Result<PlaybackPlan, Error> {
        let rate = project.edit_rate;
        let frame_rate = Rational::new(i64::from(rate.num()), rate.den())?;
        let clip = PlaybackClip {
            blob,
            file,
            start: Rational::ZERO,
            end: duration,
            in_point: Rational::ZERO,
        };
        let sounds = Vec::from_iter(planned(TrackSound::default(), vec![HeardClip::plain(clip)]));
        PlaybackPlan::validate(
            frame_rate,
            project.primary_format,
            Vec::new(),
            sounds,
            duration,
            request,
        )
    }

    /// Plans playback of a cached Node output (video or still image) without
    /// requiring it to be a Take or project Asset.
    pub(crate) fn of_node_output(
        project: &Project,
        file: PathBuf,
        blob: BlobHash,
        spec: &MediaSpec,
        request: &PlaybackRequest,
    ) -> Result<PlaybackPlan, Error> {
        let rate = project.edit_rate;
        let frame_rate = Rational::new(i64::from(rate.num()), rate.den())?;
        let duration = match spec {
            MediaSpec::Video(video) => video.duration,
            MediaSpec::Image(_) => Rational::whole(1),
            _ => {
                return Err(Error::InvalidArgument {
                    reason: "only an image or video output can be played back".to_owned(),
                });
            }
        };
        let clip = PlaybackClip {
            blob,
            file,
            start: Rational::ZERO,
            end: duration,
            in_point: Rational::ZERO,
        };
        PlaybackPlan::validate(
            frame_rate,
            project.primary_format,
            vec![clip],
            Vec::new(),
            duration,
            request,
        )
    }

    fn validate(
        frame_rate: Rational,
        format: Format,
        clips: Vec<PlaybackClip>,
        sounds: Vec<PlaybackTrack>,
        source_end: Rational,
        request: &PlaybackRequest,
    ) -> Result<PlaybackPlan, Error> {
        let invalid = |reason: String| Error::InvalidArgument { reason };
        if source_end <= Rational::ZERO {
            return Err(invalid("the source has no duration to play".to_owned()));
        }

        if request.start < Rational::ZERO {
            return Err(invalid(format!(
                "playback can't start before 0, got {}",
                request.start
            )));
        }
        match request.range {
            Some(TimeRange { start, end }) => {
                if start < Rational::ZERO || end <= start {
                    return Err(invalid(format!(
                        "a playback range must start at 0 or later and end after its start, got {start} to {end}"
                    )));
                }
                if request.start < start || request.start >= end {
                    return Err(invalid(format!(
                        "playback must start inside its range, got {} outside {start} to {end}",
                        request.start
                    )));
                }
            }
            None => {
                if request.start > source_end {
                    return Err(invalid(format!(
                        "playback can't start after the source ends at {source_end}, got {}",
                        request.start
                    )));
                }
            }
        }

        Ok(PlaybackPlan {
            frame_rate,
            format,
            clips,
            sounds,
            start: request.start,
            range: request.range,
            looping: request.looping,
            paused: request.paused,
            source_end,
        })
    }
}

/// What is heard of the Timeline of `project`, played or Exported: one for each
/// audio Track that has something to be heard.
pub(crate) fn heard_tracks(
    project: &Project,
    blobs: &BlobStore,
) -> Result<Vec<PlaybackTrack>, Error> {
    let mut heard = Vec::new();
    for track in &project.timeline.tracks {
        if let TrackKind::Audio(sound) = track.kind {
            heard.extend(planned(sound, planned_clips(project, blobs, track)?.0));
        }
    }
    Ok(heard)
}

/// The Clips of `track` that have media, each up to where that runs out and
/// with how it sounds, and when the last Clip of all ends.
fn planned_clips(
    project: &Project,
    blobs: &BlobStore,
    track: &Track,
) -> Result<(Vec<HeardClip>, Rational), Error> {
    let mut planned = Vec::new();
    let mut track_end = Rational::ZERO;
    for (index, clip) in track.clips.iter().enumerate() {
        let inexact = || Error::InvalidArgument {
            reason: format!("Clip {} end doesn't fit in exact time", clip.id),
        };
        let clip_end = clip.end().ok_or_else(inexact)?;
        track_end = track_end.max(clip_end);
        let Some(asset) = project.source_media(track.kind, &clip.source) else {
            continue;
        };
        let end = project.media_end(track.kind, clip).ok_or_else(inexact)?;
        let fades = FadesInEffect::of(&track.clips, index, end);
        // One that starts where its media is over may still be heard before.
        if end <= clip.start && fades.reach_before == 0 {
            continue;
        }
        let (rises, falls) = rise_and_fall(clip.start, clip_end, end, &fades);
        planned.push(HeardClip {
            clip: PlaybackClip {
                blob: asset.blob,
                file: blobs.path(&asset.blob),
                start: clip.start,
                end,
                in_point: clip.in_point,
            },
            lead: fades.reach_before,
            tail: match end == clip_end {
                true => fades.reach_after,
                false => 0,
            },
            gain: clip.sound.gain,
            rises,
            falls,
        });
    }
    Ok((planned, track_end))
}

/// How a Clip that is placed from `start` to `stop`, and whose media is over at
/// `end` if that is sooner, starts and how it ends.
fn rise_and_fall(
    start: Rational,
    stop: Rational,
    end: Rational,
    fades: &FadesInEffect,
) -> (Option<Fade>, Option<Fade>) {
    let [start, stop, end] = [start, stop, end].map(|at| SoundFormat::PROJECT.first_sample(at));
    let across = |cut: u64, reach| Fade::new(cut - reach, 2 * reach, FadeShape::EvenPower);
    let rises = match fades.reach_before {
        0 => Fade::new(start, fades.fade_in, FadeShape::Even),
        reach => across(start, reach),
    };
    let falls = match fades.reach_after {
        0 => Fade::new(end - fades.fade_out, fades.fade_out, FadeShape::Even),
        reach => across(stop, reach),
    };
    (rises, falls)
}

/// A Track of `clips`, unless there are none.
fn planned(sound: TrackSound, clips: Vec<HeardClip>) -> Option<PlaybackTrack> {
    (!clips.is_empty()).then_some(PlaybackTrack { sound, clips })
}

/// The engine's request to play something, as the writer plans it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlaybackRequest {
    pub source: PlaybackSource,
    pub start: Rational,
    pub range: Option<TimeRange>,
    pub looping: bool,
    pub paused: bool,
}

/// Why a playback session stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackStopReason {
    /// It reached the end of what it was playing.
    Ended,
    /// A client stopped it.
    Stopped,
    /// Its project closed.
    ProjectClosed,
    /// It failed, for `reason`.
    Failed { reason: String },
}

/// Whether the sound of a playback is heard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PlaybackSound {
    /// It plays on the system's default output, which is also the clock that
    /// the picture follows.
    Heard,
    /// Nothing is heard, and playback goes on by the system's clock.
    Silent { reason: SilentReason },
}

/// Why nothing is heard of a playback that has sound.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SilentReason {
    /// The engine is headless, and never opens an output.
    Headless,
    /// The system has no output that can play it now, for `reason`. Playback
    /// moves to one as soon as there is one.
    NoOutput { reason: String },
}

/// How loud one channel got.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SoundLevel {
    /// Its highest sample, where full scale is 1.
    pub peak: f32,
    /// Whether it went over full scale, where it is cut off when it is played.
    pub is_over: bool,
}

impl SoundLevel {
    pub fn of(peak: f32) -> SoundLevel {
        SoundLevel {
            peak,
            is_over: peak > 1.0,
        }
    }
}

/// How loud the master got.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SoundLevels {
    pub left: SoundLevel,
    pub right: SoundLevel,
}

/// How loud playback is listened to, from 0, which is silent, to 100, which
/// changes nothing. It is no part of any project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "u8", into = "u8")]
#[schemars(with = "u8")]
pub struct ListeningVolume(u8);

impl ListeningVolume {
    pub const FULL: ListeningVolume = ListeningVolume(100);
    pub const SILENT: ListeningVolume = ListeningVolume(0);

    pub fn new(percent: u8) -> Result<ListeningVolume, Error> {
        match percent {
            0..=100 => Ok(ListeningVolume(percent)),
            _ => Err(Error::InvalidArgument {
                reason: format!("a listening volume goes from 0 to 100, not {percent}"),
            }),
        }
    }

    /// What samples are multiplied by. It is the cube of the volume, so that
    /// each step sounds about as large.
    pub fn gain(self) -> f32 {
        (f32::from(self.0) / 100.0).powi(3)
    }
}

impl TryFrom<u8> for ListeningVolume {
    type Error = Error;

    fn try_from(percent: u8) -> Result<ListeningVolume, Error> {
        ListeningVolume::new(percent)
    }
}

impl From<ListeningVolume> for u8 {
    fn from(volume: ListeningVolume) -> u8 {
        volume.0
    }
}

/// Why a playback operation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlaybackError {
    /// The playback failed, for `reason`.
    #[error("{reason}")]
    Failed { reason: String },
    /// The session had already stopped.
    #[error("the playback session is not running")]
    NotRunning,
}

/// What a playback session tells the engine as it shows frames and stops.
pub trait PlaybackObserver: Send + Sync {
    /// The playback is now showing `pts`, in seconds. `levels` are the highest
    /// of each channel since this was last told, or `None` while nothing is
    /// heard. The listening volume doesn't change them.
    fn position(&self, stream: FrameStreamId, pts: Rational, levels: Option<SoundLevels>);

    /// The playback has sound, and from now on it is heard or it isn't.
    fn sound(&self, stream: FrameStreamId, sound: PlaybackSound);

    /// The playback stopped for `reason`, having dropped `dropped_frames`.
    fn stopped(&self, stream: FrameStreamId, reason: PlaybackStopReason, dropped_frames: u64);
}

/// One playback in progress. `studio-media` implements it.
pub trait PlaybackSession: Send + Sync {
    /// The stream its frames go to.
    fn stream(&self) -> FrameStreamId;

    /// Pauses playback, returning where it paused, in seconds.
    fn pause(&self) -> Result<Rational, PlaybackError>;

    /// Resumes paused playback.
    fn resume(&self) -> Result<(), PlaybackError>;

    /// Seeks to `time`, in seconds.
    fn seek(&self, time: Rational) -> Result<(), PlaybackError>;

    /// Stops playback for `reason`.
    fn stop(&self, reason: PlaybackStopReason) -> Result<(), PlaybackError>;

    /// Replaces the plan playback is following.
    fn update_plan(&self, plan: PlaybackPlan) -> Result<(), PlaybackError>;
}

/// Where playback frames go. `studio-render` implements it (ADR-0018).
pub trait PlaybackSink: Send + Sync {
    /// A new, empty stream for playback.
    fn open_playback_stream(&self) -> FrameStreamId;

    /// Shows `layer`, fitted and centered on black in `format`, at `pts` as
    /// the latest frame of `stream`. No layer shows a black frame.
    fn present_layer(
        &self,
        stream: FrameStreamId,
        format: Format,
        pts: Rational,
        layer: Option<&Frame>,
    ) -> Result<(), PlaybackError>;
}
