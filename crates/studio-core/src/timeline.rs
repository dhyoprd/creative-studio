//! The Timeline: Tracks holding Clips in exact rational time, and the rules
//! for arranging them. Every operation either succeeds whole or changes
//! nothing.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::{Asset, AssetId};
use crate::error::Error;
use crate::media::MediaSpec;
use crate::model::{EditRate, Project};
use crate::owner::Owner;
use crate::storyboard::{ShotId, Storyboard};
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
                    return Err(Error::TakeNotFound {
                        owner: shot.into(),
                        take,
                    });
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

    /// Whether any Clip places `shot`.
    pub(crate) fn places(&self, shot: ShotId) -> bool {
        self.user_of(shot).is_some()
    }

    fn user_of(&self, shot: ShotId) -> Option<&Clip> {
        self.clips()
            .find(|clip| matches!(clip.source, ClipSource::Shot { shot: s, .. } if s == shot))
    }

    /// Refuses to lose a Shot that a Clip places.
    pub(crate) fn ensure_unused(&self, shot: ShotId) -> Result<(), Error> {
        match self.user_of(shot) {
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
    /// The media a Clip shows now: its imported Asset, or the picture of its
    /// pinned or selected Take. `None` if there is no such Clip, its Shot has
    /// no Take yet, or what it places is only audio.
    pub fn clip_media(&self, clip: ClipId) -> Option<&Asset> {
        let (_, clip) = self.timeline.clip(clip)?;
        self.source_media(&clip.source)
    }

    /// The media a Clip placing `source` shows now, as [`Project::picture`]
    /// finds it. `None` too for what is only audio, which shows nothing.
    pub fn source_media(&self, source: &ClipSource) -> Option<&Asset> {
        self.picture(source).ok().flatten()
    }

    /// The picture `source` stands for: its imported Asset, or that of the
    /// first Output Node of its pinned or selected Take whose media has one.
    /// `None` if there is no such Asset or Take. Refused with
    /// [`Error::AssetIsAudio`] or [`Error::TakeIsAudioOnly`] if it is only
    /// audio, which shows nothing. This is the one rule for what shows;
    /// everything that plays, places or Exports asks it.
    pub fn picture(&self, source: &ClipSource) -> Result<Option<&Asset>, Error> {
        let held = |asset: AssetId| self.assets.iter().find(|a| a.id == asset);
        match *source {
            ClipSource::Asset { asset } => match held(asset) {
                Some(found) if !found.kind().has_picture() => Err(Error::AssetIsAudio { asset }),
                found => Ok(found),
            },
            ClipSource::Shot { shot, pinned_take } => {
                let Some(target) = self.storyboard.shot(shot) else {
                    return Ok(None);
                };
                let take = pinned_take.or(target.selected_take);
                let Some(take) = take.and_then(|take| target.take(take)) else {
                    return Ok(None);
                };
                self.take_picture(shot.into(), take)
            }
        }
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

    /// The sound of `take`: that of its first Output Node whose media is audio,
    /// or else that of the video it shows. `None` if it has none, or none that
    /// is known yet. This is the one rule for what is heard of a Take.
    pub(crate) fn take_sound(&self, take: &Take) -> Option<&Asset> {
        let audio = |asset: &&Asset| !asset.kind().has_picture();
        let picture = |asset: &&Asset| asset.kind().has_picture();
        let mut media = self.take_media(take);
        let sound = media.clone().find(audio).or_else(|| media.find(picture))?;
        sound.spec.sound().map(|_| sound)
    }

    /// The media that the Output Nodes of `take` made, in their order.
    fn take_media(&self, take: &Take) -> impl Iterator<Item = &Asset> + Clone {
        let outputs = take.outputs.iter();
        outputs.filter_map(|output| self.assets.iter().find(|asset| asset.id == output.asset))
    }

    /// When `clip` stops showing anything on the Timeline: its end, or sooner
    /// where its video runs out first, leaving a gap for the rest of it. A
    /// Shot's Takes differ in length, so a Clip following one may be longer
    /// than the Take now selected; its stored points stand. This is the one
    /// rule playback, Export and every client resolve the Timeline by. `None`
    /// if the time can't be held exactly.
    pub fn shown_end(&self, clip: &Clip) -> Option<Rational> {
        let end = clip.end()?;
        let Some(MediaSpec::Video(video)) =
            self.source_media(&clip.source).map(|asset| &asset.spec)
        else {
            return Some(end);
        };
        let left = video.duration.checked_sub(clip.in_point)?;
        let runs_out = clip.start.checked_add(left.max(Rational::ZERO))?;
        Some(end.min(runs_out))
    }

    /// The out point of a Clip that places all of `source` from its start:
    /// the whole of its video, or for a still, or a Shot with no Take yet,
    /// five seconds rounded to whole frames at the Edit Rate.
    pub fn whole_length(&self, source: &ClipSource) -> Rational {
        self.media_length(self.source_media(source))
    }

    /// How long all of `media` is placed or played for: a video's length, or
    /// for a still, or for nothing, five seconds in whole frames.
    pub(crate) fn media_length(&self, media: Option<&Asset>) -> Rational {
        match media.map(|asset| &asset.spec) {
            Some(MediaSpec::Video(video)) => video.duration,
            _ => still_length(self.edit_rate),
        }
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
    use crate::compile::CacheKey;
    use crate::graph::NodeId;
    use crate::media::{AudioSpec, ImageSpec, VideoSpec};
    use crate::model::{Format, Revision};
    use crate::storyboard::Shot;
    use crate::take::{Take, TakeOutput};

    pub(crate) fn r(num: i64, den: u32) -> Rational {
        Rational::new(num, den).unwrap()
    }

    /// A project at 24 fps with nothing in it.
    pub(crate) fn project() -> Project {
        Project {
            characters: Vec::new(),
            name: "Pilot".into(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(1080, 1920).unwrap(),
            storyboard: Storyboard::default(),
            assets: Vec::new(),
            timeline: Timeline::default(),
            routing_policy: Default::default(),
        }
    }

    /// Adds an Asset holding `spec`, and returns its id.
    pub(crate) fn asset(project: &mut Project, spec: MediaSpec) -> AssetId {
        let id = AssetId(project.assets.len() as u64 + 1);
        project.assets.push(Asset {
            id,
            name: format!("media {id}"),
            blob: BlobHash::of(&id.0.to_le_bytes()),
            spec,
            user_media: true,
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

    fn clip_of(source: ClipSource, start: Rational, in_point: Rational, out: Rational) -> Clip {
        Clip {
            id: ClipId(1),
            source,
            start,
            in_point,
            out_point: out,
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

    const FOLLOWING: ClipSource = ClipSource::Shot {
        shot: ShotId(1),
        pinned_take: None,
    };

    #[test]
    fn a_clip_whose_take_ends_early_shows_up_to_the_takes_end() {
        let project = with_takes(&[r(2, 1), r(1, 2)]);
        let clip = clip_of(FOLLOWING, r(10, 1), r(0, 1), r(2, 1));

        assert_eq!(project.shown_end(&clip), Some(r(21, 2)));
        assert_eq!(clip.end(), Some(r(12, 1)), "the stored points stand");
    }

    #[test]
    fn a_clip_within_its_take_shows_all_of_itself() {
        let project = with_takes(&[r(2, 1)]);
        let clip = clip_of(FOLLOWING, r(10, 1), r(1, 2), r(3, 2));

        assert_eq!(project.shown_end(&clip), Some(r(11, 1)));
    }

    #[test]
    fn a_clip_starting_past_its_takes_end_shows_nothing() {
        let project = with_takes(&[r(1, 2)]);
        let clip = clip_of(FOLLOWING, r(10, 1), r(1, 1), r(2, 1));

        assert_eq!(project.shown_end(&clip), Some(r(10, 1)));
    }

    #[test]
    fn a_pinned_clip_is_bounded_by_the_take_it_pins() {
        let project = with_takes(&[r(1, 2), r(2, 1)]);
        let pinned = ClipSource::Shot {
            shot: ShotId(1),
            pinned_take: Some(TakeId(1)),
        };
        let clip = clip_of(pinned, r(0, 1), r(0, 1), r(2, 1));

        assert_eq!(project.shown_end(&clip), Some(r(1, 2)));
    }

    #[test]
    fn stills_and_shots_without_a_take_show_for_as_long_as_their_clip() {
        let mut project = with_takes(&[]);
        let image = asset(&mut project, still());

        for source in [FOLLOWING, ClipSource::Asset { asset: image }] {
            let clip = clip_of(source, r(1, 1), r(0, 1), r(60, 1));
            assert_eq!(project.shown_end(&clip), Some(r(61, 1)));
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
        assert_eq!(project.source_media(&FOLLOWING), Some(shown));
        assert_eq!(project.whole_length(&FOLLOWING), r(2, 1));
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
        assert_eq!(project.source_media(&FOLLOWING), None);
        assert_eq!(project.source_media(&imported), None);
    }

    #[test]
    fn a_source_placed_whole_is_all_of_its_video_or_five_seconds_of_whole_frames() {
        let mut project = with_takes(&[r(7, 3)]);
        assert_eq!(project.whole_length(&FOLLOWING), r(7, 3));

        let image = asset(&mut project, still());
        let image = ClipSource::Asset { asset: image };
        assert_eq!(project.whole_length(&image), r(5, 1));

        // 5 s is 149.85 frames at 30000/1001 fps, so 150 whole frames.
        project.edit_rate = EditRate::new(30000, 1001).unwrap();
        assert_eq!(project.whole_length(&image), r(1001, 200));
    }
}
