//! The Timeline: Tracks holding Clips in exact rational time, and the rules
//! for arranging them. Every operation either succeeds whole or changes
//! nothing.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::{Asset, AssetId};
use crate::cue::CueId;
use crate::error::Error;
use crate::graph::NodeId;
use crate::media::{MediaKind, MediaSpec};
use crate::mixing::{ClipSound, TrackSound};
use crate::model::{EditRate, Project};
use crate::owner::Owner;
use crate::storyboard::ShotId;
use crate::take::{Take, TakeId};
use crate::time::Rational;

/// How long a still is placed for when nothing else says.
const STILL_SECONDS: i128 = 5;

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
    /// Bottom to top: where picture Clips overlap, the later Track's shows. All
    /// audio Tracks are heard at once, so their order changes nothing.
    pub tracks: Vec<Track>,
}

/// The kind of media a Track holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TrackKind {
    /// Pictures: video, and stills held for their Clip's duration.
    Video,
    /// Sound: that of audio, and of videos.
    Audio(TrackSound),
}

impl TrackKind {
    pub fn is_audio(self) -> bool {
        matches!(self, TrackKind::Audio(_))
    }

    /// Whether a Clip of the one can go on the other: both hold pictures, or
    /// both sound, whichever way that sounds.
    pub fn is_alike(self, other: TrackKind) -> bool {
        self.is_audio() == other.is_audio()
    }
}

/// One lane of the Timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Track {
    pub id: TrackId,
    #[serde(flatten)]
    pub kind: TrackKind,
    /// In the order they start; no two overlap.
    pub clips: Vec<Clip>,
}

/// A placement of media on a Track. It shows its source, or on an audio Track
/// lets it be heard, from `in_point` to `out_point`, from `start` on the
/// Timeline for as long as that lasts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Clip {
    pub id: ClipId,
    pub source: ClipSource,
    /// When it starts on the Timeline, in seconds.
    pub start: Rational,
    /// Where in the source it starts, in seconds.
    pub in_point: Rational,
    /// Where in the source it stops, in seconds: the first time left out.
    pub out_point: Rational,
    /// The Clip it stays with: on a video Track that with its sound, and on an
    /// audio Track that with its picture. Moving, trimming, pinning or removing the
    /// one does the same to the other; it can go to another Track alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked: Option<ClipId>,
    /// How it sounds, on an audio Track.
    #[serde(default, skip_serializing_if = "ClipSound::is_default")]
    pub sound: ClipSound,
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
        /// On an audio Track, the Output Node whose audio is heard. Without one
        /// it is the sound of the Take: its first audio, or else that of its
        /// video.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<NodeId>,
    },
    /// A Cue's Take, on an audio Track, as a Shot's is placed there.
    Cue {
        cue: CueId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pinned_take: Option<TakeId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<NodeId>,
    },
    /// An imported Asset: a video or an image, or on an audio Track audio or a
    /// video with sound.
    Asset { asset: AssetId },
}

/// Whose Take a Clip places, and what of it: what [`ClipSource::Shot`] and
/// [`ClipSource::Cue`] have in common.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlacedTake {
    pub owner: Owner,
    /// Without one it is whichever the owner selects.
    pub pinned_take: Option<TakeId>,
    pub output: Option<NodeId>,
}

/// What a Clip places, a Shot's Take and a Cue's told apart only by the owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placed {
    Take(PlacedTake),
    Asset(AssetId),
}

impl From<PlacedTake> for ClipSource {
    fn from(placed: PlacedTake) -> ClipSource {
        let PlacedTake {
            owner,
            pinned_take,
            output,
        } = placed;
        match owner {
            Owner::Shot(shot) => ClipSource::Shot {
                shot,
                pinned_take,
                output,
            },
            Owner::Cue(cue) => ClipSource::Cue {
                cue,
                pinned_take,
                output,
            },
        }
    }
}

impl ClipSource {
    /// The Take that `owner` selects at any time.
    pub fn following(owner: impl Into<Owner>) -> ClipSource {
        let placed = PlacedTake {
            owner: owner.into(),
            pinned_take: None,
            output: None,
        };
        placed.into()
    }

    pub fn placed(&self) -> Placed {
        let (owner, pinned_take, output) = match *self {
            ClipSource::Shot {
                shot,
                pinned_take,
                output,
            } => (shot.into(), pinned_take, output),
            ClipSource::Cue {
                cue,
                pinned_take,
                output,
            } => (cue.into(), pinned_take, output),
            ClipSource::Asset { asset } => return Placed::Asset(asset),
        };
        Placed::Take(PlacedTake {
            owner,
            pinned_take,
            output,
        })
    }

    /// The Take it places, if it isn't an imported Asset.
    pub fn take(&self) -> Option<PlacedTake> {
        match self.placed() {
            Placed::Take(take) => Some(take),
            Placed::Asset(_) => None,
        }
    }
}

impl Clip {
    /// When it stops on the Timeline: the first time it no longer plays.
    /// `None` if that time can't be held exactly.
    pub fn end(&self) -> Option<Rational> {
        let duration = self.out_point.checked_sub(self.in_point)?;
        self.start.checked_add(duration)
    }

    /// A new Clip of `owner`, which follows its selected Take from the start of
    /// that to `out_point`.
    pub(crate) fn following(
        id: ClipId,
        owner: impl Into<Owner>,
        start: Rational,
        out_point: Rational,
    ) -> Clip {
        Clip {
            id,
            source: ClipSource::following(owner),
            start,
            in_point: Rational::ZERO,
            out_point,
            linked: None,
            sound: ClipSound::default(),
        }
    }

    /// Whether it places a Take of `owner`.
    pub fn is_of(&self, owner: Owner) -> bool {
        self.source.take().is_some_and(|take| take.owner == owner)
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
    /// video or sound. A Shot's or a Cue's Takes differ in length and the
    /// selected one can change, so its Clips aren't bounded.
    pub(crate) fn check_source(&self, kind: TrackKind, project: &Project) -> Result<(), Error> {
        match self.source.placed() {
            Placed::Take(PlacedTake {
                owner, pinned_take, ..
            }) => {
                let owned = project.owned(owner)?;
                if let Some(take) = pinned_take
                    && owned.take(take).is_none()
                {
                    return Err(Error::TakeNotFound { owner, take });
                }
            }
            Placed::Asset(asset) => {
                let target = project.asset(asset)?;
                // Placed this way it would neither follow its Shot's or Cue's
                // selected Take nor stop that being deleted.
                let holds = |take: &Take| take.outputs.iter().any(|made| made.asset == asset);
                if let Some((owner, _)) = project.takes().find(|(_, take)| holds(take)) {
                    return Err(Error::InvalidArgument {
                        reason: format!("Asset {asset} is a Take's media: place {owner} instead"),
                    });
                }
                if let Some(end) = limit(kind, &target.spec)
                    && self.out_point > end
                {
                    return Err(Error::InvalidArgument {
                        reason: format!(
                            "its out point, {:.3} s, is past the end of “{}”, at {:.3} s",
                            seconds(self.out_point),
                            target.name,
                            seconds(end),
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

    pub fn track(&self, track: TrackId) -> Result<&Track, Error> {
        Ok(&self.tracks[self.track_index(track)?])
    }

    /// Every Clip, Track by Track.
    pub(crate) fn clips(&self) -> impl Iterator<Item = &Clip> {
        self.tracks.iter().flat_map(|track| &track.clips)
    }

    /// Whether any Clip places the picture of `shot`.
    pub(crate) fn shows(&self, shot: ShotId) -> bool {
        let pictures = self.tracks.iter().filter(|track| !track.kind.is_audio());
        let mut clips = pictures.flat_map(|track| &track.clips);
        clips.any(|clip| clip.is_of(shot.into()))
    }

    /// Whether any Clip places the sound of `shot`.
    pub(crate) fn lets_hear(&self, shot: ShotId) -> bool {
        let sounds = self.tracks.iter().filter(|track| track.kind.is_audio());
        let mut clips = sounds.flat_map(|track| &track.clips);
        clips.any(|clip| clip.is_of(shot.into()))
    }

    /// Refuses to lose a Shot or a Cue that a Clip places.
    pub(crate) fn ensure_unused(&self, owner: Owner) -> Result<(), Error> {
        let Some(user) = self.clips().find(|clip| clip.is_of(owner)) else {
            return Ok(());
        };
        let clip = user.id;
        Err(match owner {
            Owner::Shot(shot) => Error::ShotInUse { shot, clip },
            Owner::Cue(cue) => Error::CueInUse { cue, clip },
        })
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

    /// Sets how an audio Track sounds, returning how it did.
    pub(crate) fn set_track_sound(
        &mut self,
        track: TrackId,
        sound: TrackSound,
    ) -> Result<TrackSound, Error> {
        let index = self.track_index(track)?;
        match &mut self.tracks[index].kind {
            TrackKind::Audio(now) => Ok(std::mem::replace(now, sound)),
            TrackKind::Video => Err(Error::TrackIsVideo { track }),
        }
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

    /// Where `track` is, if `clip`'s times are sound, the Track is of the kind
    /// for what it places, and no other Clip there plays during them. Clips that
    /// only touch don't overlap.
    pub(crate) fn room_for(&self, track: TrackId, clip: &Clip) -> Result<usize, Error> {
        let end = clip.check_times()?;
        let index = self.track_index(track)?;
        check_kind(self.tracks[index].kind, &clip.source)?;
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
    /// The media a Clip shows or lets be heard now: its imported Asset, or what
    /// its pinned or selected Take has of the kind of its Track. `None` if there
    /// is no such Clip, its Shot or Cue has no Take yet, or that has nothing of it.
    pub fn clip_media(&self, clip: ClipId) -> Option<&Asset> {
        let (track, clip) = self.timeline.clip(clip)?;
        let kind = self.timeline.track(track).ok()?.kind;
        self.source_media(kind, &clip.source)
    }

    /// The media a Clip placing `source` on a Track of `kind` has now. `None`
    /// too for what has nothing of that kind.
    pub fn source_media(&self, kind: TrackKind, source: &ClipSource) -> Option<&Asset> {
        self.media_for(kind, source).ok().flatten()
    }

    /// What `source` stands for on a Track of `kind`: its [`Project::picture`]
    /// or its [`Project::sound`].
    pub fn media_for(&self, kind: TrackKind, source: &ClipSource) -> Result<Option<&Asset>, Error> {
        match kind {
            TrackKind::Video => self.picture(source),
            TrackKind::Audio(_) => self.sound(source),
        }
    }

    /// The picture `source` stands for: its imported Asset, or that of the
    /// first Output Node of its pinned or selected Take whose media has one.
    /// `None` if there is no such Asset or Take. Refused with
    /// [`Error::AssetIsAudio`] or [`Error::TakeIsAudioOnly`] if it is only
    /// audio, which shows nothing, and with [`Error::AssetIsThreeD`] if it is
    /// 3D. This is the one rule for what shows;
    /// everything that plays, places or Exports asks it.
    pub fn picture(&self, source: &ClipSource) -> Result<Option<&Asset>, Error> {
        let held = |asset: AssetId| self.assets.iter().find(|a| a.id == asset);
        match source.placed() {
            Placed::Asset(asset) => match held(asset) {
                Some(found) if found.kind().is_three_d() => Err(Error::AssetIsThreeD { asset }),
                Some(found) if !found.kind().has_picture() => Err(Error::AssetIsAudio { asset }),
                found => Ok(found),
            },
            Placed::Take(placed) => match self.placed_take(placed) {
                Some(take) => self.take_picture(placed.owner, take),
                None => Ok(None),
            },
        }
    }

    /// The Asset whose sound `source` stands for: its imported Asset, the audio
    /// that the Output Node it names made for its pinned or selected Take, or
    /// else that of the Take's first Output Node that made any, or else the
    /// first of its videos that has sound. `None` if there is no such Asset or
    /// Take, or it isn't known yet whether that has any. Refused if it is known
    /// to have none that can be read. This is the one rule for what is heard, as
    /// [`Project::picture`] is for what shows.
    pub fn sound(&self, source: &ClipSource) -> Result<Option<&Asset>, Error> {
        let placed = match source.placed() {
            Placed::Take(placed) => placed,
            Placed::Asset(asset) => {
                let held = self.assets.iter().find(|a| a.id == asset);
                return held.map_or(Ok(None), own_sound);
            }
        };
        let owner = placed.owner;
        match (self.placed_take(placed), placed.output) {
            (None, _) => Ok(None),
            (Some(take), None) => self.take_sound(owner, take),
            (Some(take), Some(node)) => {
                let made = self.output_sound(take, node);
                made.map(Some).ok_or(Error::OutputIsSilent {
                    owner,
                    take: take.id,
                    node,
                })
            }
        }
    }

    /// The pinned Take, or else the selected one.
    fn placed_take(&self, placed: PlacedTake) -> Option<&Take> {
        let owned = self.owned(placed.owner).ok()?;
        owned.take(placed.pinned_take.or(owned.selected_take)?)
    }

    /// The picture of `take`, one of `owner`'s: that of its first Output Node
    /// whose media has one. Refused if it is only audio.
    pub(crate) fn take_picture(&self, owner: Owner, take: &Take) -> Result<Option<&Asset>, Error> {
        let mut media = self.take_media(take);
        match media.clone().find(|asset| asset.kind().has_picture()) {
            Some(picture) => Ok(Some(picture)),
            None if media.next().is_none() => Ok(None),
            None => Err(Error::TakeIsAudioOnly {
                owner,
                take: take.id,
            }),
        }
    }

    /// The sound of `take`, one of `owner`'s, by the rule of
    /// [`Project::sound`].
    pub(crate) fn take_sound(&self, owner: Owner, take: &Take) -> Result<Option<&Asset>, Error> {
        let (videos, audio): (Vec<_>, Vec<_>) =
            (self.take_media(take)).partition(|asset| asset.kind().has_picture());
        let mut refusal = Error::TakeIsSilent {
            owner,
            take: take.id,
        };
        for asset in audio.into_iter().chain(videos) {
            match own_sound(asset) {
                Err(error @ Error::SoundUnreadable { .. }) => refusal = error,
                Err(_) => {}
                sound => return sound,
            }
        }
        Err(refusal)
    }

    /// The audio that the Output Node `node` made for `take`.
    fn output_sound(&self, take: &Take, node: NodeId) -> Option<&Asset> {
        let output = take.outputs.iter().find(|output| output.node == node)?;
        let made = self.assets.iter().find(|asset| asset.id == output.asset)?;
        (made.kind() == MediaKind::Audio).then_some(made)
    }

    /// The media that the Output Nodes of `take` made, in their order.
    fn take_media(&self, take: &Take) -> impl Iterator<Item = &Asset> + Clone {
        let outputs = take.outputs.iter();
        outputs.filter_map(|output| self.assets.iter().find(|asset| asset.id == output.asset))
    }

    /// When nothing is left of `clip`, on a Track of `kind`: its end, or sooner
    /// where its media runs out first, leaving a gap for the rest of it. A
    /// Shot's or a Cue's Takes differ in length, so a Clip following one may be longer
    /// than the Take now selected; its stored points stand. This is the one
    /// rule playback, Export and every client resolve the Timeline by. `None`
    /// if the time can't be held exactly.
    pub fn media_end(&self, kind: TrackKind, clip: &Clip) -> Option<Rational> {
        let end = clip.end()?;
        let media = self.source_media(kind, &clip.source);
        let Some(duration) = media.and_then(|media| duration(kind, media)) else {
            return Some(end);
        };
        let left = duration.checked_sub(clip.in_point)?;
        let runs_out = clip.start.checked_add(left.max(Rational::ZERO))?;
        Some(end.min(runs_out))
    }

    /// The out point of a Clip that places all of `source` on a Track of `kind`
    /// from its start: the whole of its video or sound, or for a still, or a
    /// Shot or Cue with no Take yet, five seconds rounded to whole frames at the Edit
    /// Rate.
    pub fn whole_length(&self, kind: TrackKind, source: &ClipSource) -> Rational {
        // The sound of a video that nobody has measured yet may be as long as
        // its picture.
        (self.media_length(kind, source))
            .or_else(|| self.media_length(TrackKind::Video, source))
            .unwrap_or_else(|| still_length(self.edit_rate))
    }

    /// How long the media that `source` stands for is on a Track of `kind`: its
    /// picture or its sound. `None` for a still, and without media.
    fn media_length(&self, kind: TrackKind, source: &ClipSource) -> Option<Rational> {
        duration(kind, self.source_media(kind, source)?)
    }

    /// The latest out point that a Clip of `source` can have on a Track of
    /// `kind`. `None` if nothing limits it: a still lasts for as long as it is
    /// placed, and a Shot's or a Cue's Takes differ in length.
    pub fn latest_out_point(&self, kind: TrackKind, source: &ClipSource) -> Option<Rational> {
        match *source {
            ClipSource::Asset { asset } => limit(kind, &self.asset(asset).ok()?.spec),
            ClipSource::Shot { .. } | ClipSource::Cue { .. } => None,
        }
    }

    /// Whether the Timeline has anything to be heard.
    pub fn is_timeline_heard(&self) -> bool {
        let tracks = self.timeline.tracks.iter();
        tracks.filter(|track| track.kind.is_audio()).any(|track| {
            let mut clips = track.clips.iter();
            clips.any(|clip| self.source_media(track.kind, &clip.source).is_some())
        })
    }

    /// How long `picture` shows on its own: a video's length, or for a still
    /// five seconds in whole frames.
    pub(crate) fn picture_length(&self, picture: &Asset) -> Rational {
        duration(TrackKind::Video, picture).unwrap_or_else(|| still_length(self.edit_rate))
    }
}

/// Refuses on a Track of pictures what is only ever heard: a Cue, and an Output
/// Node that is named for its sound.
fn check_kind(kind: TrackKind, source: &ClipSource) -> Result<(), Error> {
    let refuse = |reason: String| Err(Error::InvalidArgument { reason });
    match source.take() {
        Some(PlacedTake { owner, output, .. }) if !kind.is_audio() => match (owner, output) {
            (Owner::Cue(_), _) => refuse(format!(
                "{owner} has only sound, and this is a Track of pictures"
            )),
            (Owner::Shot(_), Some(node)) => refuse(format!(
                "Node {node} is named for its sound, on a Track of pictures"
            )),
            (Owner::Shot(_), None) => Ok(()),
        },
        _ => Ok(()),
    }
}

/// `asset`, if it has sound that can be read. `None` if nobody has looked yet.
fn own_sound(asset: &Asset) -> Result<Option<&Asset>, Error> {
    let id = asset.id;
    if asset.spec.sound().is_some() {
        Ok(Some(asset))
    } else if asset.spec.is_sound_unmeasured() {
        Ok(None)
    } else if let Some(reason) = asset.spec.unreadable_sound() {
        let reason = reason.to_owned();
        Err(Error::SoundUnreadable { asset: id, reason })
    } else if asset.kind().is_three_d() {
        Err(Error::AssetIsThreeD { asset: id })
    } else {
        Err(Error::AssetIsSilent { asset: id })
    }
}

/// How long `media` is on a Track of `kind`: its picture, unless it is a still,
/// or its sound.
fn duration(kind: TrackKind, media: &Asset) -> Option<Rational> {
    match (kind, &media.spec) {
        (TrackKind::Audio(_), spec) => spec.sound().map(|sound| sound.duration),
        (TrackKind::Video, MediaSpec::Video(video)) => Some(video.duration),
        (TrackKind::Video, _) => None,
    }
}

/// `time` as a number of seconds, for a person to read.
fn seconds(time: Rational) -> f64 {
    time.num() as f64 / f64::from(time.den())
}

/// How far a Clip of `spec` on a Track of `kind` can go. The sound of a video
/// can go as far as its picture, so that the two can be cut alike.
fn limit(kind: TrackKind, spec: &MediaSpec) -> Option<Rational> {
    let picture = match spec {
        MediaSpec::Video(video) => Some(video.duration),
        _ => None,
    };
    match kind {
        TrackKind::Video => picture,
        TrackKind::Audio(_) => picture.max(spec.sound().map(|sound| sound.duration)),
    }
}

fn still_length(rate: EditRate) -> Rational {
    let (num, den) = (i128::from(rate.num()), i128::from(rate.den()));
    // The nearest whole number of frames, and never none.
    let frames = ((2 * STILL_SECONDS * num + den) / (2 * den)).max(1);
    i64::try_from(frames * den)
        .ok()
        .and_then(|seconds| Rational::new(seconds, rate.num()).ok())
        .expect("five seconds at a u32 rate, or one frame of it, fits")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::blobs::BlobHash;
    use crate::camera::Millionths;
    use crate::compile::CacheKey;
    use crate::cue::Cue;
    use crate::graph::NodeId;
    use crate::media::{
        AudioSpec, BoundingBox, ImageSpec, MeshSpec, SoundLayout, VideoSound, VideoSpec,
    };
    use crate::model::{Format, Revision};
    use crate::playback::{PlaybackSource, SeenAndHeard};
    use crate::storyboard::Shot;
    use crate::take::{Take, TakeOutput};

    pub(crate) fn r(num: i64, den: u32) -> Rational {
        Rational::new(num, den).unwrap()
    }

    /// A project at 24 fps with nothing in it.
    pub(crate) fn project() -> Project {
        Project {
            clones: Vec::new(),
            voices: Vec::new(),
            cues: Vec::new(),
            characters: Vec::new(),
            name: "Pilot".into(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(1080, 1920).unwrap(),
            storyboard: crate::storyboard::Storyboard::default(),
            assets: Vec::new(),
            timeline: Timeline::default(),
            routing_policy: Default::default(),
        }
    }

    /// Adds an Asset holding `spec`, and returns its id.
    pub(crate) fn asset(project: &mut Project, spec: MediaSpec) -> AssetId {
        let id = AssetId(project.assets.len() as u64 + 1);
        project.assets.push(Asset {
            correction: Default::default(),
            id,
            name: format!("media {id}"),
            blob: BlobHash::of(&id.0.to_le_bytes()),
            spec,
            user_media: true,
            made_with: Vec::new(),
        });
        id
    }

    pub(crate) fn video(duration: Rational) -> MediaSpec {
        MediaSpec::Video(VideoSpec {
            width: 64,
            height: 48,
            codec: "ffv1".into(),
            frame_rate: Rational::whole(24),
            frames: 0,
            duration,
            sound: None,
        })
    }

    pub(crate) fn still() -> MediaSpec {
        MediaSpec::Image(ImageSpec {
            width: 64,
            height: 48,
            codec: "png".into(),
        })
    }

    pub(crate) fn audio(duration: Rational) -> MediaSpec {
        MediaSpec::Audio(AudioSpec {
            codec: "mp3".into(),
            sample_rate: 44_100,
            channels: 2,
            duration,
        })
    }

    /// Gives `shot` a new Take of `spec` and selects it.
    pub(crate) fn take(project: &mut Project, shot: &mut Shot, spec: MediaSpec) -> TakeId {
        take_of(project, shot, [spec])
    }

    /// Gives `shot` a new Take holding each of `specs` and selects it.
    pub(crate) fn take_of<const N: usize>(
        project: &mut Project,
        shot: &mut Shot,
        specs: [MediaSpec; N],
    ) -> TakeId {
        let assets = specs.map(|spec| asset(project, spec));
        let id = TakeId(assets[0].0);
        let outputs = assets.iter().zip(1..).map(|(&asset, node)| TakeOutput {
            node: NodeId(node),
            key: CacheKey(BlobHash::of(b"take")),
            asset,
            words: None,
        });
        shot.takes.push(Take {
            id,
            compiled_at: Revision(0),
            outputs: outputs.collect(),
            fallbacks: Vec::new(),
            characters: Vec::new(),
        });
        shot.selected_take = Some(id);
        id
    }

    /// A Cue anchored to `shots`, with a Take of `spec` that is selected.
    pub(crate) fn cue_with(
        project: &mut Project,
        id: CueId,
        shots: &[ShotId],
        spec: MediaSpec,
    ) -> Cue {
        let mut maker = Shot::new(ShotId(u64::MAX), "maker".into());
        take(project, &mut maker, spec);
        let mut cue = Cue::new(id, format!("Cue {id}"));
        cue.anchored_shots = shots.to_vec();
        (cue.takes, cue.selected_take) = (maker.takes, maker.selected_take);
        cue
    }

    fn clip_of(source: ClipSource, start: Rational, in_point: Rational, out: Rational) -> Clip {
        Clip {
            id: ClipId(1),
            source,
            start,
            in_point,
            out_point: out,
            sound: ClipSound::default(),
            linked: None,
        }
    }

    /// A project with one unplaced Shot, `ShotId(1)`, holding Takes of
    /// `durations`, the last one selected.
    fn with_takes(durations: &[Rational]) -> Project {
        let mut project = project();
        let mut shot = Shot::new(ShotId(1), "a".into());
        for &duration in durations {
            take(&mut project, &mut shot, video(duration));
        }
        project.storyboard.unplaced.push(shot);
        project
    }

    const VIDEO: TrackKind = TrackKind::Video;
    const FOLLOWING: ClipSource = ClipSource::Shot {
        shot: ShotId(1),
        pinned_take: None,
        output: None,
    };

    #[test]
    fn a_clip_whose_take_ends_early_shows_up_to_the_takes_end() {
        let project = with_takes(&[r(2, 1), r(1, 2)]);
        let clip = clip_of(FOLLOWING, r(10, 1), r(0, 1), r(2, 1));

        assert_eq!(project.media_end(VIDEO, &clip), Some(r(21, 2)));
        assert_eq!(clip.end(), Some(r(12, 1)), "the stored points stand");
    }

    #[test]
    fn a_clip_within_its_take_shows_all_of_itself() {
        let project = with_takes(&[r(2, 1)]);
        let clip = clip_of(FOLLOWING, r(10, 1), r(1, 2), r(3, 2));

        assert_eq!(project.media_end(VIDEO, &clip), Some(r(11, 1)));
    }

    #[test]
    fn a_clip_starting_past_its_takes_end_shows_nothing() {
        let project = with_takes(&[r(1, 2)]);
        let clip = clip_of(FOLLOWING, r(10, 1), r(1, 1), r(2, 1));

        assert_eq!(project.media_end(VIDEO, &clip), Some(r(10, 1)));
    }

    #[test]
    fn a_pinned_clip_is_bounded_by_the_take_it_pins() {
        let project = with_takes(&[r(1, 2), r(2, 1)]);
        let pinned = ClipSource::Shot {
            shot: ShotId(1),
            pinned_take: Some(TakeId(1)),
            output: None,
        };
        let clip = clip_of(pinned, r(0, 1), r(0, 1), r(2, 1));

        assert_eq!(project.media_end(VIDEO, &clip), Some(r(1, 2)));
    }

    #[test]
    fn stills_and_shots_without_a_take_show_for_as_long_as_their_clip() {
        let mut project = with_takes(&[]);
        let image = asset(&mut project, still());

        for source in [FOLLOWING, ClipSource::Asset { asset: image }] {
            let clip = clip_of(source, r(1, 1), r(0, 1), r(60, 1));
            assert_eq!(project.media_end(VIDEO, &clip), Some(r(61, 1)));
        }
    }

    #[test]
    fn a_take_holding_picture_and_sound_shows_its_picture() {
        let mut project = project();
        let mut shot = Shot::new(ShotId(1), "a".into());
        take_of(
            &mut project,
            &mut shot,
            [audio(r(9, 1)), video(r(2, 1)), still()],
        );
        project.storyboard.unplaced.push(shot);

        let shown = project.picture(&FOLLOWING).unwrap().expect("a picture");

        assert_eq!(shown.spec, video(r(2, 1)), "the first with a picture");
        assert_eq!(project.source_media(VIDEO, &FOLLOWING), Some(shown));
        assert_eq!(project.whole_length(VIDEO, &FOLLOWING), r(2, 1));
    }

    #[test]
    fn a_mesh_can_be_neither_placed_nor_played() {
        let mut project = project();
        let chair = asset(
            &mut project,
            MediaSpec::Mesh(MeshSpec {
                triangles: 12,
                materials: 1,
                bounds: BoundingBox {
                    from: [Millionths::ZERO; 3],
                    to: [Millionths::ONE; 3],
                },
                animated: false,
            }),
        );
        let placed = ClipSource::Asset { asset: chair };
        let refused = Error::AssetIsThreeD { asset: chair };

        assert_eq!(project.picture(&placed), Err(refused.clone()));
        assert_eq!(project.sound(&placed), Err(refused.clone()));
        let played = SeenAndHeard::of(&project, &PlaybackSource::Asset { asset: chair });
        assert_eq!(played.err(), Some(refused));
    }

    #[test]
    fn audio_alone_shows_nothing_and_says_why() {
        let mut project = project();
        let mut shot = Shot::new(ShotId(1), "a".into());
        let silent = take(&mut project, &mut shot, video(r(1, 1)));
        let only = take_of(&mut project, &mut shot, [audio(r(1, 1)), audio(r(2, 1))]);
        project.storyboard.unplaced.push(shot);
        let song = asset(&mut project, audio(r(3, 1)));
        let imported = ClipSource::Asset { asset: song };
        let pinned = |take| ClipSource::Shot {
            shot: ShotId(1),
            pinned_take: Some(take),
            output: None,
        };

        let audio_only = Error::TakeIsAudioOnly {
            owner: ShotId(1).into(),
            take: only,
        };
        assert_eq!(project.picture(&FOLLOWING), Err(audio_only.clone()));
        assert_eq!(project.picture(&pinned(only)), Err(audio_only));
        assert_eq!(
            project.picture(&imported),
            Err(Error::AssetIsAudio { asset: song })
        );
        assert!(project.picture(&pinned(silent)).unwrap().is_some());
        assert_eq!(project.source_media(VIDEO, &FOLLOWING), None);
        assert_eq!(project.source_media(VIDEO, &imported), None);
    }

    const AUDIO: TrackKind = TrackKind::Audio(TrackSound::plain(SoundLayout::Stereo));

    /// A video of `picture` seconds with a sound of `sound` seconds, or with
    /// none if that is 0.
    fn talking(picture: Rational, sound: Rational) -> MediaSpec {
        let MediaSpec::Video(mut spec) = video(picture) else {
            unreachable!()
        };
        let MediaSpec::Audio(heard) = audio(sound) else {
            unreachable!()
        };
        spec.sound = Some(match sound > Rational::ZERO {
            true => VideoSound::Heard(heard),
            false => VideoSound::Silent { note: None },
        });
        MediaSpec::Video(spec)
    }

    #[test]
    fn what_is_heard_of_a_take_is_its_first_audio_or_else_its_video_or_what_is_named() {
        let mut project = project();
        let mut shot = Shot::new(ShotId(1), "a".into());
        let spoken = take(&mut project, &mut shot, talking(r(2, 1), r(3, 2)));
        let silent = take(&mut project, &mut shot, talking(r(2, 1), r(0, 1)));
        let unknown = take(&mut project, &mut shot, video(r(2, 1)));
        let specs = [
            still(),
            talking(r(1, 1), r(0, 1)),
            talking(r(2, 1), r(3, 2)),
        ];
        let later = take_of(&mut project, &mut shot, specs);
        let MediaSpec::Video(mut spec) = video(r(2, 1)) else {
            unreachable!()
        };
        let note = Some("it is damaged".to_owned());
        spec.sound = Some(VideoSound::Silent { note });
        let damaged = take(&mut project, &mut shot, MediaSpec::Video(spec));
        let specs = [talking(r(2, 1), r(3, 2)), audio(r(5, 1)), audio(r(7, 1))];
        let all = take_of(&mut project, &mut shot, specs);
        project.storyboard.unplaced.push(shot);
        let of = |take, output| ClipSource::Shot {
            shot: ShotId(1),
            pinned_take: Some(take),
            output,
        };
        let refused = |take| {
            let owner = ShotId(1).into();
            Error::TakeIsSilent { owner, take }
        };
        let lasts = |source| {
            let sound = project.sound(&source)?;
            Ok(sound.map(|_| project.whole_length(AUDIO, &source)))
        };

        assert_eq!(lasts(of(spoken, None)), Ok(Some(r(3, 2))));
        assert_eq!(lasts(of(all, None)), Ok(Some(r(5, 1))));
        assert_eq!(lasts(FOLLOWING), Ok(Some(r(5, 1))), "the selected one");
        assert_eq!(lasts(of(all, Some(NodeId(3)))), Ok(Some(r(7, 1))));
        assert_eq!(lasts(of(silent, None)), Err(refused(silent)));
        assert_eq!(lasts(of(unknown, None)), Ok(None), "it may have one");
        // Node 1 made the video, and there is no Node 4.
        for node in [NodeId(1), NodeId(4)] {
            let refusal = Error::OutputIsSilent {
                owner: ShotId(1).into(),
                take: all,
                node,
            };
            assert_eq!(lasts(of(all, Some(node))), Err(refusal));
        }
        assert_eq!(lasts(of(later, None)), Ok(Some(r(3, 2))));
        let refusal = Error::SoundUnreadable {
            asset: AssetId(damaged.0),
            reason: "it is damaged".to_owned(),
        };
        assert_eq!(lasts(of(damaged, None)), Err(refusal));
    }

    #[test]
    fn a_clip_of_sound_ends_where_its_sound_does_and_one_of_pictures_where_that_does() {
        let mut project = project();
        let mut shot = Shot::new(ShotId(1), "a".into());
        take(&mut project, &mut shot, talking(r(2, 1), r(3, 2)));
        project.storyboard.unplaced.push(shot);
        let clip = clip_of(FOLLOWING, r(10, 1), r(1, 2), r(5, 1));

        assert_eq!(project.media_end(VIDEO, &clip), Some(r(23, 2)));
        assert_eq!(project.media_end(AUDIO, &clip), Some(r(11, 1)));
    }

    #[test]
    fn a_source_placed_whole_is_all_of_its_video_or_five_seconds_of_whole_frames() {
        let mut project = with_takes(&[r(7, 3)]);
        assert_eq!(project.whole_length(VIDEO, &FOLLOWING), r(7, 3));
        // Nobody has looked yet whether it has sound.
        assert_eq!(project.whole_length(AUDIO, &FOLLOWING), r(7, 3));

        let image = asset(&mut project, still());
        let image = ClipSource::Asset { asset: image };
        assert_eq!(project.whole_length(VIDEO, &image), r(5, 1));

        // 5 s is 149.85 frames at 30000/1001 fps, so 150 whole frames.
        project.edit_rate = EditRate::new(30000, 1001).unwrap();
        assert_eq!(project.whole_length(VIDEO, &image), r(1001, 200));
    }
}
