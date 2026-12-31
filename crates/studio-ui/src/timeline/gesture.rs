//! What a drag on the Timeline means: the Clip as letting go now would leave
//! it, and the one command that does that. It draws nothing.

use studio_core::{Clip, ClipId, ClipSource, Project, Rational, TrackId, TrackKind};

use super::Edit;
use super::snap::{Grid, Snapping, seconds};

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
    /// The Clip linked with it, which comes along, and its Track.
    pub(super) linked: Option<(TrackId, Clip)>,
    /// Where the held edge is, for a trim.
    pub(super) edge: Option<Rational>,
}

/// Where the pointer is, and what it can snap to.
pub(super) struct Pointer {
    /// The Timeline time under it, in seconds.
    pub(super) at: f64,
    /// The Track whose lane it is over.
    pub(super) lane: Option<TrackId>,
    /// Where the playhead was when the pointer was pressed.
    pub(super) playhead: Rational,
    /// How near, in seconds, the playhead and Clip edges catch.
    pub(super) reach: f64,
    /// Whether it snaps at all, to frames or to what is near.
    pub(super) snaps: bool,
}

/// The frames, the playhead and every Clip's edges, but for those of the
/// Clip being dragged and of the one linked with it, which comes along. For a
/// pointer that doesn't snap, no more than samples of sound.
fn snapping(project: &Project, pointer: &Pointer, dragged: Option<ClipId>) -> Snapping {
    if !pointer.snaps {
        return Snapping {
            grid: Grid::Samples,
            targets: Vec::new(),
            reach: 0.0,
        };
    }
    let edges = project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| track.clips.iter().map(move |clip| (track.kind, clip)))
        .filter(|(_, clip)| {
            dragged.is_none_or(|dragged| clip.id != dragged && clip.linked != Some(dragged))
        })
        .flat_map(|(kind, clip)| [Some(clip.start), clip.end(), project.media_end(kind, clip)])
        .flatten();
    Snapping {
        grid: Grid::Frames(project.edit_rate),
        targets: std::iter::once(pointer.playhead).chain(edges).collect(),
        reach: pointer.reach,
    }
}

impl Drag {
    pub(super) fn plan(&self, project: &Project, pointer: Pointer) -> Option<Planned> {
        let (track, now) = project.timeline.clip(self.clip)?;
        let mut clip = now.clone();
        let end = clip.end()?;
        // Where the held part was.
        let held = match self.grip {
            Grip::Body | Grip::Head => clip.start,
            Grip::Tail => end,
        };
        let onto = match self.grip {
            Grip::Body => {
                // It stays on a Track of its kind.
                let kind = |track| project.timeline.track(track).ok().map(|of| of.kind);
                let own = kind(track)?;
                let onto = pointer
                    .lane
                    .filter(|&lane| kind(lane).is_some_and(|k| k.is_alike(own)));
                onto.unwrap_or(track)
            }
            Grip::Head | Grip::Tail => track,
        };
        let mut snapping = snapping(project, &pointer, Some(self.clip));
        // On its way to another Track, a Clip catches on the time it had. On
        // its own it doesn't, or a move of a frame or two would fall back.
        if onto != track && pointer.snaps {
            snapping.targets.push(held);
        }
        let at = seconds(held) + (pointer.at - self.grabbed);
        let edge = match self.grip {
            Grip::Body => {
                clip.start = snapping.start(at, end.checked_sub(clip.start)?)?;
                None
            }
            // A trim keeps the Clip's start: the head takes the in point to
            // what was showing where it is let go.
            Grip::Head => {
                let edge = snapping.edge(at)?.max(self.earliest(project, held)?);
                clip.in_point = clip.in_point.checked_add(edge.checked_sub(held)?)?;
                Some(edge)
            }
            Grip::Tail => {
                let edge = snapping.edge(at)?;
                let latest = self.latest(project, held);
                let edge = latest.map_or(edge, |latest| edge.min(latest));
                clip.out_point = clip.out_point.checked_add(edge.checked_sub(held)?)?;
                Some(edge)
            }
        };
        let linked = now
            .linked
            .and_then(|linked| project.timeline.clip(linked))
            .and_then(|(track, linked)| Some((track, linked.alongside(now, &clip).ok()?)));
        Some(Planned {
            track: onto,
            clip,
            linked,
            edge,
        })
    }

    /// The Clip that is held and the one linked with it, which is trimmed as
    /// well, each with the kind of its Track.
    fn both<'a>(&self, project: &'a Project) -> impl Iterator<Item = (TrackKind, &'a Clip)> {
        let timeline = &project.timeline;
        let clip = |clip| {
            let (track, clip) = timeline.clip(clip)?;
            Some((timeline.track(track).ok()?.kind, clip))
        };
        let held = clip(self.clip);
        let linked = held.and_then(|(_, held)| clip(held.linked?));
        held.into_iter().chain(linked)
    }

    /// How far back the start edge, now at `held`, can go: to where the media
    /// starts.
    fn earliest(&self, project: &Project, held: Rational) -> Option<Rational> {
        let left = self.both(project).map(|(_, clip)| clip.in_point).min()?;
        held.checked_sub(left)
    }

    /// How far on the end edge, now at `held`, can go: to where the media ends.
    /// `None` if nothing stops it.
    fn latest(&self, project: &Project, held: Rational) -> Option<Rational> {
        let left = self.both(project).filter_map(|(kind, clip)| {
            let latest = project.latest_out_point(kind, &clip.source)?;
            latest.checked_sub(clip.out_point)
        });
        held.checked_add(left.min()?)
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

/// The command that places all of `source` on `track`, dropped under the
/// pointer: snapped like a moved Clip.
pub(super) fn place(
    project: &Project,
    track: TrackId,
    source: ClipSource,
    pointer: Pointer,
) -> Option<Edit> {
    let kind = project.timeline.track(track).ok()?.kind;
    let out_point = project.whole_length(kind, &source);
    let start = snapping(project, &pointer, None).start(pointer.at, out_point)?;
    Some(Edit::Place {
        track,
        source,
        start,
        out_point,
    })
}
