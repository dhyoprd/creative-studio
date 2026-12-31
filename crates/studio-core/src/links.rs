//! Clips that are linked: a picture and its sound, which stay together until
//! they are unlinked. Each of the two names the other.

use crate::asset::AssetId;
use crate::edit::Edit;
use crate::error::Error;
use crate::mixing::{ClipSound, TrackSound};
use crate::model::{NextIds, Project};
use crate::time::Rational;
use crate::timeline::{Clip, ClipId, ClipSource, Timeline, Track, TrackId, TrackKind};

/// Refuses `clip` on `track` if it can't be there.
fn ensure_fits(project: &Project, track: TrackId, clip: &Clip) -> Result<(), Error> {
    let kind = project.timeline.track(track)?.kind;
    clip.check_source(kind, project)?;
    project.timeline.room_for(track, clip).map(drop)
}

/// The edit that puts `clip` on `track` as it is changed, and does `change` to
/// the one linked with it too, if one is, given the kind of its Track. Refused
/// if `clip` can't be changed so, or if the other can't, saying what is in the
/// way.
pub(crate) fn replace_both(
    project: &Project,
    track: TrackId,
    clip: Clip,
    change: impl FnOnce(&mut Clip, TrackKind) -> Result<(), Error>,
) -> Result<Edit, Error> {
    // What is wrong with the edit itself isn't the other's fault.
    ensure_fits(project, track, &clip)?;
    let linked = alongside(project, &clip, change)?;
    let edit = Edit::ReplaceClip { track, clip };
    Ok(match linked {
        Some(linked) => Edit::All(vec![edit, linked]),
        None => edit,
    })
}

fn alongside(
    project: &Project,
    clip: &Clip,
    change: impl FnOnce(&mut Clip, TrackKind) -> Result<(), Error>,
) -> Result<Option<Edit>, Error> {
    let Some(linked) = clip.linked else {
        return Ok(None);
    };
    let timeline = &project.timeline;
    let found = timeline.clip(linked);
    let (track, other) = found.ok_or(Error::ClipNotFound { clip: linked })?;
    let kind = timeline.track(track)?.kind;
    let mut other = other.clone();
    // The two are never on one Track, so the one is not in the other's way.
    change(&mut other, kind)
        .and_then(|()| ensure_fits(project, track, &other))
        .map_err(|error| match error {
            // It names what is in the way.
            Error::ClipOverlap { .. } => error,
            error => Error::LinkedClipStays {
                clip: linked,
                reason: error.to_string(),
            },
        })?;
    Ok(Some(Edit::ReplaceClip { track, clip: other }))
}

impl Clip {
    /// This Clip with each of its times changed by as much as the one of the
    /// Clip it is linked with, which goes from `before` to `after`.
    pub fn alongside(&self, before: &Clip, after: &Clip) -> Result<Clip, Error> {
        Ok(Clip {
            start: shifted(self.start, before.start, after.start)?,
            in_point: shifted(self.in_point, before.in_point, after.in_point)?,
            out_point: shifted(self.out_point, before.out_point, after.out_point)?,
            ..self.clone()
        })
    }
}

/// `time` as much later as `to` is than `from`.
fn shifted(time: Rational, from: Rational, to: Rational) -> Result<Rational, Error> {
    if time == from {
        // However fine the two times are.
        return Ok(to);
    }
    to.checked_sub(from)
        .and_then(|by| time.checked_add(by))
        .ok_or_else(|| Error::InvalidArgument {
            reason: "its times don't fit in exact time".to_owned(),
        })
}

/// `picture`, linked with a new Clip of its sound.
pub(crate) struct WithSound {
    /// It is still to be put on its Track.
    pub(crate) picture: Clip,
    pub(crate) sound: ClipId,
    /// These put the Clip with the sound on the Timeline.
    pub(crate) edits: Vec<Edit>,
}

/// Links `picture` with a new Clip of its sound over the same time, which goes
/// where [`let_hear`] puts it.
pub(crate) fn with_sound(
    next_ids: &mut NextIds,
    timeline: &mut Timeline,
    mut picture: Clip,
) -> Result<WithSound, Error> {
    let clip = Clip {
        id: next_ids.clip(),
        linked: Some(picture.id),
        sound: ClipSound::default(),
        ..picture.clone()
    };
    picture.linked = Some(clip.id);
    let sound = clip.id;
    let edits = let_hear(next_ids, timeline, clip)?;
    Ok(WithSound {
        picture,
        sound,
        edits,
    })
}

/// The edits that put `clip` on the first audio Track of `timeline` with room,
/// or on a new one. `timeline` has it then.
pub(crate) fn let_hear(
    next_ids: &mut NextIds,
    timeline: &mut Timeline,
    clip: Clip,
) -> Result<Vec<Edit>, Error> {
    let mut edits = Vec::new();
    let mut tracks = timeline.tracks.iter();
    let has_room =
        |track: &&Track| track.kind.is_audio() && timeline.room_for(track.id, &clip).is_ok();
    let track = match tracks.find(has_room) {
        Some(track) => track.id,
        None => {
            let track = Track {
                id: next_ids.track(),
                kind: TrackKind::Audio(TrackSound::default()),
                clips: Vec::new(),
            };
            let id = track.id;
            timeline.insert_track(track.clone(), None)?;
            edits.push(Edit::InsertTrack { track, index: None });
            id
        }
    };
    timeline.insert_clip(track, clip.clone())?;
    edits.push(Edit::InsertClip { track, clip });
    Ok(edits)
}

impl Project {
    /// Whether `picture`, on a video Track, has sound, which nobody may have
    /// looked for yet.
    pub(crate) fn has_sound(&self, picture: &ClipSource) -> HasSound {
        match (self.sound(picture), self.picture(picture)) {
            (Ok(Some(sound)), _) => HasSound::Yes(sound.id),
            (Ok(None), Ok(Some(_))) => HasSound::Unmeasured,
            _ => HasSound::No,
        }
    }

    /// The Clip that lets `sound` be heard while `picture` shows, if one that
    /// is linked with none does.
    pub(crate) fn sound_beside(&self, picture: &Clip, sound: AssetId) -> Option<ClipId> {
        let end = picture.end()?;
        let tracks = self.timeline.tracks.iter();
        let mut clips = tracks
            .filter(|track| track.kind.is_audio())
            .flat_map(|track| &track.clips);
        let found = clips.find(|clip| {
            clip.linked.is_none()
                && clip.start < end
                && clip.end().is_none_or(|end| picture.start < end)
                && matches!(self.sound(&clip.source), Ok(Some(heard)) if heard.id == sound)
        });
        found.map(|clip| clip.id)
    }
}

pub(crate) enum HasSound {
    Yes(AssetId),
    No,
    Unmeasured,
}

impl Timeline {
    /// Refuses a link that isn't one: of a Clip with one that isn't there, is
    /// linked otherwise, or is of the same kind.
    pub(crate) fn check_links(&self) -> Result<(), Error> {
        let mut clips = (self.tracks.iter())
            .flat_map(|track| track.clips.iter().map(move |clip| (track.kind, clip)));
        let broken = clips.find_map(|(kind, clip)| {
            let linked = clip.linked?;
            let is_whole = self.clip(linked).is_some_and(|(track, other)| {
                let is_other = self.track(track).is_ok_and(|on| !on.kind.is_alike(kind));
                is_other && other.linked == Some(clip.id)
            });
            (!is_whole).then_some((clip.id, linked))
        });
        match broken {
            None => Ok(()),
            Some((clip, linked)) => Err(Error::InvalidArgument {
                reason: format!("Clip {clip} is linked with {linked}, which isn't with it"),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storyboard::ShotId;

    /// A Track of each kind for each Clip and the one it is linked with.
    fn timeline(clips: &[(TrackKind, Option<u64>)]) -> Timeline {
        let tracks = (1..).zip(clips).map(|(id, &(kind, linked))| Track {
            id: TrackId(id),
            kind,
            clips: vec![Clip {
                id: ClipId(id),
                source: ClipSource::following(ShotId(1)),
                start: Rational::ZERO,
                in_point: Rational::ZERO,
                out_point: Rational::whole(1),
                linked: linked.map(ClipId),
                sound: ClipSound::default(),
            }],
        });
        Timeline {
            tracks: tracks.collect(),
        }
    }

    #[test]
    fn a_link_is_between_a_picture_and_a_sound_that_name_each_other() {
        const PICTURE: TrackKind = TrackKind::Video;
        let sound = TrackKind::Audio(TrackSound::default());
        let is_whole = |clips: &[_]| timeline(clips).check_links().is_ok();

        assert!(is_whole(&[
            (PICTURE, Some(2)),
            (sound, Some(1)),
            (sound, None)
        ]));
        // One that isn't there, one that names none or another, and two
        // pictures.
        assert!(!is_whole(&[(PICTURE, Some(7))]));
        assert!(!is_whole(&[(PICTURE, Some(2)), (sound, None)]));
        assert!(!is_whole(&[
            (PICTURE, Some(3)),
            (PICTURE, Some(3)),
            (sound, Some(1))
        ]));
        assert!(!is_whole(&[(PICTURE, Some(2)), (PICTURE, Some(1))]));
    }
}
