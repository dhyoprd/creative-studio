//! Ticket #80: playing a Shot's Take or an imported Asset, as frames on a
//! stream, through the in-process Command/Event API of the test composition
//! root and over JSON-RPC 2.0 against the real headless binary.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use common::headless::{Client, Headless};
use common::shot::{Shot, yielded};
use common::{TestRoot, blob};
use studio_core::api::{Command, ConnectionCommand, ConnectionReply, Event, Reply, Request};
use studio_core::{
    EditRate, Format, Frame, FrameRequest, FrameStreamId, MediaReader, ParamValue, PixelFormat,
    PlaybackSource, PlaybackStopReason, ProjectId, Rational, Revision, TakeId,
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

#[test]
fn a_takes_playback_starts_paused_presents_frames_and_follows_the_commands() {
    let root = TestRoot::new();
    let (project, bundle, _) = create_project(&root, "Pilot");
    let shot = Shot::in_project(&root, project);
    // Two seconds (48 frames) at 24 fps, so pausing after resuming has time.
    root.apply(Command::SetParam {
        project,
        shot: shot.shot,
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
