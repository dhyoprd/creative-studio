//! Ticket #257: a picture and its sound, linked on the Timeline. Everything is
//! asked for through the Command/Event API.

mod common;

use common::heard_timeline::{Bench, STEREO, asset, at, ended};
use studio_core::api::{Command, Reply};
use studio_core::{
    AssetId, Clip, ClipId, ClipSound, ClipSource, Error, ParamValue, Rational, ShotId, TakeId,
    Timeline, TrackId, TrackKind,
};

const VIDEO: TrackKind = TrackKind::Video;

/// Of 48,000 samples a second.
const SECOND: i64 = 48_000;

struct Pair {
    picture: ClipId,
    sound: ClipId,
}

impl Bench {
    /// A video of a second with sound.
    fn talking(&self) -> AssetId {
        self.import("counter-sound.webm")
    }

    /// Places the first second of `source` at a sample.
    fn place_with_sound(
        &self,
        track: TrackId,
        source: ClipSource,
        start: i64,
    ) -> Result<(ClipId, Option<ClipId>), Error> {
        let whole = (Rational::ZERO, Rational::whole(1));
        self.place_asking(track, source, at(start), whole, true)
    }

    fn try_move(&self, clip: ClipId, track: Option<TrackId>, start: i64) -> Result<(), Error> {
        self.root.apply(Command::MoveClip {
            project: self.project,
            clip,
            track,
            start: at(start),
        })?;
        Ok(())
    }

    fn trim(&self, clip: ClipId, in_point: i64, out_point: i64) -> Result<(), Error> {
        self.root.apply(Command::TrimClip {
            project: self.project,
            clip,
            in_point: at(in_point),
            out_point: at(out_point),
        })?;
        Ok(())
    }

    fn pin(&self, clip: ClipId, take: Option<TakeId>) -> Result<(), Error> {
        self.root.apply(Command::PinClip {
            project: self.project,
            clip,
            take,
        })?;
        Ok(())
    }

    fn pair(&self, track: TrackId, source: ClipSource, start: i64) -> Pair {
        let (picture, sound) = self.place_with_sound(track, source, start).unwrap();
        let sound = sound.expect("it has sound");
        Pair { picture, sound }
    }

    /// `clip` and which Track from the bottom it is on.
    fn on(&self, clip: ClipId) -> (usize, Clip) {
        let timeline = self.timeline();
        let (track, clip) = timeline.clip(clip).expect("the Clip");
        let index = timeline.tracks.iter().position(|on| on.id == track);
        (index.unwrap(), clip.clone())
    }

    /// What seeding placed, of pictures and of sounds, and the Shots of which
    /// it says that they are only audio.
    fn seed(&self) -> (Vec<ClipId>, Vec<ClipId>, Vec<ShotId>) {
        let seed = Command::SeedTimeline {
            project: self.project,
            track: None,
        };
        match self.root.send(seed) {
            Ok(Reply::TimelineSeeded {
                placed,
                sounds,
                audio_only,
                ..
            }) => (placed, sounds, audio_only),
            other => panic!("expected TimelineSeeded, got {other:?}"),
        }
    }

    /// Puts `shots` into a Scene, as only those are seeded.
    fn put_in_a_scene(&self, shots: &[ShotId]) {
        let project = self.project;
        let scene = self.root.create_scene(project, "Harbour").unwrap();
        for &shot in shots {
            let moved = Command::MoveShot {
                project,
                shot,
                scene: Some(scene),
                index: None,
            };
            self.root.apply(moved).unwrap();
        }
    }

    fn link(&self, picture: ClipId, sound: ClipId) -> Result<(), Error> {
        let project = self.project;
        self.root.apply(Command::LinkClips {
            project,
            picture,
            sound,
        })?;
        Ok(())
    }
}

/// Undoes the last command, which leaves `before`, and does it again, which
/// leaves what there is now.
fn is_one_step(bench: &Bench, before: &Timeline) {
    let project = bench.project;
    let after = bench.timeline();
    assert_ne!(&after, before);
    bench.root.undo(project).unwrap();
    assert_eq!(&bench.timeline(), before);
    bench.root.apply(Command::Redo { project }).unwrap();
    assert_eq!(bench.timeline(), after);
}

#[test]
fn a_picture_is_placed_with_its_sound_where_there_is_room() {
    let bench = Bench::new();
    let talking = bench.talking();
    let pictures = bench.add_track(VIDEO);
    let empty = bench.timeline();

    // There is no audio Track yet.
    let first = bench.pair(pictures, asset(talking), 0);
    is_one_step(&bench, &empty);
    let (track, sound) = bench.on(first.sound);
    let (seen_on, picture) = bench.on(first.picture);
    assert_eq!((seen_on, track), (0, 1));
    assert_eq!(picture.linked, Some(first.sound));
    let linked = Some(first.picture);
    let id = first.sound;
    assert_eq!(
        sound,
        Clip {
            id,
            linked,
            ..picture
        }
    );
    let video = &bench.timeline().tracks[1].kind;
    assert_eq!(*video, STEREO);

    // The first audio Track is taken from 0.5 s to 1.5 s, the next has room.
    let others = bench.add_track(STEREO);
    let steady = bench.steady("steady.wav", 0.25, 48_000);
    let half = (Rational::ZERO, at(SECOND / 2));
    bench.place(others, asset(steady), at(0), half).unwrap();
    let above = bench.add_track(VIDEO);
    let second = bench.pair(above, asset(talking), SECOND / 2);
    assert_eq!(bench.on(second.sound).0, 2);
    // Neither has room from 0.25 s on.
    let top = bench.add_track(VIDEO);
    let third = bench.pair(top, asset(talking), SECOND / 4);
    assert_eq!(bench.on(third.sound).0, 5);
    assert_eq!(bench.timeline().tracks.len(), 6);

    // It is heard.
    let (_, events) = bench.play();
    bench.device.play(72_000);
    let heard = bench.device.take_played();
    assert!(heard.iter().any(|&sample| sample.abs() > 0.25));
    ended(&events);
}

#[test]
fn what_has_no_sound_or_is_only_sound_is_placed_alone() {
    let bench = Bench::new();
    let (pictures, sounds) = (bench.add_track(VIDEO), bench.add_track(STEREO));
    let mute = bench.import("counter-vp9.webm");
    let unmade = bench.root.create_shot(bench.project, None, "Unmade");
    let unmade = ClipSource::following(unmade.unwrap());
    let talking = bench.talking();
    for (track, source, start) in [
        (pictures, asset(mute), 0),
        (pictures, unmade, SECOND),
        (sounds, asset(talking), 0),
    ] {
        let (clip, sound) = bench.place_with_sound(track, source, start).unwrap();
        assert_eq!((sound, bench.on(clip).1.linked), (None, None));
    }
    // Nobody asked for its sound, as in a project from before M5.
    let whole = (Rational::ZERO, Rational::whole(1));
    let clip = bench.place(pictures, asset(talking), at(2 * SECOND), whole);
    let clip = clip.unwrap();
    assert_eq!(bench.on(clip).1.linked, None);
    let clips = |track: usize| bench.timeline().tracks[track].clips.len();
    assert_eq!((clips(0), clips(1)), (3, 1));

    let project = bench.project;
    let add = |clip| bench.root.send(Command::AddClipSound { project, clip });
    let before = bench.timeline();
    let Ok(Reply::ClipPlaced { clip: sound, .. }) = add(clip) else {
        panic!("expected ClipPlaced");
    };
    is_one_step(&bench, &before);
    let (track, placed) = bench.on(sound);
    let (_, picture) = bench.on(clip);
    assert_eq!((track, placed.start), (1, picture.start));
    assert_eq!((placed.linked, picture.linked), (Some(clip), Some(sound)));

    assert_eq!(add(clip), Err(Error::ClipIsLinked { clip }));
    let is_audio = Err(Error::TrackIsAudio { track: sounds });
    assert_eq!(add(sound), is_audio);
    let [silent, unmade, _] = &before.tracks[0].clips[..] else {
        panic!("expected three Clips");
    };
    assert_eq!(add(silent.id), Err(Error::AssetIsSilent { asset: mute }));
    let nothing = Err(Error::ClipHasNoMedia { clip: unmade.id });
    assert_eq!(add(unmade.id), nothing);
}

#[test]
fn what_is_done_to_one_of_two_linked_clips_is_done_to_both() {
    let bench = Bench::new();
    let (root, project) = (&bench.root, bench.project);
    let pictures = bench.add_track(VIDEO);
    let above = bench.add_track(VIDEO);
    let source = asset(bench.talking());
    let Pair { picture, sound } = bench.pair(pictures, source, SECOND);
    let both = || [bench.on(picture), bench.on(sound)];

    for clip in [picture, sound] {
        let before = bench.timeline();
        let start = SECOND + 7 * clip.0 as i64;
        bench.try_move(clip, None, start).unwrap();
        is_one_step(&bench, &before);
        assert_eq!(both().map(|(_, clip)| clip.start), [at(start); 2]);

        let before = bench.timeline();
        let (in_point, out_point) = (clip.0 as i64, 40_000 + clip.0 as i64);
        bench.trim(clip, in_point, out_point).unwrap();
        is_one_step(&bench, &before);
        let trimmed = both().map(|(_, clip)| (clip.in_point, clip.out_point));
        assert_eq!(trimmed, [(at(in_point), at(out_point)); 2]);
    }

    // To another Track it goes alone, and the other keeps its own.
    bench.try_move(picture, Some(above), 3).unwrap();
    let places = both().map(|(track, clip)| (track, clip.start));
    assert_eq!(places, [(1, at(3)), (2, at(3))]);

    // How it sounds is its own.
    let seen = bench.on(picture);
    bench.fade(sound, [Some(100), Some(200), None]).unwrap();
    assert_eq!(bench.on(picture), seen);
    assert_eq!(seen.1.sound, ClipSound::default());

    for clip in [picture, sound] {
        let before = bench.timeline();
        root.apply(Command::RemoveClip { project, clip }).unwrap();
        assert!(bench.timeline().tracks.iter().all(|on| on.clips.is_empty()));
        is_one_step(&bench, &before);
        root.undo(project).unwrap();
        assert_eq!(bench.timeline(), before);
    }
}

#[test]
fn an_edit_that_the_linked_clip_cannot_follow_changes_neither() {
    let bench = Bench::new();
    let (root, project) = (&bench.root, bench.project);
    let pictures = bench.add_track(VIDEO);
    let talking = bench.talking();
    let steady = bench.steady("steady.wav", 0.25, 48_000);
    let Pair { picture, sound } = bench.pair(pictures, asset(talking), 0);
    let sounds = bench.timeline().tracks[1].id;
    let whole = (Rational::ZERO, Rational::whole(1));
    let start = at(2 * SECOND);
    let blocker = bench.place(sounds, asset(steady), start, whole).unwrap();
    // The two don't start alike any more, but stay as far apart as they are.
    root.apply(Command::UnlinkClip {
        project,
        clip: sound,
    })
    .unwrap();
    bench.move_to(picture, 100);
    bench.link(picture, sound).unwrap();
    let before = root.snapshot(project);

    let to = |clip, start| bench.try_move(clip, None, start);
    let in_the_way = Err(Error::ClipOverlap { clip: blocker });
    assert_eq!(to(picture, SECOND + 101), in_the_way);
    let stays = |refused: Result<_, Error>| {
        let Err(Error::LinkedClipStays { clip, reason }) = refused else {
            panic!("expected the linked Clip to stay, got {refused:?}");
        };
        assert_eq!(clip, sound);
        reason
    };
    let reason = stays(to(picture, 99));
    assert!(reason.contains("before 0"), "{reason}");
    // What is wrong with the picture itself isn't put down to its sound.
    let (invalid, wrong_track) = (
        [to(picture, -1), bench.trim(picture, 9, 9)],
        bench.try_move(picture, Some(sounds), 0),
    );
    for refused in invalid {
        let is_own = matches!(refused, Err(Error::InvalidArgument { .. }));
        assert!(is_own, "{refused:?}");
    }
    assert_eq!(wrong_track, Err(Error::TrackIsAudio { track: sounds }));
    // Nor can the sound go where the picture can't.
    let further = bench.pair(pictures, asset(talking), 5 * SECOND);
    let onto_picture = to(sound, 5 * SECOND);
    let in_its_way = Err(Error::ClipOverlap {
        clip: further.sound,
    });
    assert_eq!(onto_picture, in_its_way);
    root.undo(project).unwrap();
    let away = bench.place(pictures, asset(talking), at(5 * SECOND), whole);
    let in_its_way = Err(Error::ClipOverlap {
        clip: away.unwrap(),
    });
    assert_eq!(to(sound, 5 * SECOND), in_its_way);
    root.undo(project).unwrap();
    assert_eq!(root.snapshot(project).project, before.project);
    // As far as it goes.
    to(picture, SECOND + 100).unwrap();
    assert_eq!(bench.on(sound).1.start, at(SECOND));
    root.undo(project).unwrap();
    // The picture has room and media for that, and the sound hasn't the room.
    bench.trim(picture, 0, SECOND / 2).unwrap();
    to(picture, SECOND * 3 / 2 + 100).unwrap();
    assert_eq!(bench.trim(picture, 0, SECOND / 2 + 1), in_the_way);
    root.undo(project).unwrap();
    root.undo(project).unwrap();
    assert_eq!(root.snapshot(project).project, before.project);
}

/// A Shot with a Take that has sound, and one after it that is only a picture.
fn spoken_then_silent(bench: &Bench) -> (ShotId, [TakeId; 2]) {
    let (shot, spoken, nodes) = bench.take_of(&[bench.talking()]);
    let value = Some(ParamValue::Asset(bench.import("counter-vp9.webm")));
    let set = Command::SetParam {
        project: bench.project,
        owner: shot.into(),
        node: nodes[0],
        name: "asset".to_owned(),
        value,
    };
    bench.root.apply(set).unwrap();
    (shot, [spoken, bench.run(shot)])
}

#[test]
fn linked_clips_of_a_shot_are_pinned_together() {
    let bench = Bench::new();
    let (root, project) = (&bench.root, bench.project);
    let (shot, [spoken, silent]) = spoken_then_silent(&bench);
    root.apply(Command::SelectTake {
        project,
        owner: shot.into(),
        take: spoken,
    })
    .unwrap();
    let pictures = bench.add_track(VIDEO);
    let Pair { picture, sound } = bench.pair(pictures, ClipSource::following(shot), 0);
    let pin = |clip, take| bench.pin(clip, take);
    let pinned = |clip| match bench.on(clip).1.source {
        ClipSource::Shot { pinned_take, .. } | ClipSource::Cue { pinned_take, .. } => pinned_take,
        ClipSource::Asset { .. } => None,
    };

    let before = bench.timeline();
    pin(picture, Some(spoken)).unwrap();
    is_one_step(&bench, &before);
    assert_eq!([picture, sound].map(pinned), [Some(spoken); 2]);
    pin(sound, None).unwrap();
    assert_eq!([picture, sound].map(pinned), [None; 2]);

    let Err(Error::LinkedClipStays { clip, reason }) = pin(picture, Some(silent)) else {
        panic!("expected a refusal");
    };
    assert_eq!(clip, sound);
    assert!(reason.contains("no sound"), "{reason}");
    assert_eq!(pinned(picture), None);

    // One of something else has no Take to be pinned to.
    let steady = bench.steady("steady.wav", 0.25, 48_000);
    let sounds = bench.timeline().tracks[1].id;
    let whole = (Rational::ZERO, Rational::whole(1));
    let music = bench.place(sounds, asset(steady), at(SECOND), whole);
    let music = music.unwrap();
    let unlink = Command::UnlinkClip {
        project,
        clip: picture,
    };
    root.apply(unlink).unwrap();
    bench.link(picture, music).unwrap();
    pin(picture, Some(silent)).unwrap();
    assert_eq!([picture, sound].map(pinned), [Some(silent), None]);
}

#[test]
fn a_picture_and_a_sound_are_linked_until_they_are_unlinked() {
    let bench = Bench::new();
    let (root, project) = (&bench.root, bench.project);
    let pictures = bench.add_track(VIDEO);
    let talking = bench.talking();
    let Pair { picture, sound } = bench.pair(pictures, asset(talking), 0);
    let other = bench.pair(pictures, asset(talking), 10 * SECOND);
    let unlink = |clip| root.apply(Command::UnlinkClip { project, clip });

    let linked = |clip| Err(Error::ClipIsLinked { clip });
    assert_eq!(bench.link(picture, other.sound), linked(picture));
    let before = bench.timeline();
    unlink(sound).unwrap();
    is_one_step(&bench, &before);
    assert_eq!(
        [picture, sound].map(|clip| bench.on(clip).1.linked),
        [None; 2]
    );
    assert_eq!(
        unlink(picture).err(),
        Some(Error::ClipIsNotLinked { clip: picture })
    );
    assert_eq!(bench.link(picture, other.sound), linked(other.sound));
    let sounds = bench.timeline().tracks[1].id;
    let is_audio = Err(Error::TrackIsAudio { track: sounds });
    assert_eq!(bench.link(sound, sound), is_audio);
    let is_video = Err(Error::TrackIsVideo { track: pictures });
    assert_eq!(bench.link(picture, picture), is_video);

    // Apart, the one moves without the other.
    bench.move_to(sound, 5 * SECOND);
    assert_eq!(bench.on(picture).1.start, Rational::ZERO);
    let before = bench.timeline();
    bench.link(picture, sound).unwrap();
    is_one_step(&bench, &before);
    // Its sound isn't placed again beside one that could be linked.
    unlink(sound).unwrap();
    bench.move_to(sound, SECOND / 2);
    let add = |clip| root.send(Command::AddClipSound { project, clip });
    assert_eq!(add(picture), Err(Error::SoundIsPlaced { clip: sound }));
    bench.move_to(sound, 5 * SECOND);
    bench.link(picture, sound).unwrap();
    // From here on they stay five seconds apart.
    bench.move_to(sound, 6 * SECOND);
    assert_eq!(bench.on(picture).1.start, at(SECOND));
}

#[test]
fn seeding_brings_the_sound_of_each_shot_along() {
    let bench = Bench::new();
    let (root, project) = (&bench.root, bench.project);
    let (talking, mute) = (bench.talking(), bench.import("counter-vp9.webm"));
    let shots = [talking, mute, talking].map(|media| bench.take_of(&[media]).0);
    let (narrated, ..) = bench.take_of(&[bench.import("tone.wav")]);
    bench.put_in_a_scene(&shots);
    bench.put_in_a_scene(&[narrated]);
    let empty = bench.timeline();

    let (placed, sounds, audio_only) = bench.seed();

    is_one_step(&bench, &empty);
    assert_eq!(audio_only, [narrated]);
    let pictures = Vec::from_iter(placed.iter().map(|&clip| bench.on(clip).1));
    let of = |shot| ClipSource::following(shot);
    let sources = Vec::from_iter(pictures.iter().map(|clip| clip.source.clone()));
    assert_eq!(sources, shots.map(of));
    let [first, second, third] = &pictures[..] else {
        panic!("expected three Clips");
    };
    assert_eq!(second.linked, None, "it has no sound");
    let expected = [(first, sounds[0]), (third, sounds[1])].map(|(picture, id)| {
        let linked = Some(picture.id);
        assert_eq!(picture.linked, Some(id));
        (
            1,
            Clip {
                id,
                linked,
                ..picture.clone()
            },
        )
    });
    assert_eq!([sounds[0], sounds[1]].map(|clip| bench.on(clip)), expected);
    assert_eq!((sounds.len(), bench.timeline().tracks.len()), (2, 2));

    // Again there is nothing to place.
    let before = root.snapshot(project);
    let (placed, sounds, audio_only) = bench.seed();
    assert_eq!(
        (placed, sounds, audio_only),
        (vec![], vec![], vec![narrated])
    );
    assert_eq!(root.snapshot(project), before);

    root.apply_session(Command::CloseProject { project });
    let (project, _) = root.open(&root.bundles().join("Pilot.studio")).unwrap();
    let kept = root.snapshot(project).project.timeline;
    assert_eq!(kept, before.project.timeline);
}

/// A Shot whose sound was placed by itself, as before a picture was made for
/// it, gets its picture and no second sound.
#[test]
fn seeding_does_not_place_a_sound_twice() {
    let bench = Bench::new();
    let (shot, ..) = bench.take_of(&[bench.talking()]);
    bench.put_in_a_scene(&[shot]);
    let sounds = bench.add_track(STEREO);
    let whole = (Rational::ZERO, Rational::whole(1));
    let source = ClipSource::following(shot);
    let sound = bench.place(sounds, source, at(9), whole).unwrap();

    let (placed, brought, _) = bench.seed();

    assert_eq!((placed.len(), brought), (1, vec![]));
    assert_eq!(bench.on(placed[0]).1.linked, None);
    let kept = bench.timeline().tracks[0].clips.clone();
    assert_eq!(Vec::from_iter(kept.iter().map(|clip| clip.id)), [sound]);
}

/// The sound goes where there is room for it, past what a creator placed there.
#[test]
fn seeding_leaves_the_sounds_that_are_there() {
    let bench = Bench::new();
    let (shot, ..) = bench.take_of(&[bench.talking()]);
    bench.put_in_a_scene(&[shot]);
    let music = bench.add_track(STEREO);
    let steady = bench.steady("steady.wav", 0.25, 48_000);
    let whole = (Rational::ZERO, Rational::whole(1));
    let steady = bench.place(music, asset(steady), at(0), whole).unwrap();

    let (placed, sounds, _) = bench.seed();

    let tracks = bench.timeline().tracks;
    let clips = tracks
        .iter()
        .map(|track| Vec::from_iter(track.clips.iter().map(|clip| clip.id)));
    assert_eq!(Vec::from_iter(clips), [vec![steady], placed, sounds]);
    let kinds = tracks.iter().map(|track| track.kind);
    assert_eq!(Vec::from_iter(kinds), [STEREO, VIDEO, STEREO]);
    assert_eq!(tracks[2].clips[0].source, ClipSource::following(shot));
}
