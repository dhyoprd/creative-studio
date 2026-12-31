//! Tickets #254 to #256: audio Tracks and Clips, how loud they are, and their
//! fades. Sound is placed and set through the Command/Event API, and the
//! Timeline is heard on a manual device, whose samples are compared with those
//! of the files placed, or with levels worked out by hand.

mod common;

use std::sync::mpsc::Receiver;
use std::time::Duration;

use common::TestRoot;
use common::headless::Headless;
use common::shot::{until_finished, yielded};
use common::sounds::{RATE, fixture, read, write};
use studio_core::api::{Command, Event, Reply, Request};
use studio_core::{
    AssetId, Clip, ClipId, ClipSound, ClipSoundChange, ClipSource, Error, FrameStreamId, Gain,
    NodeId, Pan, ParamValue, PlaybackSource, PlaybackStopReason, ProjectId, Rational, ShotId,
    SoundLayout, TakeId, Timeline, Track, TrackId, TrackKind, TrackSound,
};
use studio_media::ManualDevice;

const PATIENCE: Duration = Duration::from_secs(30);

const fn audio(layout: SoundLayout) -> TrackKind {
    TrackKind::Audio(TrackSound::plain(layout))
}

const STEREO: TrackKind = audio(SoundLayout::Stereo);

/// The time `count` samples from the start.
fn at(count: i64) -> Rational {
    Rational::new(count, RATE).unwrap()
}

struct Bench {
    root: TestRoot,
    device: ManualDevice,
    project: ProjectId,
}

impl Bench {
    fn new() -> Bench {
        let device = ManualDevice::new();
        let root = TestRoot::heard_on(&device);
        let (project, ..) = root.create("Pilot", "");
        Bench {
            root,
            device,
            project,
        }
    }

    /// Imports a sound of `count` samples that are all `level`.
    fn steady(&self, name: &str, level: f32, count: usize) -> AssetId {
        let file = self.root.bundles().join(name);
        write(&file, SoundLayout::Mono, &vec![level; count]);
        self.root.import(self.project, file)
    }

    fn import(&self, name: &str) -> AssetId {
        self.root.import(self.project, fixture(name))
    }

    /// A new Take of `shot`, or of a new Shot, with an Output Node for each of
    /// `media`, and those Nodes.
    fn take_of(&self, media: &[AssetId]) -> (ShotId, TakeId, Vec<NodeId>) {
        let project = self.project;
        let shot = self.root.create_shot(project, None, "Narrated").unwrap();
        let nodes = Vec::from_iter(media.iter().map(|&asset| {
            let params = [("asset", ParamValue::Asset(asset))];
            let source = self.root.add_node(project, shot, "asset_source", params);
            self.root.set_output(project, shot, source);
            source
        }));
        (shot, self.run(shot), nodes)
    }

    fn run(&self, shot: ShotId) -> TakeId {
        let events = self.root.engine.subscribe();
        let run = self.root.run(self.project, shot, None).unwrap();
        yielded(&until_finished(&events, run))
    }

    fn add_track(&self, kind: TrackKind) -> TrackId {
        let project = self.project;
        match self.root.send(Command::AddTrack { project, kind }) {
            Ok(Reply::TrackAdded { track, .. }) => track,
            other => panic!("expected TrackAdded, got {other:?}"),
        }
    }

    /// Places `source` at `start`, from one time of its media to another.
    fn place(
        &self,
        track: TrackId,
        source: ClipSource,
        start: Rational,
        (in_point, out_point): (Rational, Rational),
    ) -> Result<ClipId, Error> {
        let placed = self.root.send(Command::PlaceClip {
            project: self.project,
            track,
            source,
            start,
            in_point,
            out_point,
        })?;
        match placed {
            Reply::ClipPlaced { clip, .. } => Ok(clip),
            other => panic!("expected ClipPlaced, got {other:?}"),
        }
    }

    fn timeline(&self) -> Timeline {
        self.root.snapshot(self.project).project.timeline
    }

    fn play(&self) -> (FrameStreamId, Receiver<Event>) {
        let events = self.root.engine.subscribe();
        let play = Command::StartPlayback {
            project: self.project,
            source: PlaybackSource::Timeline,
            start: Rational::ZERO,
            range: None,
            looping: false,
            paused: false,
        };
        match self.root.send(play) {
            Ok(Reply::PlaybackStarted { stream }) => (stream, events),
            other => panic!("expected PlaybackStarted, got {other:?}"),
        }
    }

    /// The next `count` samples of the left channel, which is what the right
    /// one plays too.
    fn hear(&self, count: usize) -> Vec<f32> {
        self.device.play(count);
        let heard = self.device.take_played();
        let sides = heard.chunks_exact(2).inspect(|pair| {
            assert_eq!(pair[0], pair[1]);
        });
        sides.map(|pair| pair[0]).collect()
    }
}

/// `heard` as its levels, and how many samples each lasts.
fn runs(heard: &[f32]) -> Vec<(f32, usize)> {
    let alike = heard.chunk_by(|a, b| a == b);
    alike.map(|run| (run[0], run.len())).collect()
}

fn asset(asset: AssetId) -> ClipSource {
    ClipSource::Asset { asset }
}

#[test]
fn sounds_go_on_audio_tracks_and_are_edited_like_pictures_to_the_sample() {
    let bench = Bench::new();
    let (root, project) = (&bench.root, bench.project);
    let steady = bench.steady("steady.wav", 0.5, 48_000);
    let video = bench.import("counter-sound.webm");
    let mono = bench.add_track(audio(SoundLayout::Mono));
    let stereo = bench.add_track(STEREO);
    let whole = (Rational::ZERO, Rational::whole(1));
    let kept = bench.place(stereo, asset(video), at(1), (at(3), at(2003)));
    let kept = kept.unwrap();
    let clip = bench.place(mono, asset(steady), at(7), whole).unwrap();
    let now = |clip| {
        bench
            .timeline()
            .clip(clip)
            .map(|(on, clip)| (on, clip.clone()))
    };
    let expected = |track, start, in_point, out_point| {
        let source = asset(steady);
        let id = clip;
        let clip = Clip {
            id,
            source,
            start,
            in_point,
            out_point,
            sound: ClipSound::default(),
        };
        Some((track, clip))
    };
    assert_eq!(now(clip), expected(mono, at(7), whole.0, whole.1));

    let to_other = Command::MoveClip {
        project,
        clip,
        track: Some(stereo),
        start: at(2001),
    };
    let trim = Command::TrimClip {
        project,
        clip,
        in_point: at(11),
        out_point: at(12),
    };
    for (edit, after) in [
        (to_other, expected(stereo, at(2001), whole.0, whole.1)),
        (trim, expected(mono, at(7), at(11), at(12))),
        (Command::RemoveClip { project, clip }, None),
    ] {
        root.apply(edit).unwrap();
        assert_eq!(now(clip), after);
        root.undo(project).unwrap();
        assert_eq!(now(clip), expected(mono, at(7), whole.0, whole.1));
    }

    // Clips on one Track can't overlap, not by a sample.
    let too_soon = Command::MoveClip {
        project,
        clip,
        track: Some(stereo),
        start: at(2000),
    };
    assert_eq!(root.apply(too_soon), Err(Error::ClipOverlap { clip: kept }));
    let past = bench.place(mono, asset(steady), Rational::whole(9), (at(0), at(48_001)));
    assert!(
        matches!(past, Err(Error::InvalidArgument { .. })),
        "{past:?}"
    );
}

#[test]
fn a_track_takes_only_what_is_of_its_kind() {
    let bench = Bench::new();
    let (root, project) = (&bench.root, bench.project);
    let tone = bench.import("tone.wav");
    let still = bench.import("quadrants.png");
    let mute = bench.import("counter-h264.mp4");
    let talking = bench.import("counter-sound.webm");
    let (pictures, sounds) = (bench.add_track(TrackKind::Video), bench.add_track(STEREO));
    let (shot, take, nodes) = bench.take_of(&[still]);
    let (both, _, _) = bench.take_of(&[talking, tone]);
    let span = (Rational::ZERO, at(480));
    let placed = |track, source| bench.place(track, source, Rational::ZERO, span);
    let seen = placed(pictures, asset(talking)).unwrap();
    let heard = placed(sounds, asset(talking)).unwrap();
    let before = root.snapshot(project);

    let later = |track, source| bench.place(track, source, Rational::whole(1), span);
    let refused = |refusal| Err::<ClipId, _>(refusal);
    let silent = |asset| refused(Error::AssetIsSilent { asset });
    assert_eq!(later(sounds, asset(still)), silent(still));
    assert_eq!(later(sounds, asset(mute)), silent(mute));
    let is_audio = Error::AssetIsAudio { asset: tone };
    assert_eq!(later(pictures, asset(tone)), refused(is_audio));
    let take_is_silent = Error::TakeIsSilent {
        owner: shot.into(),
        take,
    };
    let of = |shot, output| ClipSource::Shot {
        shot,
        pinned_take: None,
        output,
    };
    assert_eq!(later(sounds, of(shot, None)), refused(take_is_silent));
    let output_is_silent = Error::OutputIsSilent {
        owner: shot.into(),
        take,
        node: nodes[0],
    };
    let named = later(sounds, of(shot, Some(nodes[0])));
    assert_eq!(named, refused(output_is_silent));
    // An Output Node is named for its sound.
    let named = later(pictures, of(both, Some(nodes[0])));
    assert!(matches!(named, Err(Error::InvalidArgument { .. })));
    let onto = |clip, track| {
        root.apply(Command::MoveClip {
            project,
            clip,
            track: Some(track),
            start: Rational::whole(1),
        })
    };
    let is_audio = Error::TrackIsAudio { track: sounds };
    assert_eq!(onto(seen, sounds), Err(is_audio.clone()));
    let is_video = Error::TrackIsVideo { track: pictures };
    assert_eq!(onto(heard, pictures), Err(is_video));
    let seed = Command::SeedTimeline {
        project,
        track: Some(sounds),
    };
    assert_eq!(root.send(seed), Err(is_audio));
    assert_eq!(root.snapshot(project), before);
}

#[test]
fn the_sound_of_a_shot_follows_its_selected_take_or_a_pinned_one_or_an_output_node() {
    let bench = Bench::new();
    let (root, project) = (&bench.root, bench.project);
    let [first, second, other] = [("first", 0.125), ("second", 0.25), ("other", 0.5)]
        .map(|(name, level)| bench.steady(&format!("{name}.wav"), level, 24_000));
    let (shot, take, nodes) = bench.take_of(&[first, other]);
    let track = bench.add_track(STEREO);
    let of = |pinned_take, output| ClipSource::Shot {
        shot,
        pinned_take,
        output,
    };
    let sources = [
        of(None, None),
        of(Some(take), None),
        of(None, Some(nodes[1])),
    ];
    let mut start = 0;
    let clips = sources.map(|source| {
        let clip = bench.place(track, source, at(start), (at(0), at(100)));
        start += 100;
        clip.unwrap()
    });
    // Another Take of the Shot, whose first Output Node makes something else.
    let value = Some(ParamValue::Asset(second));
    let set = Command::SetParam {
        project,
        owner: shot.into(),
        node: nodes[0],
        name: "asset".to_owned(),
        value,
    };
    root.apply(set).unwrap();
    let newer = bench.run(shot);

    let (_, events) = bench.play();
    assert_eq!(
        runs(&bench.hear(300)),
        [(0.25, 100), (0.125, 100), (0.5, 100)]
    );
    ended(&events);

    let pin = |clip, take| {
        root.apply(Command::PinClip {
            project,
            clip,
            take,
        })
    };
    pin(clips[0], Some(take)).unwrap();
    pin(clips[1], Some(newer)).unwrap();
    let (_, events) = bench.play();
    assert_eq!(
        runs(&bench.hear(300)),
        [(0.125, 100), (0.25, 100), (0.5, 100)]
    );
    ended(&events);
}

fn ended(events: &Receiver<Event>) {
    loop {
        let event = events.recv_timeout(PATIENCE).expect("an event");
        if let Event::PlaybackStopped { reason, .. } = event {
            assert_eq!(reason, PlaybackStopReason::Ended);
            return;
        }
    }
}

#[test]
fn a_timeline_with_only_sound_plays_across_cuts_gaps_and_seeks() {
    let bench = Bench::new();
    let project = bench.project;
    let one = bench.steady("one.wav", 0.25, 1000);
    let two = bench.steady("two.wav", 0.5, 5000);
    let empty = bench
        .root
        .create_shot(project, None, "Not run yet")
        .unwrap();
    let (first, second) = (bench.add_track(STEREO), bench.add_track(STEREO));
    // A cut from one to the other, a gap, and a Clip that outlasts its Take.
    let (short, _, _) = bench.take_of(&[one]);
    for (track, source, start, (from, to)) in [
        (first, asset(one), 0, (0, 1000)),
        (first, asset(two), 1000, (500, 2500)),
        (first, ClipSource::following(short), 5000, (400, 3400)),
        (second, asset(two), 2000, (0, 2000)),
        (second, ClipSource::following(empty), 9000, (0, 3000)),
    ] {
        let span = (at(from), at(to));
        bench.place(track, source, at(start), span).unwrap();
    }

    let (stream, events) = bench.play();
    let heard = bench.hear(5500);
    let expected = [
        (0.25, 1000),
        (0.5, 1000),
        (1.0, 1000),
        (0.5, 1000),
        (0.0, 1000),
        (0.25, 500),
    ];
    assert_eq!(runs(&heard), expected);

    let time = at(2900);
    let seek = Command::SeekPlayback {
        project,
        stream,
        time,
    };
    bench.root.send(seek).unwrap();
    let heard = bench.hear(12_000 - 2900);
    // The Take is over 600 samples in, and nothing else is heard to the end.
    let expected = [
        (1.0, 100),
        (0.5, 1000),
        (0.0, 1000),
        (0.25, 600),
        (0.0, 6400),
    ];
    assert_eq!(runs(&heard), expected);
    ended(&events);
}

#[test]
fn pictures_and_sound_play_together_and_what_is_over_full_scale_is_cut_off_and_told() {
    let bench = Bench::new();
    let video = bench.import("counter-sound.webm");
    let loud = bench.steady("loud.wav", 0.75, 24_000);
    let tracks = [TrackKind::Video, STEREO, STEREO, STEREO].map(|kind| bench.add_track(kind));
    let half = (Rational::ZERO, at(24_000));
    for (track, source, start) in [
        (tracks[0], video, 0),
        (tracks[1], video, 0),
        (tracks[2], loud, 24_000),
        (tracks[3], loud, 24_000),
    ] {
        bench.place(track, asset(source), at(start), half).unwrap();
    }

    let (stream, events) = bench.play();
    bench.device.play(24_000);
    let heard = bench.device.take_played();
    let own = read(&fixture("counter-sound.webm"), SoundLayout::Stereo);
    assert!(own[..48_000].iter().any(|&sample| sample != 0.0));
    assert!(heard == own[..48_000], "the sound of the video");
    let shown = bench.root.previews.read_back(stream).expect("a picture");
    assert!(shown.pts >= Rational::ZERO && shown.pts < Rational::new(3, 5).unwrap());

    assert_eq!(runs(&bench.hear(24_000)), [(1.0, 24_000)]);
    let mut loudest: f32 = 0.0;
    loop {
        match events.recv_timeout(PATIENCE).expect("an event") {
            Event::PlaybackPosition {
                levels: Some(levels),
                ..
            } => {
                loudest = loudest.max(levels.left.peak);
                assert_eq!(levels.left.is_over, levels.left.peak > 1.0);
            }
            Event::PlaybackStopped { .. } => break,
            _ => {}
        }
    }
    assert_eq!(loudest, 1.5);
}

#[test]
fn a_clip_placed_while_the_timeline_plays_is_heard_and_one_removed_no_longer() {
    let bench = Bench::new();
    let project = bench.project;
    let steady = bench.steady("steady.wav", 0.25, 20 * 48_000);
    let (first, second) = (bench.add_track(STEREO), bench.add_track(STEREO));
    let whole = (Rational::ZERO, Rational::whole(20));
    bench.place(first, asset(steady), at(0), whole).unwrap();
    let _playing = bench.play();
    assert_eq!(runs(&bench.hear(1000)), [(0.25, 1000)]);

    let clip = bench.place(second, asset(steady), at(0), whole).unwrap();
    heard_soon(&bench, 0.5);
    bench
        .root
        .apply(Command::RemoveClip { project, clip })
        .unwrap();
    heard_soon(&bench, 0.25);
}

/// Playback follows an edit a moment later, which can take longer on a busy machine
/// than to play. So the samples are asked for bit by bit.
fn heard_soon(bench: &Bench, level: f32) {
    let is_level = |_: &usize| {
        std::thread::sleep(Duration::from_millis(5));
        bench.hear(100).ends_with(&[level])
    };
    let after = (0..4000).find(is_level);
    assert!(after.is_some(), "{level} is never heard");
}

/// Gains that are exact factors: 20 dB is ten times, and the media are at
/// levels whose tenth is exact enough to tell.
#[test]
fn a_creator_sets_how_loud_a_clip_and_a_track_are_and_undoes_it() {
    let bench = Bench::new();
    let (root, project) = (&bench.root, bench.project);
    let one = bench.steady("one.wav", 0.03125, 48_000);
    let two = bench.steady("two.wav", 0.25, 48_000);
    let (first, second) = (bench.add_track(STEREO), bench.add_track(STEREO));
    let whole = (Rational::ZERO, Rational::whole(1));
    let clip = bench.place(first, asset(one), at(0), whole).unwrap();
    bench.place(second, asset(two), at(0), whole).unwrap();
    let gain = |hundredths| Some(Gain::new(hundredths).unwrap());
    let of_track = |track, gain, pan: Option<i32>, muted| Command::SetTrackSound {
        project,
        track,
        gain,
        pan: pan.map(|percent| Pan::new(percent).unwrap()),
        muted,
    };
    let heard = || {
        let (_, events) = bench.play();
        bench.device.play(48_000);
        ended(&events);
        let heard = bench.device.take_played();
        let first = [heard[0], heard[1]];
        assert!(heard.chunks_exact(2).all(|pair| pair == first));
        first
    };
    let mut states = vec![(bench.timeline(), [0.28125; 2])];
    assert_eq!(heard(), states[0].1);

    for (edit, expected) in [
        // 0.3125 + 0.25.
        (
            Command::SetClipSound {
                project,
                clip,
                change: ClipSoundChange {
                    gain: gain(2000),
                    ..ClipSoundChange::default()
                },
            },
            [0.5625; 2],
        ),
        // Half of the first Track on the right: 0.15625 + 0.25.
        (of_track(first, None, Some(-50), None), [0.5625, 0.40625]),
        // A gain leaves the pan: 3.125 + 0.25, which is cut off, and so is
        // half of that.
        (of_track(first, gain(2000), None, None), [1.0; 2]),
        (of_track(first, None, None, Some(true)), [0.25; 2]),
        (of_track(second, None, Some(100), None), [0.0, 0.25]),
        // Two values at once are still one step.
        (
            of_track(first, gain(0), None, Some(false)),
            [0.3125, 0.40625],
        ),
    ] {
        root.apply(edit).unwrap();
        assert_eq!(heard(), expected);
        states.push((bench.timeline(), expected));
    }

    let clip = |timeline: &Timeline| timeline.clip(clip).unwrap().1.clone();
    let (before, after) = (clip(&states[0].0), clip(&states[6].0));
    assert_eq!(Some(after.sound.gain), gain(2000));
    let sound = after.sound;
    assert_eq!(
        after,
        Clip { sound, ..before },
        "nothing else of it changed"
    );
    for (timeline, _) in states.iter().rev().skip(1) {
        root.undo(project).unwrap();
        assert_eq!(&bench.timeline(), timeline);
    }
    assert_eq!(heard(), states[0].1);
    for (timeline, _) in &states[1..] {
        root.apply(Command::Redo { project }).unwrap();
        assert_eq!(&bench.timeline(), timeline);
    }

    // It is all kept.
    bench.root.apply_session(Command::CloseProject { project });
    let bundle = root.bundles().join("Pilot.studio");
    let (project, _) = root.open(&bundle).unwrap();
    let kept = root.snapshot(project).project.timeline;
    assert_eq!(kept, states[6].0);
}

#[test]
fn only_what_is_on_an_audio_track_has_a_sound_to_set() {
    let bench = Bench::new();
    let (root, project) = (&bench.root, bench.project);
    let talking = bench.import("counter-sound.webm");
    let tone = bench.import("tone.wav");
    let (shot, take, nodes) = bench.take_of(&[bench.import("quadrants.png"), tone]);
    let (pictures, sounds) = (bench.add_track(TrackKind::Video), bench.add_track(STEREO));
    let span = (Rational::ZERO, at(480));
    let seen = bench.place(pictures, asset(talking), at(0), span).unwrap();
    let heard = bench.place(sounds, asset(talking), at(0), span).unwrap();
    let spoken = bench.place(sounds, ClipSource::following(shot), at(480), span);
    let spoken = spoken.unwrap();
    let before = root.snapshot(project);

    let clip = |clip, gain| Command::SetClipSound {
        project,
        clip,
        change: ClipSoundChange {
            gain,
            ..ClipSoundChange::default()
        },
    };
    let track = |track, muted| Command::SetTrackSound {
        project,
        track,
        gain: None,
        pan: None,
        muted,
    };
    let output = |clip, output| Command::SetClipOutput {
        project,
        clip,
        output,
    };
    let is_video = Err(Error::TrackIsVideo { track: pictures });
    assert_eq!(root.apply(clip(seen, Some(Gain::NONE))), is_video);
    assert_eq!(root.apply(track(pictures, Some(true))), is_video);
    assert_eq!(root.apply(output(seen, None)), is_video);
    let silent = Error::OutputIsSilent {
        owner: shot.into(),
        take,
        node: nodes[0],
    };
    assert_eq!(root.apply(output(spoken, Some(nodes[0]))), Err(silent));
    for nothing in [
        clip(heard, None),
        track(sounds, None),
        // It has no Output Nodes.
        output(heard, Some(nodes[1])),
    ] {
        let refused = root.apply(nothing);
        assert!(
            matches!(refused, Err(Error::InvalidArgument { .. })),
            "{refused:?}"
        );
    }
    let missing = Err(Error::TrackNotFound { track: TrackId(99) });
    assert_eq!(root.apply(track(TrackId(99), Some(true))), missing);
    assert_eq!(root.snapshot(project), before);

    root.apply(output(spoken, Some(nodes[1]))).unwrap();
    let named = |timeline: Timeline| match timeline.clip(spoken).unwrap().1.source {
        ClipSource::Shot { output, .. } => output,
        _ => None,
    };
    assert_eq!(named(bench.timeline()), Some(nodes[1]));
    root.undo(project).unwrap();
    assert_eq!(named(bench.timeline()), None);
}

#[test]
fn a_track_that_is_muted_or_panned_while_it_plays_goes_on_where_it_is() {
    let bench = Bench::new();
    let project = bench.project;
    let track = bench.add_track(STEREO);
    // Every sample is its own, so a gap or a repeat would show.
    let rising = |index: usize| (index + 1) as f32 / 1_048_576.0;
    let file = bench.root.bundles().join("rising.wav");
    write(
        &file,
        SoundLayout::Mono,
        &Vec::from_iter((0..20 * 48_000).map(rising)),
    );
    let imported = bench.root.import(project, file);
    let whole = (Rational::ZERO, Rational::whole(20));
    bench.place(track, asset(imported), at(0), whole).unwrap();
    let _playing = bench.play();
    let mut heard = Vec::new();
    let mut hear_until = |is_so: fn([f32; 2]) -> bool| loop {
        // An edit can take longer than a few samples.
        std::thread::sleep(Duration::from_millis(2));
        bench.device.play(400);
        heard.extend(bench.device.take_played());
        if is_so([heard[heard.len() - 2], heard[heard.len() - 1]]) {
            break heard.clone();
        }
    };
    hear_until(|_| true);

    let set = |pan, muted| {
        let set = Command::SetTrackSound {
            project,
            track,
            gain: None,
            pan,
            muted,
        };
        bench.root.apply(set).unwrap();
    };
    set(Some(Pan::LEFT), None);
    let heard = hear_until(|[_, right]| right == 0.0);
    let left = heard.iter().step_by(2).enumerate();
    let gap = left.clone().find(|&(index, &left)| left != rising(index));
    assert_eq!(gap, None, "the left goes on throughout");

    set(None, Some(true));
    let from = hear_until(|[left, _]| left == 0.0).len() / 2;
    set(None, Some(false));
    let heard = hear_until(|[left, _]| left > 0.0);
    assert!(heard.len() / 2 > from);
    // It fades in, and has caught up by a while later.
    let count = heard.len() / 2;
    bench.device.play(2000);
    let later = bench.device.take_played();
    assert_eq!(later[2 * 1999], rising(count + 1999));
    assert_eq!(bench.device.opened(), 1);
}

/// Compared to within what rounding makes of a level.
fn assert_levels(heard: &[f32], expected: impl Fn(usize) -> f64) {
    for (index, &sample) in heard.iter().enumerate() {
        let expected = expected(index);
        let off = (f64::from(sample) - expected).abs();
        assert!(off < 1e-6, "{sample} for {expected} at {index}");
    }
}

/// How far `index` is from one sample to another, from 0 to 1.
fn part(index: usize, from: usize, to: usize) -> f64 {
    let since = index as f64 - from as f64;
    (since / (to - from) as f64).clamp(0.0, 1.0)
}

/// How loud what rises over a crossfade is, by how much of that is over. What
/// falls is as loud as this for the rest of it.
fn risen(part: f64) -> f64 {
    (part * std::f64::consts::FRAC_PI_2).sin()
}

impl Bench {
    /// What is given of a gain, a fade in, a fade out and a crossfade, in
    /// samples.
    fn fade(&self, clip: ClipId, lengths: [Option<i64>; 3]) -> Result<(), Error> {
        let [fade_in, fade_out, crossfade] = lengths.map(|length| length.map(at));
        self.root.apply(Command::SetClipSound {
            project: self.project,
            clip,
            change: ClipSoundChange {
                gain: None,
                fade_in,
                fade_out,
                crossfade,
            },
        })?;
        Ok(())
    }

    fn move_to(&self, clip: ClipId, start: i64) {
        let moved = Command::MoveClip {
            project: self.project,
            clip,
            track: None,
            start: at(start),
        };
        self.root.apply(moved).unwrap();
    }

    /// All `count` samples of the Timeline, played to its end.
    fn hear_all(&self, count: usize) -> Vec<f32> {
        let (_, events) = self.play();
        let heard = self.hear(count);
        ended(&events);
        heard
    }

    /// The samples of the Timeline from the `from`th on, up to `count`.
    fn hear_from(&self, from: usize, count: usize) -> Vec<f32> {
        let (stream, events) = self.play();
        let seek = Command::SeekPlayback {
            project: self.project,
            stream,
            time: at(from as i64),
        };
        self.root.send(seek).unwrap();
        let heard = self.hear(count - from);
        ended(&events);
        heard
    }

    fn sound_of(&self, clip: ClipId) -> ClipSound {
        self.timeline().clip(clip).unwrap().1.sound
    }
}

#[test]
fn a_clip_fades_in_and_out_and_a_trim_shortens_what_no_longer_fits() {
    let bench = Bench::new();
    let (root, project) = (&bench.root, bench.project);
    let steady = bench.steady("steady.wav", 0.5, 4000);
    let track = bench.add_track(STEREO);
    let span = (at(1000), at(3000));
    let clip = bench.place(track, asset(steady), at(100), span).unwrap();

    bench.fade(clip, [Some(400), None, None]).unwrap();
    bench.fade(clip, [None, Some(800), None]).unwrap();
    let both = |index: usize| {
        let (rises, falls) = (part(index, 100, 500), 1.0 - part(index, 1300, 2100));
        0.5 * rises * falls
    };
    let heard = bench.hear_all(2100);
    assert_eq!(&heard[..101], [0.0; 101]);
    assert_eq!((heard[300], heard[1700]), (0.25, 0.25));
    assert_levels(&heard, both);
    for from in [101, 333, 1999] {
        assert_eq!(bench.hear_from(from, 2100), heard[from..], "from {from}");
    }
    let set = bench.sound_of(clip);
    assert_eq!((set.fade_in, set.fade_out), (at(400), at(800)));

    // Each was one step.
    root.undo(project).unwrap();
    assert_eq!(bench.sound_of(clip).fade_out, Rational::ZERO);
    let only_in = |index| 0.5 * part(index, 100, 500);
    assert_levels(&bench.hear_all(2100), only_in);
    root.apply(Command::Redo { project }).unwrap();

    // A third and two thirds of 600 samples now.
    let trim = Command::TrimClip {
        project,
        clip,
        in_point: at(1000),
        out_point: at(1600),
    };
    root.apply(trim).unwrap();
    assert_levels(&bench.hear_all(700), |index| {
        0.5 * part(index, 100, 300) * (1.0 - part(index, 300, 700))
    });
    assert_eq!(bench.sound_of(clip), set, "what is set stays");
    // It still has its gain changed, and a fade taken away.
    root.apply(Command::SetClipSound {
        project,
        clip,
        change: ClipSoundChange {
            gain: Some(Gain::NONE),
            ..ClipSoundChange::default()
        },
    })
    .unwrap();
    let too_long = Err(Error::FadesTooLong { clip });
    assert_eq!(bench.fade(clip, [Some(300), None, None]), too_long);
    bench.fade(clip, [Some(0), None, None]).unwrap();
    // The fade out alone is longer than the Clip, and takes all of it.
    let falls = |index: usize| match index {
        0..100 => 0.0,
        _ => 0.5 * (1.0 - part(index, 100, 700)),
    };
    assert_levels(&bench.hear_all(700), falls);

    bench.root.apply_session(Command::CloseProject { project });
    let (project, _) = root.open(&root.bundles().join("Pilot.studio")).unwrap();
    let kept = root.snapshot(project).project.timeline;
    let kept = kept.clip(clip).unwrap().1.sound;
    assert_eq!(
        kept,
        ClipSound {
            fade_in: Rational::ZERO,
            ..set
        }
    );
}

/// The cut is at 1000. The first plays on past it, as the second does from
/// before it.
#[test]
fn a_crossfade_plays_what_both_hold_beyond_the_cut_while_they_touch() {
    let bench = Bench::new();
    let (root, project) = (&bench.root, bench.project);
    // The first is over 100 samples after the cut, and the second has 200
    // before it.
    let one = bench.steady("one.wav", 0.25, 1100);
    let two = bench.steady("two.wav", 0.5, 4000);
    let (shot, take, _) = bench.take_of(&[one]);
    let pinned = ClipSource::Shot {
        shot,
        pinned_take: Some(take),
        output: None,
    };
    let track = bench.add_track(STEREO);
    let first = bench.place(track, pinned, at(0), (at(0), at(1000)));
    let first = first.unwrap();
    let second = bench.place(track, asset(two), at(1000), (at(200), at(1200)));
    let second = second.unwrap();
    let cut = |index| match index {
        0..1000 => 0.25,
        _ => 0.5,
    };
    assert_levels(&bench.hear_all(2000), cut);

    bench.fade(second, [None, None, Some(600)]).unwrap();

    let crossfaded = |index: usize| {
        let part = part(index, 700, 1300);
        let one = if index < 1100 { 0.25 } else { 0.0 };
        let two = if index < 800 { 0.0 } else { 0.5 };
        one * risen(1.0 - part) + two * risen(part)
    };
    let heard = bench.hear_all(2000);
    assert_levels(&heard, crossfaded);
    // At the cut both have half of their power.
    let halves = 0.75 * 0.5_f32.sqrt();
    assert!((heard[1000] - halves).abs() < 1e-6);

    // It is the same wherever playback starts.
    for from in [701, 950, 1000, 1250] {
        assert_eq!(bench.hear_from(from, 2000), heard[from..], "from {from}");
    }

    // Apart it counts for nothing, and is there again when they touch.
    bench.move_to(second, 1001);
    let apart = |index| match index {
        0..1000 => 0.25,
        1000 => 0.0,
        _ => 0.5,
    };
    assert_levels(&bench.hear_all(2001), apart);
    assert_eq!(bench.sound_of(second).crossfade, at(600));
    bench.move_to(second, 1000);
    assert_eq!(bench.hear_all(2000), heard);
    let refused = Err(Error::FadesTooLong { clip: first });
    assert_eq!(bench.fade(first, [None, Some(1), None]), refused);
    let nothing = Err(Error::NothingToCrossfade { clip: first });
    assert_eq!(bench.fade(first, [None, None, Some(2)]), nothing);
    let negative = bench.fade(second, [Some(-1), None, None]);
    assert!(
        matches!(negative, Err(Error::InvalidArgument { .. })),
        "{negative:?}"
    );

    bench.fade(second, [None, None, Some(0)]).unwrap();
    assert_levels(&bench.hear_all(2000), cut);
    root.undo(project).unwrap();
    assert_eq!(bench.hear_all(2000), heard);
}

/// Its Take holds nothing from its in point on any more, but does before that.
#[test]
fn a_clip_whose_take_is_over_is_still_heard_before_the_cut() {
    let bench = Bench::new();
    let one = bench.steady("one.wav", 0.25, 2000);
    let two = bench.steady("two.wav", 0.5, 900);
    let (shot, ..) = bench.take_of(&[two]);
    let track = bench.add_track(STEREO);
    bench
        .place(track, asset(one), at(0), (at(0), at(1000)))
        .unwrap();
    let over = (at(1000), at(2000));
    let clip = bench.place(track, ClipSource::following(shot), at(1000), over);
    bench.fade(clip.unwrap(), [None, None, Some(600)]).unwrap();

    assert_levels(&bench.hear_all(2000), |index| {
        let part = part(index, 700, 1300);
        let one = if index < 1300 { 0.25 } else { 0.0 };
        // Its last 100 samples before the in point are missing.
        let two = if index < 900 { 0.5 } else { 0.0 };
        match index {
            0..700 => 0.25,
            _ => one * risen(1.0 - part) + two * risen(part),
        }
    });
}

/// The Shot's selected Take is shorter than the Clip that follows it.
#[test]
fn a_clip_whose_take_is_over_early_fades_out_until_then() {
    let bench = Bench::new();
    let long = bench.steady("long.wav", 0.5, 2000);
    let (shot, _, nodes) = bench.take_of(&[long]);
    let track = bench.add_track(STEREO);
    let span = (at(0), at(2000));
    let clip = bench.place(track, ClipSource::following(shot), at(0), span);
    bench.fade(clip.unwrap(), [None, Some(500), None]).unwrap();
    assert_levels(&bench.hear_all(2000), |index| {
        0.5 * (1.0 - part(index, 1500, 2000))
    });

    let short = bench.steady("short.wav", 0.5, 1000);
    let set = Command::SetParam {
        project: bench.project,
        owner: shot.into(),
        node: nodes[0],
        name: "asset".to_owned(),
        value: Some(ParamValue::Asset(short)),
    };
    bench.root.apply(set).unwrap();
    bench.run(shot);

    assert_levels(&bench.hear_all(2000), |index| {
        0.5 * (1.0 - part(index, 500, 1000))
    });
}

#[test]
fn audio_tracks_and_their_clips_survive_closing_and_reopening() {
    let bench = Bench::new();
    let tone = bench.import("tone.wav");
    let (shot, take, nodes) = bench.take_of(&[tone]);
    let named = ClipSource::Shot {
        shot,
        pinned_take: Some(take),
        output: Some(nodes[0]),
    };
    let kinds = [audio(SoundLayout::Mono), TrackKind::Video, STEREO];
    let tracks = kinds.map(|kind| bench.add_track(kind));
    let span = (at(1), at(4001));
    bench.place(tracks[0], named, at(5), span).unwrap();
    bench.place(tracks[2], asset(tone), at(7), span).unwrap();
    let kept = bench.timeline();
    assert_eq!(
        kept.tracks.iter().map(|t| t.kind).collect::<Vec<_>>(),
        kinds
    );

    let project = bench.project;
    bench.root.apply_session(Command::CloseProject { project });
    let bundle = bench.root.bundles().join("Pilot.studio");
    let (project, _) = bench.root.open(&bundle).unwrap();

    assert_eq!(bench.root.snapshot(project).project.timeline, kept);
}

/// As another program writes them.
#[test]
fn audio_tracks_cross_the_wire() {
    let engine = Headless::start();
    let mut client = engine.client();
    let mut send = |command| client.request(Request::new(command));
    let Ok(Reply::Opened { project, .. }) = send(Command::CreateProject {
        path: engine.bundles(),
        name: "Pilot".to_owned(),
        script: String::new(),
        edit_rate: studio_core::EditRate::new(24, 1).unwrap(),
        primary_format: studio_core::Format::new(128, 96).unwrap(),
    }) else {
        panic!("expected Opened");
    };

    let mut added = Vec::new();
    for kind in [
        serde_json::json!({ "kind": "audio", "layout": "mono" }),
        serde_json::json!({ "kind": "audio" }),
        serde_json::json!({ "kind": "video" }),
    ] {
        let mut params = kind;
        params["project"] = serde_json::to_value(project).unwrap();
        let command = serde_json::json!({ "method": "add_track", "params": params });
        let command = serde_json::from_value(command).unwrap();
        let Ok(Reply::TrackAdded { track, .. }) = send(command) else {
            panic!("expected TrackAdded");
        };
        added.push(track);
    }

    let Ok(Reply::Snapshot { snapshot }) = send(Command::Snapshot { project }) else {
        panic!("expected Snapshot");
    };
    let kinds = [audio(SoundLayout::Mono), STEREO, TrackKind::Video];
    let expected = added.into_iter().zip(kinds).map(|(id, kind)| Track {
        id,
        kind,
        clips: Vec::new(),
    });
    assert_eq!(snapshot.project.timeline.tracks, Vec::from_iter(expected));
    let mono = serde_json::to_value(&snapshot.project.timeline.tracks[0]).unwrap();
    let expected = serde_json::json!({
        "id": 1, "kind": "audio", "layout": "mono", "gain": 0, "pan": 0, "muted": false,
        "clips": [],
    });
    assert_eq!(mono, expected);
}
