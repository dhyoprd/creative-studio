//! What a drag on the Timeline means: the Clip as letting go now would leave
//! it, and the one command that does that. It draws nothing.

use studio_core::{Clip, ClipId, ClipSource, Project, Rational, TrackId};

use super::Edit;
use super::snap::{Snapping, seconds};

/// What part of a Clip is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Grip {
    /// The whole Clip: it moves.
    Body,
    /// Its start edge: it trims the in point.
    Head,
    /// Its end edge: it trims the out point.
    Tail,
}

/// A drag under way.
#[derive(Debug, Clone, Copy)]
pub(super) struct Drag {
    pub(super) clip: ClipId,
    pub(super) grip: Grip,
    /// The Timeline time, in seconds, under the pointer when it took hold.
    pub(super) grabbed: f64,
}

/// The Clip as letting go would leave it.
#[derive(Debug)]
pub(super) struct Planned {
    pub(super) track: TrackId,
    pub(super) clip: Clip,
    /// Where the held edge is, for a trim.
    pub(super) edge: Option<Rational>,
}

/// Where the pointer is, and what it can snap to.
pub(super) struct Pointer {
    /// The Timeline time under it, in seconds.
    pub(super) at: f64,
    /// The Track whose lane it is over.
    pub(super) lane: Option<TrackId>,
    pub(super) playhead: Rational,
    /// How near, in seconds, the playhead and Clip edges catch.
    pub(super) reach: f64,
}

impl Drag {
    pub(super) fn plan(&self, project: &Project, pointer: Pointer) -> Option<Planned> {
        let (track, clip) = project.timeline.clip(self.clip)?;
        let mut clip = clip.clone();
        let end = clip.end()?;
        // Where the held part was, which it may go back to.
        let held = match self.grip {
            Grip::Body | Grip::Head => clip.start,
            Grip::Tail => end,
        };
        let others = project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .filter(|other| other.id != self.clip)
            .flat_map(|other| [Some(other.start), other.end(), project.shown_end(other)])
            .flatten();
        let snapping = Snapping {
            rate: project.edit_rate,
            targets: [pointer.playhead, held].into_iter().chain(others).collect(),
            reach: pointer.reach,
        };
        let at = seconds(held) + (pointer.at - self.grabbed);
        let edge = match self.grip {
            Grip::Body => {
                clip.start = snapping.start(at, end.checked_sub(clip.start)?)?;
                None
            }
            // A trim keeps the Clip's start: the head takes the in point to
            // what was showing where it is let go.
            Grip::Head => {
                let edge = snapping.edge(at)?;
                clip.in_point = clip.in_point.checked_add(edge.checked_sub(held)?)?;
                Some(edge)
            }
            Grip::Tail => {
                let edge = snapping.edge(at)?;
                clip.out_point = clip.out_point.checked_add(edge.checked_sub(held)?)?;
                Some(edge)
            }
        };
        let track = match self.grip {
            Grip::Body => pointer.lane.unwrap_or(track),
            Grip::Head | Grip::Tail => track,
        };
        Some(Planned { track, clip, edge })
    }
}

impl Planned {
    /// The one command that makes the Clip so, or none if it is so already.
    pub(super) fn edit(&self, grip: Grip, project: &Project) -> Option<Edit> {
        let (track, now) = project.timeline.clip(self.clip.id)?;
        let clip = &self.clip;
        match grip {
            Grip::Body => {
                let moved = (self.track != track).then_some(self.track);
                (moved.is_some() || clip.start != now.start).then_some(Edit::Move {
                    clip: clip.id,
                    track: moved,
                    start: clip.start,
                })
            }
            Grip::Head | Grip::Tail => {
                let trimmed = (clip.in_point, clip.out_point) != (now.in_point, now.out_point);
                trimmed.then_some(Edit::Trim {
                    clip: clip.id,
                    in_point: clip.in_point,
                    out_point: clip.out_point,
                })
            }
        }
    }
}

/// The command that places all of `source` on `track`, dropped at `at`
/// seconds: snapped like a moved Clip.
pub(super) fn place(
    project: &Project,
    track: TrackId,
    source: ClipSource,
    pointer: Pointer,
) -> Option<Edit> {
    let out_point = project.whole_length(&source);
    let edges = project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .flat_map(|clip| [Some(clip.start), clip.end(), project.shown_end(clip)])
        .flatten();
    let snapping = Snapping {
        rate: project.edit_rate,
        targets: std::iter::once(pointer.playhead).chain(edges).collect(),
        reach: pointer.reach,
    };
    Some(Edit::Place {
        track,
        source,
        start: snapping.start(pointer.at, out_point)?,
        out_point,
    })
}
