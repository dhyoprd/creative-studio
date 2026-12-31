//! Clips that are linked: a picture and its sound, which stay together until
//! they are unlinked. Each of the two names the other.

use crate::edit::Edit;
use crate::error::Error;
use crate::mixing::{ClipSound, TrackSound};
use crate::model::{NextIds, Project};
use crate::time::Rational;
use crate::timeline::{Clip, ClipId, Timeline, Track, TrackKind};

/// The edit that does `change` to the Clip that is linked with `clip` too, if
/// one is, given the kind of its Track. Refused if that one can't be changed so, with what is in the way.
pub(crate) fn alongside(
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
        .and_then(|()| other.check_source(kind, &project.storyboard, &project.assets))
        .and_then(|()| timeline.room_for(track, &other).map(drop))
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

/// `time` as much later as `to` is than `from`.
pub(crate) fn shifted(time: Rational, from: Rational, to: Rational) -> Result<Rational, Error> {
    to.checked_sub(from)
        .and_then(|by| time.checked_add(by))
        .ok_or_else(|| Error::InvalidArgument {
            reason: "its times don't fit in exact time".to_owned(),
        })
}

/// Links `picture` with a new Clip of its sound over the same time, on the
/// first audio Track of `timeline` with room or on a new one. Returns the edits
/// that place that Clip, which `timeline` then has too, and its id.
pub(crate) fn place_sound(
    next_ids: &mut NextIds,
    timeline: &mut Timeline,
    picture: &mut Clip,
) -> Result<(Vec<Edit>, ClipId), Error> {
    let clip = Clip {
        id: next_ids.clip(),
        linked: Some(picture.id),
        sound: ClipSound::default(),
        ..picture.clone()
    };
    picture.linked = Some(clip.id);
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
    let id = clip.id;
    edits.push(Edit::InsertClip { track, clip });
    Ok((edits, id))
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
    use crate::timeline::{ClipSource, TrackId};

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
