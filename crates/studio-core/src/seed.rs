//! Seeding the Timeline from the Storyboard: the first cut a creator gets in
//! one command. What it places follows from the project alone; `edit` turns
//! it into one reversible edit.

use crate::cue::{Cue, CueId};
use crate::cue_fit::WhyUnplaced;
use crate::error::Error;
use crate::mixing::TrackSound;
use crate::model::Project;
use crate::storyboard::ShotId;
use crate::time::Rational;
use crate::timeline::{ClipSource, TrackId, TrackKind};

/// What seeding the Timeline does.
pub(crate) struct Seeding {
    /// The Track the Clips go on; `None` for a new video Track.
    pub(crate) track: Option<TrackId>,
    /// The Shots to place, in Storyboard order.
    pub(crate) clips: Vec<SeededClip>,
    /// The Shots that would be placed but have no Take, or one that holds
    /// only audio, in Storyboard order.
    pub(crate) skipped: Vec<ShotId>,
    /// Those of `skipped` whose selected Take holds only audio.
    pub(crate) audio_only: Vec<ShotId>,
}

/// One Clip to place: all of a Shot's selected Take.
pub(crate) struct SeededClip {
    pub(crate) shot: ShotId,
    pub(crate) start: Rational,
    pub(crate) out_point: Rational,
}

/// Where the Clip of a Cue goes.
pub(crate) struct SeededCue {
    pub(crate) start: Rational,
    pub(crate) out_point: Rational,
}

impl Project {
    /// What seeding `onto`, or without it the first video Track, does: every
    /// Shot in a Scene that has a selected Take with a picture and no Clip
    /// on any video Track, end to end after the Track's last Clip, in
    /// Storyboard order.
    pub(crate) fn seeding(&self, onto: Option<TrackId>) -> Result<Seeding, Error> {
        let tracks = &self.timeline.tracks;
        let track = match onto {
            Some(id) => Some(
                tracks
                    .iter()
                    .find(|t| t.id == id)
                    .ok_or(Error::TrackNotFound { track: id })?,
            ),
            None => tracks.iter().find(|t| t.kind == TrackKind::Video),
        };
        if let Some(track) = track.filter(|track| track.kind.is_audio()) {
            return Err(Error::TrackIsAudio { track: track.id });
        }
        let too_long = || Error::InvalidArgument {
            reason: "the Timeline is too long to seed in exact time".to_owned(),
        };
        let mut next = match track.and_then(|track| track.clips.last()) {
            Some(last) => last.end().ok_or_else(too_long)?,
            None => Rational::ZERO,
        };
        let mut seeding = Seeding {
            track: track.map(|t| t.id),
            clips: Vec::new(),
            skipped: Vec::new(),
            audio_only: Vec::new(),
        };
        let shots = self.storyboard.scenes.iter().flat_map(|scene| &scene.shots);
        for shot in shots.filter(|shot| !self.timeline.shows(shot.id)) {
            let source = ClipSource::following(shot.id);
            let picture = self.picture(&source);
            if !matches!(picture, Ok(Some(_))) {
                seeding.skipped.push(shot.id);
                if picture.is_err() {
                    seeding.audio_only.push(shot.id);
                }
                continue;
            }
            let out_point = self.whole_length(TrackKind::Video, &source);
            seeding.clips.push(SeededClip {
                shot: shot.id,
                start: next,
                out_point,
            });
            next = next.checked_add(out_point).ok_or_else(too_long)?;
        }
        Ok(seeding)
    }

    /// The Cues that no Clip places, in their order, each with the Clip that
    /// seeding adds for it, once the Shots are placed: all of its selected Take,
    /// from where its first anchored Shot starts.
    pub(crate) fn cues_to_seed(&self) -> Vec<(CueId, Result<SeededCue, WhyUnplaced>)> {
        let is_placed = |cue: &&Cue| self.timeline.clips().any(|clip| clip.is_of(cue.id.into()));
        let cues = self.cues.iter().filter(|cue| !is_placed(cue));
        let seeded = cues.map(|cue| {
            let audio = TrackKind::Audio(TrackSound::default());
            let start = self.start_beside_shots(cue).map(|start| SeededCue {
                start,
                out_point: self.whole_length(audio, &ClipSource::following(cue.id)),
            });
            (cue.id, start)
        });
        seeded.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{Change, Edit, Report};
    use crate::mixing::ClipSound;
    use crate::model::State;
    use crate::storyboard::{Scene, SceneId, Shot};
    use crate::timeline::tests::{asset, audio, project, r, still, take, take_of, video};
    use crate::timeline::{Clip, ClipId, Track};

    /// Adds a Scene of Shots, one for each entry of `takes`: with a selected
    /// Take that long, or with none.
    fn scene(project: &mut Project, takes: &[Option<Rational>]) -> Vec<ShotId> {
        let scene = SceneId(project.storyboard.scenes.len() as u64 + 1);
        let mut shots = Vec::new();
        for &duration in takes {
            let id = ShotId(project.storyboard.shots().count() as u64 + 1 + shots.len() as u64);
            let mut shot = Shot::new(id, format!("Shot {id}"));
            if let Some(duration) = duration {
                take(project, &mut shot, video(duration));
            }
            shots.push(shot);
        }
        let ids = shots.iter().map(|shot| shot.id).collect();
        let mut added = Scene::new(scene, format!("Scene {scene}"));
        added.shots = shots;
        project.storyboard.scenes.push(added);
        ids
    }

    /// Seeds `state`, returning what it placed and skipped and the edit that
    /// reverts it.
    fn seed(state: &mut State, onto: Option<TrackId>) -> (Vec<ClipId>, Vec<ShotId>, Edit) {
        let change = Change::SeedTimeline { track: onto };
        let (edit, reply) = change.into_edit(state).unwrap();
        let inverse = edit.apply(&mut state.project).unwrap();
        match reply {
            Some(Report::Seeded {
                placed, skipped, ..
            }) => (placed, skipped, inverse),
            _ => panic!("seeding says what it placed"),
        }
    }

    /// Each Clip of `track` as its Shot, start and out point.
    fn placed(state: &State, track: usize) -> Vec<(u64, Rational, Rational)> {
        state.project.timeline.tracks[track]
            .clips
            .iter()
            .map(|clip| match clip.source {
                ClipSource::Shot {
                    shot,
                    pinned_take: None,
                    output: None,
                } => (shot.0, clip.start, clip.out_point),
                _ => panic!("a seeded Clip follows a Shot"),
            })
            .collect()
    }

    #[test]
    fn shots_go_end_to_end_in_storyboard_order_each_as_long_as_its_take() {
        let mut project = project();
        scene(&mut project, &[Some(r(1, 2)), Some(r(2, 1))]);
        scene(&mut project, &[Some(r(3, 4))]);
        // Scenes are read in their order, not the order they were made.
        project.storyboard.scenes.reverse();
        let mut state = State::new(project);

        let (clips, skipped, _) = seed(&mut state, None);

        assert_eq!(clips.len(), 3);
        assert!(skipped.is_empty());
        assert_eq!(
            placed(&state, 0),
            [
                (3, r(0, 1), r(3, 4)),
                (1, r(3, 4), r(1, 2)),
                (2, r(5, 4), r(2, 1)),
            ]
        );
    }

    #[test]
    fn shots_without_a_take_are_skipped_and_unplaced_shots_are_left_alone() {
        let mut project = project();
        let shots = scene(&mut project, &[None, Some(r(1, 1)), None]);
        let mut unplaced = Shot::new(ShotId(9), "aside".into());
        take(&mut project, &mut unplaced, video(r(1, 1)));
        project.storyboard.unplaced.push(unplaced);
        let mut state = State::new(project);

        let (clips, skipped, _) = seed(&mut state, None);

        assert_eq!(clips.len(), 1);
        assert_eq!(skipped, [shots[0], shots[2]]);
        assert_eq!(placed(&state, 0), [(2, r(0, 1), r(1, 1))]);
    }

    #[test]
    fn a_shot_whose_take_is_only_audio_is_skipped_and_named_as_such() {
        let mut project = project();
        scene(&mut project, &[None, None, None]);
        let mut shots = std::mem::take(&mut project.storyboard.scenes[0].shots);
        take(&mut project, &mut shots[1], audio(r(1, 1)));
        take_of(
            &mut project,
            &mut shots[2],
            [audio(r(9, 1)), video(r(2, 1))],
        );
        project.storyboard.scenes[0].shots = shots;

        let seeding = project.seeding(None).unwrap();

        assert_eq!(seeding.skipped, [ShotId(1), ShotId(2)]);
        assert_eq!(seeding.audio_only, [ShotId(2)], "Shot 1 has no Take");
        let placed: Vec<_> = seeding
            .clips
            .iter()
            .map(|clip| (clip.shot, clip.out_point))
            .collect();
        assert_eq!(placed, [(ShotId(3), r(2, 1))], "as long as its picture");
    }

    #[test]
    fn a_shot_whose_sound_alone_is_placed_still_gets_its_picture() {
        let mut project = project();
        let shots = scene(&mut project, &[Some(r(1, 1))]);
        project.timeline.tracks.push(Track {
            id: TrackId(9),
            kind: TrackKind::Audio(TrackSound::default()),
            clips: vec![Clip {
                id: ClipId(9),
                source: ClipSource::following(shots[0]),
                start: Rational::ZERO,
                in_point: Rational::ZERO,
                out_point: r(1, 1),
                sound: ClipSound::default(),
                linked: None,
            }],
        });

        let seeding = project.seeding(None).unwrap();

        assert_eq!(seeding.track, None, "the audio Track isn't for it");
        assert_eq!(seeding.clips.len(), 1);
    }

    /// Its Cue has a Take of a second, and starts with the Shot, at 0.
    #[test]
    fn a_cue_goes_on_the_first_audio_track_with_room() {
        let mut project = project();
        let shots = scene(&mut project, &[Some(r(2, 1))]);
        let mut aside = Shot::new(ShotId(9), "aside".into());
        take(&mut project, &mut aside, audio(r(1, 1)));
        let mut cue = Cue::new(CueId(1), "Narration".into());
        cue.anchored_shots = shots;
        (cue.takes, cue.selected_take) = (aside.takes, aside.selected_take);
        project.cues.push(cue);
        let music = asset(&mut project, audio(r(9, 1)));
        let track = |id, clips| Track {
            id: TrackId(id),
            kind: TrackKind::Audio(TrackSound::default()),
            clips,
        };
        let taken = Clip {
            id: ClipId(9),
            source: ClipSource::Asset { asset: music },
            start: r(1, 2),
            in_point: Rational::ZERO,
            out_point: r(1, 1),
            sound: ClipSound::default(),
            linked: None,
        };
        project.timeline.tracks = vec![track(8, vec![taken]), track(9, Vec::new())];
        let mut state = State::new(project);
        state.next_ids = state.next_ids.past(&state.project);

        seed(&mut state, None);

        let tracks = &state.project.timeline.tracks;
        assert_eq!(tracks.len(), 3, "and one of pictures is added");
        let [clip] = &tracks[1].clips[..] else {
            panic!("expected one Clip, got {:?}", tracks[1].clips);
        };
        assert_eq!(clip.source, ClipSource::following(CueId(1)));
        assert_eq!((clip.start, clip.out_point), (Rational::ZERO, r(1, 1)));
    }

    #[test]
    fn a_video_whose_sound_nobody_has_measured_is_named_as_such() {
        let mut project = project();
        scene(&mut project, &[Some(r(1, 1)), None]);
        let mut state = State::new(project);
        let change = Change::SeedTimeline { track: None };

        let (edit, report) = change.into_edit(&mut state).unwrap();

        edit.apply(&mut state.project).unwrap();
        let Some(Report::Seeded {
            placed, unmeasured, ..
        }) = report
        else {
            panic!("seeding says what it placed");
        };
        assert_eq!((placed.len(), &unmeasured), (1, &placed));
        let clip = placed[0];
        let refused = Change::AddClipSound { clip }.into_edit(&mut state).err();
        assert_eq!(refused, Some(Error::SoundUnmeasured { clip }));
    }

    #[test]
    fn a_still_take_is_placed_for_five_seconds() {
        let mut project = project();
        scene(&mut project, &[None]);
        let mut shot = project.storyboard.scenes[0].shots.remove(0);
        take(&mut project, &mut shot, still());
        project.storyboard.scenes[0].shots.push(shot);
        let mut state = State::new(project);

        seed(&mut state, None);

        assert_eq!(placed(&state, 0), [(1, r(0, 1), r(5, 1))]);
    }

    #[test]
    fn seeding_twice_adds_nothing() {
        let mut project = project();
        scene(&mut project, &[Some(r(1, 1)), None]);
        let mut state = State::new(project);
        seed(&mut state, None);
        let once = state.project.clone();

        let (clips, skipped, inverse) = seed(&mut state, None);

        assert!(clips.is_empty());
        assert_eq!(skipped, [ShotId(2)]);
        assert!(inverse.changes_nothing());
        assert_eq!(state.project, once);
    }

    #[test]
    fn it_goes_on_the_first_video_track_after_its_last_clip_and_skips_shots_on_any_track() {
        let mut project = project();
        scene(&mut project, &[Some(r(1, 1)), Some(r(1, 1))]);
        let clip = |id, shot, start| Clip {
            id: ClipId(id),
            source: ClipSource::Shot {
                shot: ShotId(shot),
                pinned_take: None,
                output: None,
            },
            start,
            in_point: r(0, 1),
            out_point: r(1, 1),
            sound: ClipSound::default(),
            linked: None,
        };
        let track = |id, clips| Track {
            id: TrackId(id),
            kind: TrackKind::Video,
            clips,
        };
        // Shot 1 is already on the upper Track; the lower one holds a gap
        // and then a Clip that ends at 8 s.
        project.timeline.tracks = vec![
            track(1, vec![clip(1, 9, r(7, 1))]),
            track(2, vec![clip(2, 1, r(20, 1))]),
        ];
        let mut state = State::new(project);
        state.next_ids = state.next_ids.past(&state.project);

        seed(&mut state, None);

        assert_eq!(state.project.timeline.tracks.len(), 2);
        assert_eq!(
            placed(&state, 0),
            [(9, r(7, 1), r(1, 1)), (2, r(8, 1), r(1, 1))]
        );
    }

    #[test]
    fn it_goes_on_the_track_named_and_refuses_one_that_is_not_there() {
        let mut project = project();
        scene(&mut project, &[Some(r(1, 1))]);
        project.timeline.tracks = vec![
            Track {
                id: TrackId(1),
                kind: TrackKind::Video,
                clips: Vec::new(),
            },
            Track {
                id: TrackId(2),
                kind: TrackKind::Video,
                clips: Vec::new(),
            },
        ];
        let mut state = State::new(project);
        state.next_ids = state.next_ids.past(&state.project);

        let refused = Change::SeedTimeline {
            track: Some(TrackId(7)),
        }
        .into_edit(&mut state);
        assert!(matches!(
            refused,
            Err(Error::TrackNotFound { track: TrackId(7) })
        ));
        seed(&mut state, Some(TrackId(2)));

        assert!(placed(&state, 0).is_empty());
        assert_eq!(placed(&state, 1), [(1, r(0, 1), r(1, 1))]);
    }

    #[test]
    fn one_revert_takes_back_the_clips_and_the_track_it_added() {
        let mut project = project();
        scene(&mut project, &[Some(r(1, 1)), Some(r(2, 1))]);
        let before = project.clone();
        let mut state = State::new(project);
        let (_, _, inverse) = seed(&mut state, None);
        let after = state.project.clone();

        let redo = inverse.apply(&mut state.project).unwrap();
        assert_eq!(state.project, before);
        redo.apply(&mut state.project).unwrap();
        assert_eq!(state.project, after);
    }
}
