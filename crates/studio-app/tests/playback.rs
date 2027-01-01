//! Ticket #80: playing a Shot's Take or an imported Asset, as frames on a
//! stream, through the in-process Command/Event API of the test composition
//! root and over JSON-RPC 2.0 against the real headless binary.
//! Ticket #82: playing the Timeline, including across edits made while it
//! plays.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use common::headless::{Client, Headless};
use common::shot::{Shot, yielded};
use common::{TestRoot, blob};
use studio_core::api::{
    Command, ConnectionCommand, ConnectionReply, Event, Mutation, Reply, Request,
};
use studio_core::{
    ClipId, ClipSource, EditRate, Format, Frame, FrameRequest, FrameStreamId, MediaReader,
    ParamValue, PixelFormat, PlaybackSource, PlaybackStopReason, ProjectId, Rational, Revision,
    ShotId, TakeId, TimeRange, TrackId, TrackKind,
};
use studio_media::{Decoding, Reader};
use studio_ml::test_provider::{Stamp, read_stamp};

const WIDTH: u32 = 128;
const HEIGHT: u32 = 96;
const FPS: u32 = 24;
/// How long a test waits for an event or a presented frame.
const PATIENCE: Duration = Duration::from_secs(60);

fn r(num: i64, den: u32) -> Rational {
    Rational::new(num, den).unwrap()
}

/// The MediaReader contract suite's fixtures, shared with `studio-media`.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures")
        .join(name)
}

/// Creates `<name>.studio` at 128x96 and 24 fps, small enough for the test
/// Provider and playback to be quick.
fn create_project(root: &TestRoot, name: &str) -> (ProjectId, PathBuf, Revision) {
    match root
        .send(Command::CreateProject {
            path: root.bundles().to_owned(),
            name: name.to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(FPS, 1).unwrap(),
            primary_format: Format::new(WIDTH, HEIGHT).unwrap(),
        })
        .expect("create project")
    {
        Reply::Opened {
            project,
            bundle,
            revision,
        } => (project, bundle, revision),
        other => panic!("expected Opened, got {other:?}"),
    }
}

/// The seed the test Provider stamped into `take`'s media, read from the
/// bundle's blob.
fn seed_of(root: &TestRoot, bundle: &Path, shot: &Shot<'_>, take: TakeId) -> u64 {
    let (takes, _) = shot.takes();
    let take = takes.iter().find(|t| t.id == take).expect("the Take");
    let asset_id = take.outputs[0].asset;
    let project = root.snapshot(shot.project).project;
    let asset = project
        .assets
        .iter()
        .find(|a| a.id == asset_id)
        .expect("the Take's Asset");
    let file = blob(bundle, &asset.blob.to_hex());
    let reader = Reader::new(Decoding::Software);
    let mut stream = reader
        .open(&file, FrameRequest::new(PixelFormat::Nv12))
        .expect("open the Take's media");
    let frame = stream.next_frame().expect("decode").expect("a first frame");
    let stamp = read_stamp(&frame).expect("the test Provider's stamp");
    assert_eq!(stamp.frame, 0);
    stamp.seed
}

/// Starts playback of `source` with no range and no looping, returning its
/// stream.
fn start_playback(
    root: &TestRoot,
    project: ProjectId,
    source: PlaybackSource,
    start: Rational,
    paused: bool,
) -> FrameStreamId {
    match root
        .send(Command::StartPlayback {
            project,
            source,
            start,
            range: None,
            looping: false,
            paused,
        })
        .expect("start playback")
    {
        Reply::PlaybackStarted { stream } => stream,
        other => panic!("expected PlaybackStarted, got {other:?}"),
    }
}

fn pause_playback(root: &TestRoot, project: ProjectId, stream: FrameStreamId) -> Rational {
    match root
        .send(Command::PausePlayback { project, stream })
        .expect("pause playback")
    {
        Reply::PlaybackPaused {
            stream: paused,
            pts,
        } => {
            assert_eq!(paused, stream);
            pts
        }
        other => panic!("expected PlaybackPaused, got {other:?}"),
    }
}

fn resume_playback(root: &TestRoot, project: ProjectId, stream: FrameStreamId) {
    assert_eq!(
        root.send(Command::ResumePlayback { project, stream })
            .expect("resume playback"),
        Reply::PlaybackResumed { stream }
    );
}

fn seek_playback(root: &TestRoot, project: ProjectId, stream: FrameStreamId, time: Rational) {
    assert_eq!(
        root.send(Command::SeekPlayback {
            project,
            stream,
            time,
        })
        .expect("seek playback"),
        Reply::PlaybackSeeked { stream }
    );
}

fn stop_playback(root: &TestRoot, project: ProjectId, stream: FrameStreamId) {
    assert_eq!(
        root.send(Command::StopPlayback { project, stream })
            .expect("stop playback"),
        Reply::PlaybackStopped { stream }
    );
}

/// Every event from `events` up to and including the one `last` accepts.
fn events_until(
    events: &Receiver<Event>,
    what: &str,
    mut last: impl FnMut(&Event) -> bool,
) -> Vec<Event> {
    let deadline = Instant::now() + PATIENCE;
    let mut seen = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            panic!("timed out waiting for {what}; saw {seen:#?}");
        }
        match events.recv_timeout(left) {
            Ok(event) => {
                let done = last(&event);
                seen.push(event);
                if done {
                    return seen;
                }
            }
            Err(error) => panic!("timed out waiting for {what}: {error}; saw {seen:#?}"),
        }
    }
}

/// The next event from `events` that `wanted` accepts, skipping others.
fn next_event(events: &Receiver<Event>, what: &str, wanted: impl FnMut(&Event) -> bool) -> Event {
    events_until(events, what, wanted)
        .pop()
        .expect("events_until returns the last event")
}

/// Waits for `stream` to present a frame at `pts`, and returns it.
fn wait_frame(root: &TestRoot, stream: FrameStreamId, pts: Rational) -> Frame {
    let deadline = Instant::now() + PATIENCE;
    let mut last = None;
    loop {
        if let Some(frame) = root.previews.read_back(stream) {
            if frame.pts == pts {
                return frame;
            }
            last = Some(frame.pts);
        }
        assert!(
            Instant::now() < deadline,
            "stream {stream:?} never showed a frame at {pts}; last was {last:?}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Waits for `stream` to present a frame after `after`, and returns it.
fn wait_past(root: &TestRoot, stream: FrameStreamId, after: Rational) -> Frame {
    let deadline = Instant::now() + PATIENCE;
    let mut last = None;
    loop {
        if let Some(frame) = root.previews.read_back(stream) {
            if frame.pts > after {
                return frame;
            }
            last = Some(frame.pts);
        }
        assert!(
            Instant::now() < deadline,
            "stream {stream:?} never advanced past {after}; last was {last:?}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn assert_stamp(frame: &Frame, seed: u64, index: u32) {
    assert_eq!(
        read_stamp(frame),
        Some(Stamp { seed, frame: index }),
        "the frame at pts {} is not frame {index} of seed {seed:#x}",
        frame.pts
    );
}

fn assert_showing(root: &TestRoot, stream: FrameStreamId, pts: Rational, seed: u64, index: u32) {
    let shown = root.previews.read_back(stream).expect("a presented frame");
    assert_eq!(shown.pts, pts);
    assert_stamp(&shown, seed, index);
}

/// The mean red channel of a read-back RGBA frame, for the counter fixture.
fn brightness(frame: &Frame) -> u32 {
    assert_eq!(frame.format, PixelFormat::Rgba8);
    let red: u64 = frame
        .data
        .chunks_exact(4)
        .map(|pixel| u64::from(pixel[0]))
        .sum();
    (red / u64::from(frame.width * frame.height)) as u32
}

/// A Clip following its Shot's selected Take.
fn follow(shot: ShotId) -> ClipSource {
    ClipSource::Shot {
        shot,
        pinned_take: None,
        output: None,
    }
}

fn add_track(root: &TestRoot, project: ProjectId) -> TrackId {
    match root
        .send(Command::AddTrack {
            project,
            kind: TrackKind::Video,
        })
        .expect("add track")
    {
        Reply::TrackAdded { track, .. } => track,
        other => panic!("expected TrackAdded, got {other:?}"),
    }
}

/// Places `source` on `track` at `start`, showing it from `in_point` to
/// `out_point`.
fn place(
    root: &TestRoot,
    project: ProjectId,
    track: TrackId,
    source: ClipSource,
    start: Rational,
    (in_point, out_point): (Rational, Rational),
) -> ClipId {
    match root
        .send(Command::PlaceClip {
            project,
            track,
            source,
            start,
            in_point,
            out_point,
            with_sound: false,
        })
        .expect("place clip")
    {
        Reply::ClipPlaced { clip, .. } => clip,
        other => panic!("expected ClipPlaced, got {other:?}"),
    }
}

/// Asserts `stream` shows a black frame at `pts`.
fn assert_black_at(root: &TestRoot, project: ProjectId, stream: FrameStreamId, pts: Rational) {
    seek_playback(root, project, stream, pts);
    let frame = wait_frame(root, stream, pts);
    assert_eq!(
        read_stamp(&frame),
        None,
        "the frame at pts {pts} should be black, not a stamped Take frame"
    );
    assert_eq!(
        brightness(&frame),
        0,
        "the frame at pts {pts} should be black"
    );
}

/// Waits for `stream` to show a frame at `pts` carrying `expected`'s stamp,
/// or no stamp when `expected` is `None`, and returns it.
fn wait_for_stamp(
    root: &TestRoot,
    stream: FrameStreamId,
    pts: Rational,
    expected: Option<Stamp>,
) -> Frame {
    let deadline = Instant::now() + PATIENCE;
    let mut last = None;
    loop {
        if let Some(frame) = root.previews.read_back(stream)
            && frame.pts == pts
        {
            let stamp = read_stamp(&frame);
            if stamp == expected {
                return frame;
            }
            last = Some(stamp);
        }
        assert!(
            Instant::now() < deadline,
            "stream {stream:?} never showed stamp {expected:?} at {pts}; last was {last:?}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The whole frame index `pts` falls on at 24 fps.
fn frame_index(pts: Rational) -> u32 {
    let frames = pts
        .checked_mul(Rational::whole(i64::from(FPS)))
        .expect("a frame time");
    assert_eq!(frames.den(), 1, "{pts} is not on the 24 fps frame grid");
    u32::try_from(frames.num()).expect("a frame index")
}

#[test]
fn a_takes_playback_starts_paused_presents_frames_and_follows_the_commands() {
    let root = TestRoot::new();
    let (project, bundle, _) = create_project(&root, "Pilot");
    let shot = Shot::in_project(&root, project);
    // Two seconds (48 frames) at 24 fps, so pausing after resuming has time.
    root.apply(Command::SetParam {
        project,
        owner: shot.shot.into(),
        node: shot.video,
        name: "duration".to_owned(),
        value: Some(ParamValue::Rational(Rational::whole(2))),
    })
    .unwrap();
    let (_, run_events) = shot.run_to_end();
    let take = yielded(&run_events);
    let seed = seed_of(&root, &bundle, &shot, take);
    let source = PlaybackSource::Shot {
        shot: shot.shot,
        take: Some(take),
    };
    let events = root.engine.subscribe();

    let stream = start_playback(&root, project, source, Rational::ZERO, true);
    let started = next_event(
        &events,
        "playback_started",
        |event| matches!(event, Event::PlaybackStarted { stream: s, .. } if *s == stream),
    );
    assert_eq!(started, Event::PlaybackStarted { project, stream });

    let shown = wait_frame(&root, stream, Rational::ZERO);
    assert_eq!((shown.width, shown.height), (WIDTH, HEIGHT));
    assert_stamp(&shown, seed, 0);

    let frame2 = r(2, 24);
    seek_playback(&root, project, stream, frame2);
    let shown = wait_frame(&root, stream, frame2);
    assert_stamp(&shown, seed, 2);

    // Pausing an already paused playback reports its position and emits it.
    assert_eq!(pause_playback(&root, project, stream), frame2);
    let paused = next_event(
        &events,
        "playback_paused",
        |event| matches!(event, Event::PlaybackPaused { stream: s, .. } if *s == stream),
    );
    assert_eq!(
        paused,
        Event::PlaybackPaused {
            project,
            stream,
            pts: frame2,
        }
    );

    // Resuming plays on past frame 2.
    resume_playback(&root, project, stream);
    let advanced = wait_past(&root, stream, frame2);
    assert!(advanced.pts < Rational::whole(2));

    // Pausing while playing reports and emits where it paused.
    let pts = pause_playback(&root, project, stream);
    assert!(pts > frame2, "paused at {pts}, after seeking to {frame2}");
    assert!(pts < Rational::whole(2), "paused at {pts}, past the Take");
    let paused = next_event(
        &events,
        "playback_paused",
        |event| matches!(event, Event::PlaybackPaused { stream: s, pts: p, .. } if *s == stream && *p == pts),
    );
    assert_eq!(
        paused,
        Event::PlaybackPaused {
            project,
            stream,
            pts,
        }
    );

    stop_playback(&root, project, stream);
    let stopped = next_event(
        &events,
        "playback_stopped",
        |event| matches!(event, Event::PlaybackStopped { stream: s, .. } if *s == stream),
    );
    let Event::PlaybackStopped {
        project: stopped_project,
        stream: stopped_stream,
        reason,
        dropped_frames: _,
    } = stopped
    else {
        unreachable!("next_event matched PlaybackStopped");
    };
    assert_eq!((stopped_project, stopped_stream), (project, stream));
    assert_eq!(reason, PlaybackStopReason::Stopped);
}

#[test]
fn playback_never_bumps_the_revision_or_disturbs_undo() {
    let root = TestRoot::new();
    let (project, _, _) = create_project(&root, "Pilot");
    let asset = root.import(project, fixture("quadrants.png"));
    let before = root.snapshot(project).revision;
    let applied = root
        .set_script(project, "Open on a lighthouse at dusk.")
        .unwrap();
    assert_eq!(applied, Revision(before.0 + 1));
    let revision = root.snapshot(project).revision;
    let events = root.engine.subscribe();

    let mut seen = Vec::new();
    let stream = start_playback(
        &root,
        project,
        PlaybackSource::Asset { asset },
        Rational::ZERO,
        true,
    );
    seen.extend(events_until(
        &events,
        "playback_started",
        |event| matches!(event, Event::PlaybackStarted { stream: s, .. } if *s == stream),
    ));
    assert_eq!(root.snapshot(project).revision, revision);

    seek_playback(&root, project, stream, r(1, 1));
    let shown = wait_frame(&root, stream, r(1, 1));
    assert_eq!((shown.width, shown.height), (WIDTH, HEIGHT));
    assert_eq!(root.snapshot(project).revision, revision);

    assert_eq!(pause_playback(&root, project, stream), r(1, 1));
    seen.extend(events_until(
        &events,
        "playback_paused",
        |event| matches!(event, Event::PlaybackPaused { stream: s, .. } if *s == stream),
    ));
    assert_eq!(root.snapshot(project).revision, revision);

    stop_playback(&root, project, stream);
    seen.extend(events_until(
        &events,
        "playback_stopped",
        |event| matches!(event, Event::PlaybackStopped { stream: s, .. } if *s == stream),
    ));
    let stopped = seen.last().expect("the stop event");
    assert_eq!(
        stopped,
        &Event::PlaybackStopped {
            project,
            stream,
            reason: PlaybackStopReason::Stopped,
            dropped_frames: 0,
        }
    );
    assert_eq!(root.snapshot(project).revision, revision);
    assert!(
        seen.iter()
            .all(|event| event.revision().is_none() && !matches!(event, Event::Changed { .. })),
        "playback events carry no revision: {seen:#?}"
    );
    let tail: Vec<Event> = events.try_iter().collect();
    assert!(
        tail.iter().all(|event| event.revision().is_none()),
        "{tail:#?}"
    );

    let undo = root.undo(project).unwrap();
    assert_eq!(undo, Revision(revision.0 + 1));
    let snapshot = root.snapshot(project);
    assert_eq!(snapshot.revision, undo);
    assert_eq!(snapshot.project.script, "");
    assert!(snapshot.project.assets.iter().any(|a| a.id == asset));
}

/// As far as a screen goes, which is white where there is a lamp.
#[test]
fn a_picture_brighter_than_a_screen_shows_like_any_other() {
    let root = TestRoot::new();
    let (project, _, _) = create_project(&root, "Pilot");
    for name in ["bright.exr", "bright.hdr"] {
        let asset = root.import(project, fixture(name));
        let source = PlaybackSource::Asset { asset };

        let stream = start_playback(&root, project, source, Rational::ZERO, true);

        let shown = wait_frame(&root, stream, Rational::ZERO);
        let quarters = [(1, 1), (3, 1), (1, 3), (3, 3)];
        let colors = quarters.map(|(x, y)| {
            let at = (y * shown.height / 4 * shown.width + x * shown.width / 4) as usize * 4;
            [0, 1, 2].map(|channel| shown.data[at + channel])
        });
        let expected = [[188, 0, 0], [0, 255, 0], [0, 0, 137], [255; 3]];
        for (color, expected) in colors.as_flattened().iter().zip(expected.as_flattened()) {
            assert!(color.abs_diff(*expected) <= 8, "{name}: {colors:?}");
        }
        stop_playback(&root, project, stream);
    }
}

#[test]
fn closing_the_project_stops_its_playbacks_with_project_closed() {
    let root = TestRoot::new();
    let (project, _, _) = create_project(&root, "Pilot");
    let asset = root.import(project, fixture("quadrants.png"));
    let events = root.engine.subscribe();
    let paused = start_playback(
        &root,
        project,
        PlaybackSource::Asset { asset },
        Rational::ZERO,
        true,
    );
    let playing = start_playback(
        &root,
        project,
        PlaybackSource::Asset { asset },
        Rational::ZERO,
        false,
    );
    assert_ne!(paused, playing);

    assert_eq!(
        root.send(Command::CloseProject { project })
            .expect("close project"),
        Reply::Closed { project }
    );

    let mut stopped = BTreeMap::new();
    while stopped.len() < 2 {
        let event = next_event(&events, "playback_stopped for every session", |event| {
            matches!(event, Event::PlaybackStopped { .. })
        });
        let Event::PlaybackStopped {
            project: stopped_project,
            stream,
            reason,
            dropped_frames,
        } = event
        else {
            unreachable!("next_event matched PlaybackStopped");
        };
        assert_eq!(stopped_project, project);
        assert_eq!(reason, PlaybackStopReason::ProjectClosed);
        assert!(stopped.insert(stream, dropped_frames).is_none());
    }
    assert!(stopped.contains_key(&paused));
    assert!(stopped.contains_key(&playing));
    assert_eq!(stopped[&paused], 0, "a paused playback drops no frames");
}

#[test]
fn several_playbacks_run_at_once_and_are_controlled_independently() {
    let root = TestRoot::new();
    let (project, bundle, _) = create_project(&root, "Pilot");
    let shot = Shot::in_project(&root, project);
    let (_, run_events) = shot.run_to_end();
    let take = yielded(&run_events);
    let seed = seed_of(&root, &bundle, &shot, take);
    let source = PlaybackSource::Shot {
        shot: shot.shot,
        take: Some(take),
    };
    let events = root.engine.subscribe();

    let frame2 = r(2, 24);
    let frame4 = r(4, 24);
    let a = start_playback(&root, project, source.clone(), Rational::ZERO, true);
    let b = start_playback(&root, project, source, frame2, true);
    assert_ne!(a, b, "each playback gets its own stream");

    let shown = wait_frame(&root, a, Rational::ZERO);
    assert_stamp(&shown, seed, 0);
    let shown = wait_frame(&root, b, frame2);
    assert_stamp(&shown, seed, 2);

    // Pausing A reports and announces A's position; B stays where it was.
    assert_eq!(pause_playback(&root, project, a), Rational::ZERO);
    let paused = next_event(
        &events,
        "A paused",
        |event| matches!(event, Event::PlaybackPaused { stream: s, .. } if *s == a),
    );
    assert_eq!(
        paused,
        Event::PlaybackPaused {
            project,
            stream: a,
            pts: Rational::ZERO,
        }
    );
    assert_showing(&root, b, frame2, seed, 2);

    // Seeking B moves only B.
    seek_playback(&root, project, b, frame4);
    let shown = wait_frame(&root, b, frame4);
    assert_stamp(&shown, seed, 4);
    assert_showing(&root, a, Rational::ZERO, seed, 0);

    // Seeking A moves only A.
    let frame1 = r(1, 24);
    seek_playback(&root, project, a, frame1);
    let shown = wait_frame(&root, a, frame1);
    assert_stamp(&shown, seed, 1);
    assert_showing(&root, b, frame4, seed, 4);

    // Stopping A leaves B live and controllable.
    stop_playback(&root, project, a);
    let stopped_a = next_event(
        &events,
        "A stopped",
        |event| matches!(event, Event::PlaybackStopped { stream: s, .. } if *s == a),
    );
    assert_eq!(
        stopped_a,
        Event::PlaybackStopped {
            project,
            stream: a,
            reason: PlaybackStopReason::Stopped,
            dropped_frames: 0,
        }
    );

    assert_eq!(pause_playback(&root, project, b), frame4);
    let paused_b = next_event(
        &events,
        "B paused",
        |event| matches!(event, Event::PlaybackPaused { stream: s, .. } if *s == b),
    );
    assert_eq!(
        paused_b,
        Event::PlaybackPaused {
            project,
            stream: b,
            pts: frame4,
        }
    );
    assert_showing(&root, b, frame4, seed, 4);

    stop_playback(&root, project, b);
    let stopped_b = next_event(
        &events,
        "B stopped",
        |event| matches!(event, Event::PlaybackStopped { stream: s, .. } if *s == b),
    );
    assert_eq!(
        stopped_b,
        Event::PlaybackStopped {
            project,
            stream: b,
            reason: PlaybackStopReason::Stopped,
            dropped_frames: 0,
        }
    );
}

#[test]
fn an_imported_asset_plays_paused_to_a_seeked_time() {
    let root = TestRoot::new();
    let (project, _, _) = create_project(&root, "Pilot");
    let asset = root.import(project, fixture("counter-vp9.webm"));
    let events = root.engine.subscribe();
    let stream = start_playback(
        &root,
        project,
        PlaybackSource::Asset { asset },
        Rational::ZERO,
        true,
    );
    let started = next_event(
        &events,
        "playback_started",
        |event| matches!(event, Event::PlaybackStarted { stream: s, .. } if *s == stream),
    );
    assert_eq!(started, Event::PlaybackStarted { project, stream });

    let first = wait_frame(&root, stream, Rational::ZERO);
    assert_eq!((first.width, first.height), (WIDTH, HEIGHT));
    assert_eq!(first.format, PixelFormat::Rgba8);

    // Frame 6 of the 24 fps counter starts at 1/4 s.
    let at = r(1, 4);
    seek_playback(&root, project, stream, at);
    let shown = wait_frame(&root, stream, at);
    assert_eq!(shown.pts, at);
    assert_eq!((shown.width, shown.height), (WIDTH, HEIGHT));
    assert!(
        brightness(&shown) > brightness(&first) + 10,
        "the seeked frame is brighter than frame 0: {} vs {}",
        brightness(&shown),
        brightness(&first)
    );

    stop_playback(&root, project, stream);
    let stopped = next_event(
        &events,
        "playback_stopped",
        |event| matches!(event, Event::PlaybackStopped { stream: s, .. } if *s == stream),
    );
    assert_eq!(
        stopped,
        Event::PlaybackStopped {
            project,
            stream,
            reason: PlaybackStopReason::Stopped,
            dropped_frames: 0,
        }
    );
}

#[test]
fn timeline_playback_resolves_clips_gaps_and_the_shorter_take_rule() {
    let root = TestRoot::new();
    let (project, bundle, _) = create_project(&root, "Pilot");

    // Shot A has a half-second Take: 12 frames at 24 fps.
    let a = Shot::in_project(&root, project);
    let (_, a_events) = a.run_to_end();
    let a_take = yielded(&a_events);
    let a_seed = seed_of(&root, &bundle, &a, a_take);

    // Shot B has a 12-frame Take, then a shorter selected Take a quarter of
    // a second long: 6 frames.
    let b = Shot::in_project(&root, project);
    b.run_to_end();
    root.apply(Command::SetParam {
        project,
        owner: b.shot.into(),
        node: b.video,
        name: "duration".to_owned(),
        value: Some(ParamValue::Rational(r(1, 4))),
    })
    .unwrap();
    let (_, b_events) = b.run_to_end();
    let b_take = yielded(&b_events);
    let b_seed = seed_of(&root, &bundle, &b, b_take);
    let (b_takes, b_selected) = b.takes();
    assert_eq!(b_takes.len(), 2, "Shot B has its long and short Takes");
    assert_eq!(b_selected, Some(b_take));

    let bottom = add_track(&root, project);
    let top = add_track(&root, project);
    // On the bottom Track: A covers 0..12/24, a four-frame gap follows,
    // then B is stored as 16/24..24/24 with an out point of 8/24, though
    // its shorter selected Take runs out at 22/24.
    place(
        &root,
        project,
        bottom,
        follow(a.shot),
        Rational::ZERO,
        (Rational::ZERO, r(12, 24)),
    );
    let clip_b = place(
        &root,
        project,
        bottom,
        follow(b.shot),
        r(16, 24),
        (Rational::ZERO, r(8, 24)),
    );
    // On the top Track, A overlays B at 18/24..20/24 with frames 1 and 2.
    place(
        &root,
        project,
        top,
        follow(a.shot),
        r(18, 24),
        (r(1, 24), r(3, 24)),
    );

    let stream = start_playback(
        &root,
        project,
        PlaybackSource::Timeline,
        Rational::ZERO,
        true,
    );
    let shown = wait_frame(&root, stream, Rational::ZERO);
    assert_stamp(&shown, a_seed, 0);

    // Before the end of A, its frames show from its in point.
    seek_playback(&root, project, stream, r(5, 24));
    assert_stamp(&wait_frame(&root, stream, r(5, 24)), a_seed, 5);
    seek_playback(&root, project, stream, r(11, 24));
    assert_stamp(&wait_frame(&root, stream, r(11, 24)), a_seed, 11);

    // At A's end and through the gap, no Clip shows: black.
    assert_black_at(&root, project, stream, r(12, 24));
    assert_black_at(&root, project, stream, r(15, 24));

    // B starts at 16/24 from its in point, showing the shorter Take.
    seek_playback(&root, project, stream, r(16, 24));
    assert_stamp(&wait_frame(&root, stream, r(16, 24)), b_seed, 0);
    seek_playback(&root, project, stream, r(17, 24));
    assert_stamp(&wait_frame(&root, stream, r(17, 24)), b_seed, 1);

    // The top Track wins where it overlaps B.
    seek_playback(&root, project, stream, r(18, 24));
    assert_stamp(&wait_frame(&root, stream, r(18, 24)), a_seed, 1);
    seek_playback(&root, project, stream, r(19, 24));
    assert_stamp(&wait_frame(&root, stream, r(19, 24)), a_seed, 2);

    // Past the overlay, B shows again until its Take's 6 frames run out.
    seek_playback(&root, project, stream, r(20, 24));
    assert_stamp(&wait_frame(&root, stream, r(20, 24)), b_seed, 4);
    seek_playback(&root, project, stream, r(21, 24));
    assert_stamp(&wait_frame(&root, stream, r(21, 24)), b_seed, 5);
    assert_black_at(&root, project, stream, r(22, 24));
    assert_black_at(&root, project, stream, r(23, 24));

    // The shorter-Take rule only shortens what shows: stored Clip points stand.
    let snapshot = root.snapshot(project);
    let (_, stored) = snapshot
        .project
        .timeline
        .clip(clip_b)
        .expect("Clip B is on the Timeline");
    assert_eq!(
        (stored.start, stored.in_point, stored.out_point),
        (r(16, 24), Rational::ZERO, r(8, 24))
    );

    stop_playback(&root, project, stream);
}

#[test]
fn timeline_playback_loops_over_a_range() {
    let root = TestRoot::new();
    let (project, bundle, _) = create_project(&root, "Pilot");
    let shot = Shot::in_project(&root, project);
    let (_, events) = shot.run_to_end();
    let take = yielded(&events);
    let seed = seed_of(&root, &bundle, &shot, take);
    let track = add_track(&root, project);
    place(
        &root,
        project,
        track,
        follow(shot.shot),
        Rational::ZERO,
        (Rational::ZERO, r(12, 24)),
    );

    let start = r(2, 24);
    let end = r(5, 24);
    let stream = match root
        .send(Command::StartPlayback {
            project,
            source: PlaybackSource::Timeline,
            start,
            range: Some(TimeRange { start, end }),
            looping: true,
            paused: false,
        })
        .expect("start looping timeline playback")
    {
        Reply::PlaybackStarted { stream } => stream,
        other => panic!("expected PlaybackStarted, got {other:?}"),
    };

    let deadline = Instant::now() + PATIENCE;
    let mut seen: Vec<Rational> = Vec::new();
    let mut last: Option<(Rational, Option<Stamp>)> = None;
    // Seen in order: the range start, a frame inside the range, and the
    // range start again after wrapping.
    let looped = |seen: &[Rational]| -> bool {
        let Some(first) = seen.iter().position(|&pts| pts == start) else {
            return false;
        };
        let Some(middle) = seen[first + 1..]
            .iter()
            .position(|&pts| pts > start && pts < end)
            .map(|i| first + 1 + i)
        else {
            return false;
        };
        seen[middle + 1..].contains(&start)
    };
    loop {
        if let Some(frame) = root.previews.read_back(stream) {
            let stamp = read_stamp(&frame);
            if last != Some((frame.pts, stamp)) {
                let pts = frame.pts;
                assert!(
                    pts >= start && pts < end,
                    "played a frame outside the range: {pts}"
                );
                assert_eq!(
                    stamp,
                    Some(Stamp {
                        seed,
                        frame: frame_index(pts),
                    }),
                    "unexpected frame at {pts}"
                );
                seen.push(pts);
                last = Some((pts, stamp));
                if looped(&seen) {
                    break;
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "playback never wrapped back over the range; saw pts {seen:?}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        looped(&seen),
        "the observed sequence never went start, middle, wrap: {seen:?}"
    );

    stop_playback(&root, project, stream);
}

#[test]
fn a_changed_revision_replans_a_timeline_playback_mid_session() {
    let root = TestRoot::new();
    let (project, bundle, _) = create_project(&root, "Pilot");
    let a = Shot::in_project(&root, project);
    let (_, a_events) = a.run_to_end();
    let a_take = yielded(&a_events);
    let a_seed = seed_of(&root, &bundle, &a, a_take);
    let b = Shot::in_project(&root, project);
    root.apply(Command::Reroll {
        project,
        owner: b.shot.into(),
        node: b.video,
    })
    .unwrap();
    let (_, b_events) = b.run_to_end();
    let b_take = yielded(&b_events);
    let b_seed = seed_of(&root, &bundle, &b, b_take);
    assert_ne!(
        a_seed, b_seed,
        "the two Takes must be distinguishable by their stamps"
    );

    let bottom = add_track(&root, project);
    let top = add_track(&root, project);
    let span = (Rational::ZERO, r(12, 24));
    place(&root, project, bottom, follow(b.shot), Rational::ZERO, span);
    let clip_a = place(&root, project, top, follow(a.shot), Rational::ZERO, span);

    let before = root.snapshot(project).revision;
    let events = root.engine.subscribe();
    let playhead = r(2, 24);
    let stream = start_playback(&root, project, PlaybackSource::Timeline, playhead, true);
    let shown = wait_frame(&root, stream, playhead);
    assert_stamp(&shown, a_seed, 2);
    assert_eq!(root.snapshot(project).revision, before);

    // Moving the top Clip away leaves the paused playhead over the bottom
    // Clip: 16/24..28/24, so 2/24 is now B's frame 2.
    let after_edit = root
        .apply(Command::MoveClip {
            project,
            clip: clip_a,
            track: None,
            start: r(16, 24),
        })
        .unwrap();
    assert_eq!(after_edit, Revision(before.0 + 1));
    let changed = next_event(
        &events,
        "the move's changed event",
        |event| matches!(event, Event::Changed { project: p, .. } if *p == project),
    );
    assert_eq!(
        changed,
        Event::Changed {
            project,
            revision: after_edit,
            what: Mutation::MoveClip,
        }
    );

    // The live session replans at its paused playhead without being seeked.
    let replanned = wait_for_stamp(
        &root,
        stream,
        playhead,
        Some(Stamp {
            seed: b_seed,
            frame: 2,
        }),
    );
    assert_eq!(replanned.pts, playhead);
    assert_eq!(root.snapshot(project).revision, after_edit);

    // Seeking after the edit shows the moved top Clip at its new place:
    // 18/24 is two frames into it.
    let after_edit_time = r(18, 24);
    seek_playback(&root, project, stream, after_edit_time);
    let shown = wait_frame(&root, stream, after_edit_time);
    assert_stamp(&shown, a_seed, 2);
    assert_eq!(root.snapshot(project).revision, after_edit);

    stop_playback(&root, project, stream);
    assert_eq!(root.snapshot(project).revision, after_edit);
}

fn send(client: &mut Client, command: Command) -> Reply {
    client.request(Request::new(command)).expect("request")
}

/// The next event from the headless connection that `wanted` accepts.
fn client_event(client: &mut Client, mut wanted: impl FnMut(&Event) -> bool) -> Event {
    loop {
        let event = client.next_event();
        if wanted(&event) {
            return event;
        }
    }
}

#[test]
fn playback_commands_work_over_json_rpc_against_the_headless_binary() {
    let engine = Headless::start();
    let mut client = engine.client();
    let reply = send(
        &mut client,
        Command::CreateProject {
            path: engine.bundles(),
            name: "Pilot".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(FPS, 1).unwrap(),
            primary_format: Format::new(WIDTH, HEIGHT).unwrap(),
        },
    );
    let Reply::Opened { project, .. } = reply else {
        panic!("expected Opened, got {reply:?}");
    };
    let reply = send(
        &mut client,
        Command::ImportMedia {
            project,
            path: fixture("quadrants.png"),
        },
    );
    let Reply::AssetImported { asset, .. } = reply else {
        panic!("expected AssetImported, got {reply:?}");
    };
    match client.connection(ConnectionCommand::Subscribe { project }) {
        Ok(ConnectionReply::Subscribed {
            project: subscribed,
            ..
        }) => assert_eq!(subscribed, project),
        other => panic!("expected Subscribed, got {other:?}"),
    }

    let reply = send(
        &mut client,
        Command::StartPlayback {
            project,
            source: PlaybackSource::Asset { asset },
            start: Rational::ZERO,
            range: None,
            looping: false,
            paused: true,
        },
    );
    let Reply::PlaybackStarted { stream } = reply else {
        panic!("expected PlaybackStarted, got {reply:?}");
    };
    let started = client_event(
        &mut client,
        |event| matches!(event, Event::PlaybackStarted { stream: s, .. } if *s == stream),
    );
    assert_eq!(started, Event::PlaybackStarted { project, stream });

    // Pausing the paused playback reports and emits its start.
    assert_eq!(
        send(&mut client, Command::PausePlayback { project, stream }),
        Reply::PlaybackPaused {
            stream,
            pts: Rational::ZERO,
        }
    );
    let paused = client_event(
        &mut client,
        |event| matches!(event, Event::PlaybackPaused { stream: s, .. } if *s == stream),
    );
    assert_eq!(
        paused,
        Event::PlaybackPaused {
            project,
            stream,
            pts: Rational::ZERO,
        }
    );

    let at = Rational::whole(1);
    assert_eq!(
        send(
            &mut client,
            Command::SeekPlayback {
                project,
                stream,
                time: at,
            }
        ),
        Reply::PlaybackSeeked { stream }
    );
    assert_eq!(
        send(&mut client, Command::ResumePlayback { project, stream }),
        Reply::PlaybackResumed { stream }
    );
    let reply = send(&mut client, Command::PausePlayback { project, stream });
    let Reply::PlaybackPaused {
        stream: paused_stream,
        pts,
    } = reply
    else {
        panic!("expected PlaybackPaused, got {reply:?}");
    };
    assert_eq!(paused_stream, stream);
    assert!(
        pts >= at && pts < Rational::whole(5),
        "paused at {pts}, expected [1, 5)"
    );
    let paused = client_event(
        &mut client,
        |event| matches!(event, Event::PlaybackPaused { stream: s, pts: p, .. } if *s == stream && *p == pts),
    );
    assert_eq!(
        paused,
        Event::PlaybackPaused {
            project,
            stream,
            pts,
        }
    );

    assert_eq!(
        send(&mut client, Command::StopPlayback { project, stream }),
        Reply::PlaybackStopped { stream }
    );
    let stopped = client_event(
        &mut client,
        |event| matches!(event, Event::PlaybackStopped { stream: s, .. } if *s == stream),
    );
    let Event::PlaybackStopped {
        project: stopped_project,
        stream: stopped_stream,
        reason,
        dropped_frames: _,
    } = stopped
    else {
        unreachable!("client_event matched PlaybackStopped");
    };
    assert_eq!((stopped_project, stopped_stream), (project, stream));
    assert_eq!(reason, PlaybackStopReason::Stopped);
}
