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
        /// How much later the Cue ends than that Shot, in seconds: negative if
        /// it ends sooner.
        late_by: Rational,
        /// How much of the end of its Take, in seconds, isn't heard as the Clip
        /// stops before it: so after a longer Take was selected.
        unheard: Rational,
    },
    /// It takes more on the Timeline to say.
    Unknown {
        #[serde(flatten)]
        why: WhyUnplaced,
    },
}

/// What a Cue needs, but lacks, to go beside its Shots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "why", rename_all = "snake_case")]
pub enum WhyUnplaced {
    /// No Clip places the Cue.
    CueNotPlaced,
    /// The Cue has no Take.
    NoTake,
    /// The Cue is anchored to no Shot.
    NoAnchoredShots,
    /// No Clip places `shot`, the first of the Cue's Shots where it is to
    /// start, or the last where it is to end.
    ShotNotPlaced { shot: ShotId },
}

/// A Cue that seeding didn't place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UnplacedCue {
    pub cue: CueId,
    #[serde(flatten)]
    pub why: WhyUnplaced,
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
        match self.ends_of(cue) {
            Err(why) => Ok(CueFit::Unknown { why }),
            Ok([(clip, end), (shot_clip, shot_end)]) => {
                let too_fine = || Error::InvalidArgument {
                    reason: format!("the fit of Cue {} doesn't fit in exact time", cue.id),
                };
                let (track, placed) = (self.timeline.clip(clip)).ok_or_else(too_fine)?;
                let track = self.timeline.track(track)?.kind;
                let whole = self.whole_length(track, &placed.source);
                let left = whole.checked_sub(placed.out_point).ok_or_else(too_fine)?;
                Ok(CueFit::Known {
                    clip,
                    shot_clip,
                    late_by: end.checked_sub(shot_end).ok_or_else(too_fine)?,
                    unheard: left.max(Rational::ZERO),
                })
            }
        }
    }

    /// The fit of every Cue, in their order.
    pub(crate) fn cue_fits(&self) -> Vec<FitOfCue> {
        let fits = self.cues.iter().filter_map(|cue| {
            let fit = self.cue_fit(cue.id).ok()?;
            Some(FitOfCue { cue: cue.id, fit })
        });
        fits.collect()
    }

    /// The Clips of `cue` and of its last Shot that end last, each with when.
    fn ends_of(&self, cue: &Cue) -> Result<[(ClipId, Rational); 2], WhyUnplaced> {
        let placed = self.last_end(cue.id.into());
        let placed = placed.ok_or(WhyUnplaced::CueNotPlaced)?;
        cue.selected_take.ok_or(WhyUnplaced::NoTake)?;
        let last = cue.anchored_shots.last();
        let &shot = last.ok_or(WhyUnplaced::NoAnchoredShots)?;
        let beside = self.last_end(shot.into());
        Ok([placed, beside.ok_or(WhyUnplaced::ShotNotPlaced { shot })?])
    }

    fn last_end(&self, owner: Owner) -> Option<(ClipId, Rational)> {
        let clips = self.timeline.standing_for(owner).into_iter();
        let ends = clips.filter_map(|(kind, clip)| Some((clip.id, self.media_end(kind, clip)?)));
        ends.max_by_key(|&(_, end)| end)
    }

    /// When a Clip of `cue` starts if it starts with its first Shot.
    pub(crate) fn start_beside_shots(&self, cue: &Cue) -> Result<Rational, WhyUnplaced> {
        cue.selected_take.ok_or(WhyUnplaced::NoTake)?;
        let first = cue.anchored_shots.first();
        let &shot = first.ok_or(WhyUnplaced::NoAnchoredShots)?;
        let clips = self.timeline.standing_for(shot.into()).into_iter();
        let start = clips.map(|(_, clip)| clip.start).min();
        start.ok_or(WhyUnplaced::ShotNotPlaced { shot })
    }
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
    use crate::mixing::{ClipSound, TrackSound};
    use crate::storyboard::Shot;
    use crate::take::TakeId;
    use crate::timeline::tests::{audio, project, r, take, video};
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
        let mut aside = Shot::new(ShotId(2), "aside".into());
        take(&mut project, &mut aside, audio(r(6, 1)));
        let mut cue = Cue::new(CUE, "Narration".into());
        cue.anchored_shots = vec![ShotId(1)];
        (cue.takes, cue.selected_take) = (aside.takes, aside.selected_take);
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
    }

    #[test]
    fn a_clip_ends_where_its_media_runs_out() {
        // The Shot is seen for 3 s of 5, and the Cue heard for 6 s of 9.
        let shots = vec![clip(1, ShotId(1), 0, 5)];

        let project = placed(vec![(VIDEO, shots), (heard(), vec![clip(2, CUE, 0, 9)])]);

        assert_eq!(project.cue_fit(CUE), Ok(known(2, 1, 3, 0)));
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
        let mut other = Shot::new(ShotId(9), "aside".into());
        take(&mut project, &mut other, audio(r(2, 1)));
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
