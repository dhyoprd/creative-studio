//! Ticket #122: audio Assets, through the Command/Event API of the test
//! composition root and over JSON-RPC against the headless binary. Audio is
//! imported, kept and fed to Nodes like other media, and whatever would play
//! it or place it on the Timeline says why it can't yet.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::headless::Headless;
use common::shot::{until_finished, yielded};
use common::{TestRoot, files_under};
use studio_core::api::{Command, Event, Reply, Request};
use studio_core::{
    Asset, AssetId, AudioSpec, BlobHash, ClipId, ClipSource, CompileError, Error, ExportCodec,
    FrameStreamId, MediaKind, MediaSpec, NodeId, ParamValue, PlaybackSource, PlaybackStopReason,
    PortRef, PortType, ProjectId, Rational, SceneId, ShotId, TakeId, TrackId, TrackKind,
};

const PATIENCE: Duration = Duration::from_secs(30);

fn r(num: i64, den: u32) -> Rational {
    Rational::new(num, den).unwrap()
}

/// The MediaReader contract suite's fixtures, shared with `studio-media`.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures")
        .join(name)
}

fn follow(shot: ShotId) -> ClipSource {
    ClipSource::Shot {
        shot,
        pinned_take: None,
    }
}

/// A project with one Track and one Scene.
struct Bench {
    root: TestRoot,
    project: ProjectId,
    bundle: PathBuf,
    scene: SceneId,
    track: TrackId,
}

impl Bench {
    fn new() -> Bench {
        let root = TestRoot::new();
        let (project, bundle, _) = root.create("Pilot", "");
        let scene = root.create_scene(project, "Cold open").unwrap();
        let reply = root.send(Command::AddTrack {
            project,
            kind: TrackKind::Video,
        });
        let Ok(Reply::TrackAdded { track, .. }) = reply else {
            panic!("expected TrackAdded, got {reply:?}");
        };
        Bench {
            root,
            project,
            bundle,
            scene,
            track,
        }
    }

    fn import(&self, name: &str) -> AssetId {
        self.root.import(self.project, fixture(name))
    }

    fn assets(&self) -> Vec<Asset> {
        self.root.snapshot(self.project).project.assets
    }

    fn shot(&self, name: &str) -> ShotId {
        self.root
            .create_shot(self.project, Some(self.scene), name)
            .unwrap()
    }

    /// An Asset source Node of `shot`, naming `asset`.
    fn source(&self, shot: ShotId, asset: AssetId) -> NodeId {
        let params = [("asset", ParamValue::Asset(asset))];
        self.root
            .add_node(self.project, shot, "asset_source", params)
    }

    /// Runs `shot` with an Asset source as Output Node for each of `media`,
    /// in place of the Output Nodes it had, and returns the Take.
    fn take_of(&self, shot: ShotId, media: &[AssetId]) -> TakeId {
        let project = self.project;
        let storyboard = self.root.storyboard(project);
        for node in &storyboard.shot(shot).unwrap().graph.nodes {
            let node = node.id;
            let remove = Command::RemoveNode {
                project,
                owner: shot.into(),
                node,
            };
            self.root.apply(remove).unwrap();
        }
        for &asset in media {
            let source = self.source(shot, asset);
            self.root.set_output(project, shot, source);
        }
        let events = self.root.engine.subscribe();
        let run = self.root.run(project, shot, None).unwrap();
        yielded(&until_finished(&events, run))
    }

    /// Places the first second of `source` at the Timeline's start.
    fn place(&self, source: ClipSource) -> Result<ClipId, Error> {
        let placed = self.root.send(Command::PlaceClip {
            project: self.project,
            track: self.track,
            source,
            start: Rational::ZERO,
            in_point: Rational::ZERO,
            out_point: r(1, 1),
        })?;
        match placed {
            Reply::ClipPlaced { clip, .. } => Ok(clip),
            other => panic!("expected ClipPlaced, got {other:?}"),
        }
    }

    /// Starts playing `source`, paused at its start.
    fn play(&self, source: PlaybackSource) -> Result<FrameStreamId, Error> {
        let started = self.root.send(Command::StartPlayback {
            project: self.project,
            source,
            start: Rational::ZERO,
            range: None,
            looping: false,
            paused: true,
        })?;
        match started {
            Reply::PlaybackStarted { stream } => Ok(stream),
            other => panic!("expected PlaybackStarted, got {other:?}"),
        }
    }

    /// The mean of the red channel of what `stream` first shows.
    fn brightness(&self, stream: FrameStreamId) -> u64 {
        let deadline = Instant::now() + PATIENCE;
        let frame = loop {
            if let Some(frame) = self.root.previews.read_back(stream) {
                break frame;
            }
            assert!(Instant::now() < deadline, "playback never showed a frame");
            std::thread::sleep(Duration::from_millis(2));
        };
        let red: u64 = frame.data.chunks_exact(4).map(|px| u64::from(px[0])).sum();
        red / u64::from(frame.width * frame.height)
    }
}

#[test]
fn imported_audio_is_an_asset_kept_byte_exact_and_shared_by_its_bytes() {
    let bench = Bench::new();
    let copy = bench.root.bundles().join("renamed.mp3");
    std::fs::copy(fixture("tone-cover.mp3"), &copy).unwrap();

    let first = bench.import("tone-cover.mp3");
    let second = bench.root.import(bench.project, copy);

    let [a, b] = bench.assets().try_into().unwrap();
    assert_eq!((a.id, b.id), (first, second), "two imports, two Assets");
    assert_eq!(a.name, "tone-cover.mp3");
    assert_eq!(a.kind(), MediaKind::Audio);
    assert_eq!(
        a.spec,
        MediaSpec::Audio(AudioSpec {
            codec: "mp3".to_owned(),
            sample_rate: 44_100,
            channels: 2,
            duration: r(1, 4),
        })
    );
    let bytes = std::fs::read(fixture("tone-cover.mp3")).unwrap();
    assert_eq!((a.blob, b.blob), (BlobHash::of(&bytes), a.blob));
    let [blob] = files_under(&bench.bundle.join("blobs")).try_into().unwrap();
    assert_eq!(std::fs::read(blob).unwrap(), bytes);
}

#[test]
fn audio_assets_and_takes_are_still_there_when_the_project_opens_again() {
    let bench = Bench::new();
    let song = bench.import("tone.opus");
    let shot = bench.shot("Narrated");
    bench.take_of(shot, &[song]);
    let before = bench.root.snapshot(bench.project).project;
    bench.root.apply_session(Command::CloseProject {
        project: bench.project,
    });

    let root = bench.root.restart();
    let (reopened, _) = root.open(&bench.bundle).unwrap();

    assert_eq!(root.snapshot(reopened).project, before);
}

#[test]
fn an_asset_source_naming_audio_is_refused_at_a_picture_input() {
    let bench = Bench::new();
    let (song, video) = (bench.import("tone.wav"), bench.import("counter-vp9.webm"));
    let (project, shot) = (bench.project, bench.shot("Lighthouse"));
    let source = bench.source(shot, song);
    let tint = bench.root.add_node(project, shot, "test_tint", []);
    bench
        .root
        .connect(project, shot, (source, "media"), (tint, "frames"));
    let compile = || {
        bench.root.send(Command::Compile {
            project,
            owner: shot.into(),
        })
    };

    let refused = compile();

    let mistyped = CompileError::MistypedConnection {
        from: PortRef::new(source, "media"),
        from_type: PortType::Audio,
        to: PortRef::new(tint, "frames"),
        to_type: PortType::Frames,
    };
    assert_eq!(
        refused,
        Err(Error::GraphInvalid {
            owner: shot.into(),
            errors: vec![mistyped],
        })
    );
    // The same Node naming a video feeds it, as it always has.
    let named = Command::SetParam {
        project,
        owner: shot.into(),
        node: source,
        name: "asset".to_owned(),
        value: Some(ParamValue::Asset(video)),
    };
    bench.root.apply(named).unwrap();
    assert!(matches!(compile(), Ok(Reply::Compiled { .. })));
}

#[test]
fn placing_or_playing_audio_alone_is_refused_and_changes_nothing() {
    let bench = Bench::new();
    let (song, video) = (bench.import("tone.wav"), bench.import("counter-vp9.webm"));
    let shot = bench.shot("Narrated");
    let seen = bench.take_of(shot, &[video]);
    let heard = bench.take_of(shot, &[song]);
    let before = bench.root.snapshot(bench.project);

    let asset_is_audio = Error::AssetIsAudio { asset: song };
    let audio_only = Error::TakeIsAudioOnly {
        owner: shot.into(),
        take: heard,
    };
    let pinned = |take| ClipSource::Shot {
        shot,
        pinned_take: Some(take),
    };
    let played = |take| PlaybackSource::Shot { shot, take };
    for (refused, why) in [
        (
            bench.place(ClipSource::Asset { asset: song }).err(),
            &asset_is_audio,
        ),
        (bench.place(follow(shot)).err(), &audio_only),
        (bench.place(pinned(heard)).err(), &audio_only),
        (
            bench.play(PlaybackSource::Asset { asset: song }).err(),
            &asset_is_audio,
        ),
        (bench.play(played(None)).err(), &audio_only),
        (bench.play(played(Some(heard))).err(), &audio_only),
    ] {
        assert_eq!(refused.as_ref(), Some(why));
    }
    assert_eq!(bench.root.snapshot(bench.project), before);
    assert!(
        asset_is_audio
            .to_string()
            .contains("is audio, which can't be played or placed on the Timeline yet")
    );

    // Its other Take has a picture, but a Clip of it can't change to the one
    // that hasn't.
    let clip = bench.place(pinned(seen)).unwrap();
    for take in [Some(heard), None] {
        let pin = Command::PinClip {
            project: bench.project,
            clip,
            take,
        };
        assert_eq!(bench.root.send(pin).err().as_ref(), Some(&audio_only));
    }
}

/// A Run selects the Take it yields, so a Clip can come to follow one with no
/// picture. It then shows nothing, and an Export says why it can't show it.
#[test]
fn a_clip_whose_shot_moves_on_to_an_audio_only_take_shows_nothing() {
    let bench = Bench::new();
    let (song, still) = (bench.import("tone.wav"), bench.import("quadrants.png"));
    let shot = bench.shot("Lighthouse");
    let seen = bench.take_of(shot, &[still]);
    let clip = bench.place(follow(shot)).unwrap();
    let project = bench.project;
    let events = bench.root.engine.subscribe();
    let playing = bench
        .play(PlaybackSource::Shot { shot, take: None })
        .unwrap();
    let lit = bench.play(PlaybackSource::Timeline).unwrap();
    assert!(bench.brightness(lit) > 0);

    let heard = bench.take_of(shot, &[song]);

    let audio_only = Error::TakeIsAudioOnly {
        owner: shot.into(),
        take: heard,
    };
    let stopped = loop {
        match events.recv_timeout(PATIENCE).expect("playback_stopped") {
            Event::PlaybackStopped { stream, reason, .. } if stream == playing => break reason,
            _ => {}
        }
    };
    assert_eq!(
        stopped,
        PlaybackStopReason::Failed {
            reason: audio_only.to_string()
        }
    );
    assert_eq!(
        bench.root.snapshot(project).project.clip_media(clip),
        None,
        "it shows nothing"
    );
    let dark = bench.play(PlaybackSource::Timeline).unwrap();
    assert_eq!(
        bench.brightness(dark),
        0,
        "a gap, as for a Shot not yet made"
    );
    let export = |name: &str| {
        bench.root.send(Command::Export {
            project,
            codec: ExportCodec::Vp9,
            path: bench.root.bundles().join(name),
            range: None,
        })
    };
    assert_eq!(export("silent.webm"), Err(audio_only));
    // The Clip is still the user's to move, and to undo.
    let moved = Command::MoveClip {
        project,
        clip,
        track: None,
        start: r(2, 1),
    };
    bench.root.apply(moved).unwrap();
    bench
        .root
        .apply(Command::RemoveClip { project, clip })
        .unwrap();
    bench.root.undo(project).unwrap();
    let select = Command::SelectTake {
        project,
        owner: shot.into(),
        take: seen,
    };
    bench.root.apply(select).unwrap();
    let shown = bench.root.snapshot(project).project;
    assert_eq!(
        shown.clip_media(clip).map(Asset::kind),
        Some(MediaKind::Image)
    );
}

#[test]
fn a_take_holding_picture_and_sound_plays_and_places_its_picture() {
    let bench = Bench::new();
    let (song, still) = (bench.import("tone.wav"), bench.import("quadrants.png"));
    let both = bench.shot("Lighthouse");
    // The sound's Output Node comes first.
    bench.take_of(both, &[song, still]);
    let picture = bench.shot("Harbour");
    bench.take_of(picture, &[still]);

    let played = |shot| {
        let stream = bench
            .play(PlaybackSource::Shot { shot, take: None })
            .unwrap();
        bench.brightness(stream)
    };

    assert!(played(both) > 0, "it shows a picture");
    assert_eq!(played(both), played(picture), "the picture it was given");
    let clip = bench.place(follow(both)).unwrap();
    let project = bench.root.snapshot(bench.project).project;
    let shown = project.clip_media(clip).expect("a picture");
    assert_eq!(shown.kind(), MediaKind::Image);
}

#[test]
fn seeding_skips_a_shot_whose_take_is_only_audio_and_says_so() {
    let bench = Bench::new();
    let (song, video) = (bench.import("tone.wav"), bench.import("counter-vp9.webm"));
    let unmade = bench.shot("Unmade");
    let narrated = bench.shot("Narrated");
    bench.take_of(narrated, &[song]);
    let both = bench.shot("Lighthouse");
    bench.take_of(both, &[song, video]);

    let reply = bench.root.send(Command::SeedTimeline {
        project: bench.project,
        track: None,
    });

    let Ok(Reply::TimelineSeeded {
        placed,
        skipped,
        audio_only,
        ..
    }) = reply
    else {
        panic!("expected TimelineSeeded, got {reply:?}");
    };
    assert_eq!(skipped, [unmade, narrated]);
    assert_eq!(audio_only, [narrated], "the other has no Take");
    let timeline = bench.root.snapshot(bench.project).project.timeline;
    let clips = &timeline.tracks[0].clips;
    assert_eq!(clips.iter().map(|clip| clip.id).collect::<Vec<_>>(), placed);
    let [clip] = &clips[..] else {
        panic!("expected one Clip, got {clips:?}");
    };
    assert_eq!((&clip.source, clip.out_point), (&follow(both), r(1, 1)));
}

#[test]
fn audio_and_what_it_is_refused_cross_the_wire() {
    let engine = Headless::start();
    let mut client = engine.client();
    let mut send = |command| client.request(Request::new(command));
    let opened = send(Command::CreateProject {
        path: engine.bundles(),
        name: "Pilot".to_owned(),
        script: String::new(),
        edit_rate: studio_core::EditRate::new(24, 1).unwrap(),
        primary_format: studio_core::Format::new(128, 96).unwrap(),
    });
    let Ok(Reply::Opened { project, .. }) = opened else {
        panic!("expected Opened, got {opened:?}");
    };
    let imported = send(Command::ImportMedia {
        project,
        path: fixture("tone-cover.mp3"),
    });
    let Ok(Reply::AssetImported { asset, .. }) = imported else {
        panic!("expected AssetImported, got {imported:?}");
    };
    let added = send(Command::AddTrack {
        project,
        kind: TrackKind::Video,
    });
    let Ok(Reply::TrackAdded { track, .. }) = added else {
        panic!("expected TrackAdded, got {added:?}");
    };

    let snapshot = send(Command::Snapshot { project });
    let placed = send(Command::PlaceClip {
        project,
        track,
        source: ClipSource::Asset { asset },
        start: Rational::ZERO,
        in_point: Rational::ZERO,
        out_point: r(1, 4),
    });
    let played = send(Command::StartPlayback {
        project,
        source: PlaybackSource::Asset { asset },
        start: Rational::ZERO,
        range: None,
        looping: false,
        paused: true,
    });

    let Ok(Reply::Snapshot { snapshot }) = snapshot else {
        panic!("expected Snapshot, got {snapshot:?}");
    };
    let [held] = &snapshot.project.assets[..] else {
        panic!("expected one Asset, got {:?}", snapshot.project.assets);
    };
    let MediaSpec::Audio(audio) = &held.spec else {
        panic!("expected audio, got {:?}", held.spec);
    };
    assert_eq!((audio.sample_rate, audio.duration), (44_100, r(1, 4)));
    assert_eq!(placed, Err(Error::AssetIsAudio { asset }));
    assert_eq!(played, Err(Error::AssetIsAudio { asset }));
}
