//! The Timeline: Tracks holding Clips in exact rational time, and the rules
//! for arranging them. Every operation either succeeds whole or changes
//! nothing.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::{Asset, AssetId};
use crate::error::Error;
use crate::media::MediaSpec;
use crate::model::Project;
use crate::storyboard::{ShotId, Storyboard};
use crate::take::TakeId;
use crate::time::Rational;

/// A Track's id within its project. Like Shot ids, never reused.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct TrackId(pub u64);

/// A Clip's id within its project. Like Shot ids, never reused.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct ClipId(pub u64);

impl fmt::Display for TrackId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl fmt::Display for ClipId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The editable arrangement of Clips on Tracks over time that becomes the
/// final output.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Timeline {
    /// Bottom to top: where Clips overlap, the later Track's shows.
    pub tracks: Vec<Track>,
}

/// The kind of media a Track holds. Audio joins with its milestone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    /// Pictures: video, and stills held for their Clip's duration.
    Video,
}

/// One lane of the Timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Track {
    pub id: TrackId,
    pub kind: TrackKind,
    /// In the order they start; no two overlap.
    pub clips: Vec<Clip>,
}

/// A placement of media on a Track. It shows its source from `in_point` to
/// `out_point`, from `start` on the Timeline for as long as that lasts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Clip {
    pub id: ClipId,
    pub source: ClipSource,
    /// When it starts on the Timeline, in seconds.
    pub start: Rational,
    /// Where in the source it starts, in seconds.
    pub in_point: Rational,
    /// Where in the source it stops, in seconds: the first time not shown.
    pub out_point: Rational,
}

/// What a Clip places.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClipSource {
    /// A Shot's Take: the pinned one, or else whichever the Shot selects.
    Shot {
        shot: ShotId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pinned_take: Option<TakeId>,
    },
    /// An imported video or image Asset.
    Asset { asset: AssetId },
}

impl Clip {
    /// When it stops on the Timeline: the first time it no longer shows.
    /// `None` if that time can't be held exactly.
    pub fn end(&self) -> Option<Rational> {
        let duration = self.out_point.checked_sub(self.in_point)?;
        self.start.checked_add(duration)
    }

    /// Refuses times that don't place a stretch of media on the Timeline.
    fn check_times(&self) -> Result<Rational, Error> {
        let refuse = |reason: String| Err(Error::InvalidArgument { reason });
        if self.start < Rational::ZERO {
            return refuse(format!("a Clip can't start before 0, got {}", self.start));
        }
        if self.in_point < Rational::ZERO {
            return refuse(format!(
                "a Clip's in point can't be before 0, got {}",
                self.in_point
            ));
        }
        if self.out_point <= self.in_point {
            return refuse(format!(
                "a Clip's out point must be after its in point, got {} to {}",
                self.in_point, self.out_point
            ));
        }
        match self.end() {
            Some(end) => Ok(end),
            None => refuse("the Clip's end doesn't fit in exact time".to_owned()),
        }
    }

    /// Refuses a source the project doesn't hold, a Take's media placed as
    /// an imported Asset, and an out point past the end of an imported
    /// video. A Shot's Takes differ in length and the selected one can
    /// change, so its Clips aren't bounded.
    pub(crate) fn check_source(
        &self,
        storyboard: &Storyboard,
        assets: &[Asset],
    ) -> Result<(), Error> {
        match self.source {
            ClipSource::Shot { shot, pinned_take } => {
                let target = storyboard.shot(shot).ok_or(Error::ShotNotFound { shot })?;
                if let Some(take) = pinned_take
                    && target.take(take).is_none()
                {
                    return Err(Error::TakeNotFound { shot, take });
                }
            }
            ClipSource::Asset { asset } => {
                let target = assets
                    .iter()
                    .find(|a| a.id == asset)
                    .ok_or(Error::AssetNotFound { asset })?;
                // Placed this way it would neither follow its Shot's
                // selected Take nor stop the Shot being deleted.
                let generated = storyboard
                    .shots()
                    .flat_map(|shot| &shot.takes)
                    .flat_map(|take| &take.outputs)
                    .any(|output| output.asset == asset);
                if generated {
                    return Err(Error::InvalidArgument {
                        reason: format!("Asset {asset} is a Take's media: place its Shot instead"),
                    });
                }
                if let MediaSpec::Video(video) = &target.spec
                    && self.out_point > video.duration
                {
                    return Err(Error::InvalidArgument {
                        reason: format!(
                            "the out point {} is past the end of Asset {asset}, at {}",
                            self.out_point, video.duration
                        ),
                    });
                }
            }
        }
        Ok(())
    }
}

impl Timeline {
    /// A Clip and the Track it is on.
    pub fn clip(&self, clip: ClipId) -> Option<(TrackId, &Clip)> {
        self.tracks.iter().find_map(|track| {
            let found = track.clips.iter().find(|c| c.id == clip)?;
            Some((track.id, found))
        })
    }

    /// Every Clip, Track by Track.
    pub(crate) fn clips(&self) -> impl Iterator<Item = &Clip> {
        self.tracks.iter().flat_map(|track| &track.clips)
    }

    /// Refuses to lose a Shot that a Clip places.
    pub(crate) fn ensure_unused(&self, shot: ShotId) -> Result<(), Error> {
        let user = self
            .clips()
            .find(|clip| matches!(clip.source, ClipSource::Shot { shot: s, .. } if s == shot));
        match user {
            Some(clip) => Err(Error::ShotInUse {
                shot,
                clip: clip.id,
            }),
            None => Ok(()),
        }
    }

    /// Inserts `track` at `index` in the stack, or on top.
    pub(crate) fn insert_track(&mut self, track: Track, index: Option<usize>) -> Result<(), Error> {
        let index = index.unwrap_or(self.tracks.len());
        if index > self.tracks.len() {
            return Err(Error::Internal {
                message: format!("Track position {index} is out of range"),
            });
        }
        self.tracks.insert(index, track);
        Ok(())
    }

    /// Removes a Track with its Clips, returning it and where it was.
    pub(crate) fn remove_track(&mut self, track: TrackId) -> Result<(Track, usize), Error> {
        let index = self.track_index(track)?;
        Ok((self.tracks.remove(index), index))
    }

    /// Puts `clip` on `track`, refused if it would overlap a Clip there.
    pub(crate) fn insert_clip(&mut self, track: TrackId, clip: Clip) -> Result<(), Error> {
        let index = self.room_for(track, &clip)?;
        let clips = &mut self.tracks[index].clips;
        let at = clips.partition_point(|c| c.start < clip.start);
        clips.insert(at, clip);
        Ok(())
    }

    /// Removes a Clip, returning it and the Track it was on.
    pub(crate) fn remove_clip(&mut self, clip: ClipId) -> Result<(TrackId, Clip), Error> {
        self.tracks
            .iter_mut()
            .find_map(|track| {
                let at = track.clips.iter().position(|c| c.id == clip)?;
                Some((track.id, track.clips.remove(at)))
            })
            .ok_or(Error::ClipNotFound { clip })
    }

    /// Puts `clip` on `track` in place of the Clip with its id, returning
    /// that one and the Track it was on.
    pub(crate) fn replace_clip(
        &mut self,
        track: TrackId,
        clip: Clip,
    ) -> Result<(TrackId, Clip), Error> {
        self.room_for(track, &clip)?;
        let previous = self.remove_clip(clip.id)?;
        self.insert_clip(track, clip)?;
        Ok(previous)
    }

    /// Where `track` is, if `clip`'s times are sound and no other Clip on it
    /// is showing during them. Clips that only touch don't overlap.
    fn room_for(&self, track: TrackId, clip: &Clip) -> Result<usize, Error> {
        let end = clip.check_times()?;
        let index = self.track_index(track)?;
        let taken = self.tracks[index].clips.iter().find(|other| {
            other.id != clip.id
                && other.start < end
                && other.end().is_none_or(|other_end| clip.start < other_end)
        });
        match taken {
            Some(other) => Err(Error::ClipOverlap { clip: other.id }),
            None => Ok(index),
        }
    }

    fn track_index(&self, track: TrackId) -> Result<usize, Error> {
        self.tracks
            .iter()
            .position(|t| t.id == track)
            .ok_or(Error::TrackNotFound { track })
    }
}

impl Project {
    /// The media a Clip shows now: its imported Asset, or the Asset of the
    /// first Output Node of its pinned or selected Take. `None` if there is
    /// no such Clip, or its Shot has no Take yet.
    pub fn clip_media(&self, clip: ClipId) -> Option<&Asset> {
        let (_, clip) = self.timeline.clip(clip)?;
        let asset = match clip.source {
            ClipSource::Asset { asset } => asset,
            ClipSource::Shot { shot, pinned_take } => {
                let shot = self.storyboard.shot(shot)?;
                let take = pinned_take.or(shot.selected_take)?;
                shot.take(take)?.outputs.first()?.asset
            }
        };
        self.assets.iter().find(|a| a.id == asset)
    }
}
