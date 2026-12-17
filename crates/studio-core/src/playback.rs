//! Playback (ADR-0018): playing a Shot's Take, an imported Asset or the
//! Timeline, as frames on a stream, without changing the project or its
//! revision.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::AssetId;
use crate::blobs::{BlobHash, BlobStore};
use crate::error::Error;
use crate::media::Frame;
use crate::model::{Format, Project};
use crate::preview::FrameStreamId;
use crate::storyboard::ShotId;
use crate::take::TakeId;
use crate::time::{Rational, TimeRange};
use crate::timeline::ClipSource;

/// What a client asked to play: a Shot's Take, an imported Asset or the
/// Timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PlaybackSource {
    /// A Shot's Take: `take` if given, else the Shot's selected Take.
    Shot {
        shot: ShotId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        take: Option<TakeId>,
    },
    /// An imported Asset on its own.
    Asset { asset: AssetId },
    /// The Timeline as it stands, Track upon Track.
    Timeline,
}

/// One planned stretch of a source's media, with its file resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackClip {
    /// The bytes of the media, by hash.
    pub blob: BlobHash,
    /// Where those bytes are in the bundle.
    pub file: PathBuf,
    /// When the Clip starts showing in the source's time, in seconds.
    pub start: Rational,
    /// When the Clip stops showing, in seconds.
    pub end: Rational,
    /// Where in its media the Clip starts, in seconds.
    pub in_point: Rational,
}

/// Everything a playback session needs to show a source: its frame rate,
/// Format, and the media to play.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackPlan {
    /// The Edit Rate, in frames per second.
    pub frame_rate: Rational,
    /// The primary Format.
    pub format: Format,
    /// The Clips to show, bottom-most first; one hidden under a higher Clip
    /// is among them.
    pub clips: Vec<PlaybackClip>,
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

        let (clips, source_end) = match &request.source {
            PlaybackSource::Shot { shot, take } => {
                let (shot, take) = (*shot, *take);
                let target = project
                    .storyboard
                    .shot(shot)
                    .ok_or(Error::ShotNotFound { shot })?;
                let take = take
                    .or(target.selected_take)
                    .ok_or_else(|| invalid(format!("Shot {shot} has no Take to play")))?;
                let take_record = target
                    .takes
                    .iter()
                    .find(|t| t.id == take)
                    .ok_or(Error::TakeNotFound { shot, take })?;
                let asset_id = take_record
                    .outputs
                    .first()
                    .map(|output| output.asset)
                    .ok_or_else(|| {
                        invalid(format!("Shot {shot} Take {take} has no output to play"))
                    })?;
                let asset = project
                    .assets
                    .iter()
                    .find(|a| a.id == asset_id)
                    .ok_or(Error::AssetNotFound { asset: asset_id })?;
                let source_end = project.whole_length(&ClipSource::Shot {
                    shot,
                    pinned_take: Some(take),
                });
                let clip = PlaybackClip {
                    blob: asset.blob,
                    file: blobs.path(&asset.blob),
                    start: Rational::ZERO,
                    end: source_end,
                    in_point: Rational::ZERO,
                };
                (vec![clip], source_end)
            }
            PlaybackSource::Asset { asset } => {
                let asset = *asset;
                let target = project
                    .assets
                    .iter()
                    .find(|a| a.id == asset)
                    .ok_or(Error::AssetNotFound { asset })?;
                let source_end = project.whole_length(&ClipSource::Asset { asset });
                let clip = PlaybackClip {
                    blob: target.blob,
                    file: blobs.path(&target.blob),
                    start: Rational::ZERO,
                    end: source_end,
                    in_point: Rational::ZERO,
                };
                (vec![clip], source_end)
            }
            PlaybackSource::Timeline => {
                if project.timeline.clips().next().is_none() {
                    return Err(invalid("the Timeline has nothing to play".to_owned()));
                }
                let mut clips = Vec::new();
                let mut source_end = Rational::ZERO;
                for clip in project.timeline.clips() {
                    let clip_end = clip.end().ok_or_else(|| {
                        invalid(format!("Clip {} end doesn't fit in exact time", clip.id))
                    })?;
                    if clip_end > source_end {
                        source_end = clip_end;
                    }
                    let Some(asset) = project.source_media(&clip.source) else {
                        continue;
                    };
                    let shown_end = project.shown_end(clip).ok_or_else(|| {
                        invalid(format!("Clip {} end doesn't fit in exact time", clip.id))
                    })?;
                    if shown_end <= clip.start {
                        continue;
                    }
                    clips.push(PlaybackClip {
                        blob: asset.blob,
                        file: blobs.path(&asset.blob),
                        start: clip.start,
                        end: shown_end,
                        in_point: clip.in_point,
                    });
                }
                (clips, source_end)
            }
        };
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
            format: project.primary_format,
            clips,
            start: request.start,
            range: request.range,
            looping: request.looping,
            paused: request.paused,
            source_end,
        })
    }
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
    /// The playback is now showing `pts`, in seconds.
    fn position(&self, stream: FrameStreamId, pts: Rational);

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
