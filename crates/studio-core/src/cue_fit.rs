//! Where a Cue goes beside the Shots it is anchored to, and how well it then
//! fits them. It is only ever said: nothing here moves or retimes a Clip.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::cue::{Cue, CueId};
use crate::error::Error;
use crate::model::Project;
use crate::owner::Owner;
use crate::storyboard::ShotId;
use crate::time::Rational;
use crate::timeline::{Clip, ClipId, Timeline, TrackKind};

/// How a Cue on the Timeline ends beside the Shots it is anchored to. Where a
/// Cue or a Shot is placed more than once, the Clip that ends last counts. A
/// Shot's Clips are those with its picture or, if there are none, with its
/// sound. A Clip ends when nothing is left of it, which is sooner than its out
/// point if its media runs out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "fit", rename_all = "snake_case")]
pub enum CueFit {
    Known {
        /// The Cue's Clip.
        clip: ClipId,
        /// The Clip of its last anchored Shot.
        shot_clip: ClipId,
        /// How much later the Cue's Clip ends than the Shot's, in seconds:
        /// negative if it ends sooner.
        late_by: Rational,
        /// How much of the end of its Take, in seconds, isn't heard, as the
        /// Clip stops before it: the Clip was trimmed, or a longer Take was
        /// selected since. Played out, the Cue would end that much later.
        unheard: Rational,
    },
    /// It takes something more to say.
    Unknown {
        #[serde(flatten)]
        lacks: CueLacks,
    },
}

/// What is missing for a Cue to go beside its Shots, or to say how it fits them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "lacks", rename_all = "snake_case")]
pub enum CueLacks {
    /// No Clip places the Cue. Seeding would add one.
    Clip,
    /// The Cue has no Take.
    Take,
    /// Nothing is heard of the Cue's Clip: its Take has nothing of the Output
    /// Node that the Clip names.
    Sound,
    /// The Cue is anchored to no Shot.
    AnchoredShots,
    /// No Clip places `shot`, the first of the Cue's Shots where it is to
    /// start, or the last where it is to end.
    ShotClip { shot: ShotId },
    /// The times are too fine to be held exactly.
    ExactTime,
}

/// A Cue that seeding didn't place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UnplacedCue {
    pub cue: CueId,
    #[serde(flatten)]
    pub lacks: CueLacks,
}

/// A Cue's fit, among those of the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FitOfCue {
    pub cue: CueId,
    #[serde(flatten)]
    pub fit: CueFit,
}

impl Project {
    /// How the Cue `cue` ends beside its Shots.
    pub fn cue_fit(&self, cue: CueId) -> Result<CueFit, Error> {
        let cue = self.cue(cue).ok_or(Error::CueNotFound { cue })?;
        Ok(self.fit_of(cue))
    }

    /// The fit of every Cue, in their order.
    pub(crate) fn cue_fits(&self) -> Vec<FitOfCue> {
        let fits = self.cues.iter().map(|cue| FitOfCue {
            cue: cue.id,
            fit: self.fit_of(cue),
        });
        fits.collect()
    }

    fn fit_of(&self, cue: &Cue) -> CueFit {
        self.known_fit(cue)
            .unwrap_or_else(|lacks| CueFit::Unknown { lacks })
    }

    fn known_fit(&self, cue: &Cue) -> Result<CueFit, CueLacks> {
        let last = self.last_of(cue.id.into())?.ok_or(CueLacks::Clip)?;
        cue.selected_take.ok_or(CueLacks::Take)?;
        let heard = self.source_media(last.kind, &last.clip.source);
        heard.ok_or(CueLacks::Sound)?;
        let &shot = cue.anchored_shots.last().ok_or(CueLacks::AnchoredShots)?;
        let beside = self.last_of(shot.into())?;
        let beside = beside.ok_or(CueLacks::ShotClip { shot })?;
        let whole = self.whole_length(last.kind, &last.clip.source);
        let left = whole.checked_sub(last.clip.out_point);
        let late_by = last.end.checked_sub(beside.end);
        Ok(CueFit::Known {
            clip: last.clip.id,
            shot_clip: beside.clip.id,
            late_by: late_by.ok_or(CueLacks::ExactTime)?,
            unheard: left.ok_or(CueLacks::ExactTime)?.max(Rational::ZERO),
        })
    }

    /// The last Shot that `cue` is anchored to and when it ends, which is there to
    /// be known before the Cue has a Take. `None` if it isn't on the Timeline.
    pub fn anchored_end(&self, cue: &Cue) -> Option<(ShotId, Rational)> {
        let &shot = cue.anchored_shots.last()?;
        let ending = self.last_of(shot.into()).ok()??;
        Some((shot, ending.end))
    }

    /// The Clip of `owner` that ends last, if any places it. One that nothing is
    /// left of counts only if there is nothing left of the others either.
    fn last_of(&self, owner: Owner) -> Result<Option<Ending<'_>>, CueLacks> {
        let mut endings = Vec::new();
        for (kind, clip) in self.timeline.standing_for(owner) {
            let end = self.media_end(kind, clip).ok_or(CueLacks::ExactTime)?;
            endings.push(Ending { kind, clip, end });
        }
        let last = |ending: &Ending<'_>| (ending.end > ending.clip.start, ending.end);
        Ok(endings.into_iter().max_by_key(last))
    }

    /// When a Clip of `cue` starts if it starts with its first Shot.
    pub(crate) fn start_beside_shots(&self, cue: &Cue) -> Result<Rational, CueLacks> {
        cue.selected_take.ok_or(CueLacks::Take)?;
        let first = cue.anchored_shots.first();
        let &shot = first.ok_or(CueLacks::AnchoredShots)?;
        let clips = self.timeline.standing_for(shot.into()).into_iter();
        let start = clips.map(|(_, clip)| clip.start).min();
        start.ok_or(CueLacks::ShotClip { shot })
    }
}

/// A Clip on a Track of `kind`, and when nothing is left of it.
struct Ending<'a> {
    kind: TrackKind,
    clip: &'a Clip,
    end: Rational,
}

impl Timeline {
    /// The Clips that say where `owner` is: those with its picture or, if there
    /// are none, with its sound.
    fn standing_for(&self, owner: Owner) -> Vec<(TrackKind, &Clip)> {
        let tracks = self.tracks.iter();
        let all = tracks.flat_map(|track| track.clips.iter().map(|clip| (track.kind, clip)));
        let mut clips = Vec::from_iter(all.filter(|(_, clip)| clip.is_of(owner)));
        if clips.iter().any(|(kind, _)| !kind.is_audio()) {
            clips.retain(|(kind, _)| !kind.is_audio());
        }
        clips
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::NodeId;
    use crate::mixing::{ClipSound, TrackSound};
    use crate::storyboard::Shot;
    use crate::take::TakeId;
    use crate::timeline::tests::{audio, cue_with, project, r, take, video};
    use crate::timeline::{ClipSource, Track, TrackId};

    const VIDEO: TrackKind = TrackKind::Video;
    const CUE: CueId = CueId(1);

    /// The Clip `id` of `owner`, from `start` for `length` seconds.
    fn clip(id: u64, owner: impl Into<Owner>, start: i64, length: i64) -> Clip {
        Clip {
            id: ClipId(id),
            source: ClipSource::following(owner),
            start: r(start, 1),
            in_point: Rational::ZERO,
            out_point: r(length, 1),
            linked: None,
            sound: ClipSound::default(),
        }
    }

    /// A Cue of six seconds, anchored to Shot 1, with a video of three seconds,
    /// and `clips` on one Track for each entry.
    fn placed(tracks: Vec<(TrackKind, Vec<Clip>)>) -> Project {
        let mut project = project();
        let mut shot = Shot::new(ShotId(1), "Lighthouse".into());
        take(&mut project, &mut shot, video(r(3, 1)));
        project.storyboard.unplaced.push(shot);
        let cue = cue_with(&mut project, CUE, &[ShotId(1)], audio(r(6, 1)));
        project.cues.push(cue);
        let tracks = tracks.into_iter().zip(1..);
        project.timeline.tracks = Vec::from_iter(tracks.map(|((kind, clips), id)| Track {
            id: TrackId(id),
            kind,
            clips,
        }));
        project
    }

    fn heard() -> TrackKind {
        TrackKind::Audio(TrackSound::default())
    }

    fn known(clip: u64, shot_clip: u64, late_by: i64, unheard: i64) -> CueFit {
        CueFit::Known {
            clip: ClipId(clip),
            shot_clip: ClipId(shot_clip),
            late_by: r(late_by, 1),
            unheard: r(unheard, 1),
        }
    }

    #[test]
    fn the_last_end_of_what_is_placed_more_than_once_counts() {
        let shots = vec![clip(1, ShotId(1), 0, 1), clip(2, ShotId(1), 5, 2)];
        let cues = vec![clip(3, CUE, 0, 2), clip(4, CUE, 2, 4)];

        let project = placed(vec![(VIDEO, shots), (heard(), cues)]);

        assert_eq!(project.cue_fit(CUE), Ok(known(4, 2, -1, 2)));
        let start = project.start_beside_shots(&project.cues[0]);
        assert_eq!(start, Ok(Rational::ZERO), "the first start does");
        let mut cue = project.cues[0].clone();
        cue.selected_take = None;
        let end = project.anchored_end(&cue);
        assert_eq!(end, Some((ShotId(1), r(7, 1))), "it needs no Take");
    }

    #[test]
    fn a_clip_ends_where_its_media_runs_out() {
        // The Shot is seen for 3 s of 5, and the Cue heard for 6 s of 9.
        let shots = vec![clip(1, ShotId(1), 0, 5)];

        let project = placed(vec![(VIDEO, shots), (heard(), vec![clip(2, CUE, 0, 9)])]);

        assert_eq!(project.cue_fit(CUE), Ok(known(2, 1, 3, 0)));
    }

    #[test]
    fn a_clip_that_nothing_is_left_of_does_not_count_beside_one_that_is_heard() {
        let shots = vec![clip(1, ShotId(1), 0, 3)];
        let mut past = clip(3, CUE, 10, 9);
        past.in_point = r(7, 1);

        let cues = vec![clip(2, CUE, 0, 4), past];
        let project = placed(vec![(VIDEO, shots), (heard(), cues)]);

        assert_eq!(project.cue_fit(CUE), Ok(known(2, 1, 1, 2)));
    }

    #[test]
    fn a_clip_that_names_a_node_its_take_has_nothing_of_has_no_fit() {
        let mut silent = clip(2, CUE, 0, 6);
        silent.source = ClipSource::Cue {
            cue: CUE,
            pinned_take: None,
            output: Some(NodeId(9)),
        };
        let shots = vec![clip(1, ShotId(1), 0, 3)];

        let project = placed(vec![(VIDEO, shots), (heard(), vec![silent])]);

        let lacks = CueLacks::Sound;
        assert_eq!(project.cue_fit(CUE), Ok(CueFit::Unknown { lacks }));
    }

    #[test]
    fn times_that_cannot_be_held_exactly_are_said_to_be_so() {
        let mut fine = clip(2, CUE, 0, 6);
        fine.start = r(1, 4_294_967_291);
        let mut shot = clip(1, ShotId(1), 0, 3);
        shot.start = r(1, 4_294_967_279);

        let project = placed(vec![(VIDEO, vec![shot]), (heard(), vec![fine])]);

        let lacks = CueLacks::ExactTime;
        assert_eq!(project.cue_fit(CUE), Ok(CueFit::Unknown { lacks }));
        let fits = project.cue_fits();
        assert_eq!(fits.len(), 1, "a snapshot has it too");
    }

    #[test]
    fn the_sound_of_a_shot_stands_for_it_only_without_its_picture() {
        let cue = (heard(), vec![clip(1, CUE, 0, 6)]);
        let sound = (heard(), vec![clip(2, ShotId(1), 1, 9)]);
        let picture = (VIDEO, vec![clip(3, ShotId(1), 0, 2)]);

        let alone = placed(vec![cue.clone(), sound.clone()]);
        let both = placed(vec![cue, sound, picture]);

        // Nobody has measured the sound, so its Clip ends where it says.
        assert_eq!(alone.cue_fit(CUE), Ok(known(1, 2, -4, 0)));
        let start = alone.start_beside_shots(&alone.cues[0]);
        assert_eq!(start, Ok(r(1, 1)));
        assert_eq!(both.cue_fit(CUE), Ok(known(1, 3, 4, 0)));
    }

    #[test]
    fn a_pinned_take_is_the_one_that_counts() {
        let mut project = placed(vec![
            (VIDEO, vec![clip(1, ShotId(1), 0, 3)]),
            (heard(), vec![clip(2, CUE, 0, 6)]),
        ]);
        let first = project.cues[0].selected_take;
        let other = cue_with(&mut project, CUE, &[], audio(r(2, 1)));
        project.cues[0].takes.extend(other.takes);
        project.cues[0].selected_take = other.selected_take;
        assert_eq!(project.cue_fit(CUE), Ok(known(2, 1, -1, 0)));

        let ClipSource::Cue { pinned_take, .. } = &mut project.timeline.tracks[1].clips[0].source
        else {
            panic!("it is the Cue's");
        };
        *pinned_take = first;

        assert_ne!(first, None::<TakeId>);
        assert_eq!(project.cue_fit(CUE), Ok(known(2, 1, 3, 0)));
    }

    #[test]
    fn a_cue_that_is_not_there_has_no_fit() {
        let missing = CueId(7);
        let fit = project().cue_fit(missing);
        assert_eq!(fit, Err(Error::CueNotFound { cue: missing }));
    }
}
