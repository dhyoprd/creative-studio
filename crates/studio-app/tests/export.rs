//! Ticket #53: Exporting the Timeline to an AV1 or VP9 WebM, through the
//! in-process Command/Event API of the test composition root. What an Export
//! shows is read back from its file, frame stamp by frame stamp.

mod common;

use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use common::TestRoot;
use common::headless::Headless;
use common::shot::{Shot, yielded};
use studio_core::api::{Command, ConnectionCommand, Event, ExportOutcome, Reply, Request};
use studio_core::{
    ClipId, ClipSource, Error, ExportCodec, ExportId, ExportRecord, ExportSettings, Format,
    FrameRequest, MediaReader, MediaSpec, PixelFormat, ProjectId, Rational, ShotId, TakeId,
    TrackId, TrackKind, VideoSpec,
};
use studio_media::{Decoding, Reader};
use studio_ml::test_provider::{Stamp, read_stamp};

/// Small enough to encode quickly, and the test Provider renders at it.
const WIDTH: u32 = 128;
const HEIGHT: u32 = 96;

fn r(num: i64, den: u32) -> Rational {
    Rational::new(num, den).unwrap()
}

fn create(root: &TestRoot) -> ProjectId {
    match root
        .send(Command::CreateProject {
            path: root.bundles().to_owned(),
            name: "Pilot".to_owned(),
            script: String::new(),
            edit_rate: studio_core::EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(WIDTH, HEIGHT).unwrap(),
        })
        .unwrap()
    {
        Reply::Opened { project, .. } => project,
        other => panic!("expected Opened, got {other:?}"),
    }
}

fn add_track(root: &TestRoot, project: ProjectId) -> TrackId {
    match root
        .send(Command::AddTrack {
            project,
            kind: TrackKind::Video,
        })
        .unwrap()
    {
        Reply::TrackAdded { track, .. } => track,
        other => panic!("expected TrackAdded, got {other:?}"),
    }
}

/// Places `shot` on `track` at `start`, showing it from `from` to `to`.
fn place(
    root: &TestRoot,
    project: ProjectId,
    track: TrackId,
    shot: ShotId,
    start: Rational,
    (from, to): (Rational, Rational),
) -> ClipId {
    match root
        .send(Command::PlaceClip {
            project,
            track,
            source: ClipSource::Shot {
                shot,
                pinned_take: None,
            },
            start,
            in_point: from,
            out_point: to,
        })
        .unwrap()
    {
        Reply::ClipPlaced { clip, .. } => clip,
        other => panic!("expected ClipPlaced, got {other:?}"),
    }
}

fn export(
    root: &TestRoot,
    project: ProjectId,
    codec: ExportCodec,
    path: &Path,
) -> Result<ExportId, Error> {
    match root.send(Command::Export {
        project,
        codec,
        path: path.to_owned(),
    })? {
        Reply::ExportStarted { export } => Ok(export),
        other => panic!("expected ExportStarted, got {other:?}"),
    }
}

/// Every event up to and including `export`'s `export_finished`.
fn until_exported(events: &Receiver<Event>, export: ExportId) -> Vec<Event> {
    let mut seen = Vec::new();
    loop {
        let event = events
            .recv_timeout(Duration::from_secs(120))
            .unwrap_or_else(|_| panic!("the Export never finished; saw {seen:#?}"));
        let done = matches!(&event, Event::ExportFinished { export: e, .. } if *e == export);
        seen.push(event);
        if done {
            return seen;
        }
    }
}

/// Exports and waits for it to succeed.
fn export_to_end(
    root: &TestRoot,
    project: ProjectId,
    codec: ExportCodec,
    path: &Path,
) -> (ExportId, Vec<Event>) {
    let events = root.engine.subscribe();
    let id = export(root, project, codec, path).unwrap();
    let events = until_exported(&events, id);
    assert_eq!(
        events.last(),
        Some(&Event::ExportFinished {
            project,
            export: id,
            outcome: ExportOutcome::Succeeded,
        })
    );
    (id, events)
}

fn history(root: &TestRoot, project: ProjectId) -> Vec<ExportRecord> {
    match root.send(Command::ListExports { project }).unwrap() {
        Reply::Exports { exports } => exports,
        other => panic!("expected Exports, got {other:?}"),
    }
}

/// The video in `file`: what a probe says and every frame's stamp.
fn decode(file: &Path) -> (VideoSpec, Vec<Option<Stamp>>) {
    let reader = Reader::new(Decoding::Software);
    let MediaSpec::Video(spec) = reader.probe(file).unwrap() else {
        panic!("{} is not a video", file.display());
    };
    let mut stream = reader
        .open(file, FrameRequest::new(PixelFormat::Nv12))
        .unwrap();
    let mut stamps = Vec::new();
    while let Some(frame) = stream.next_frame().unwrap() {
        stamps.push(read_stamp(&frame));
    }
    (spec, stamps)
}

/// The seed stamped into `take`'s media.
fn seed_of(root: &TestRoot, shot: &Shot<'_>, take: TakeId) -> u64 {
    let (takes, _) = shot.takes();
    let take = takes.iter().find(|t| t.id == take).unwrap();
    let project = root.snapshot(shot.project).project;
    let asset = project
        .assets
        .iter()
        .find(|a| a.id == take.outputs[0].asset)
        .unwrap();
    let bundle = root.bundles().join("Pilot.studio");
    let (_, stamps) = decode(&common::blob(&bundle, &asset.blob.to_hex()));
    stamps[0].expect("a stamped Take").seed
}

/// A Shot with a half-second Take: 12 frames at 24 fps.
fn shot_with_take<'a>(root: &'a TestRoot, project: ProjectId) -> (Shot<'a>, u64) {
    let shot = Shot::in_project(root, project);
    let (_, events) = shot.run_to_end();
    let seed = seed_of(root, &shot, yielded(&events));
    (shot, seed)
}

/// Frame `frame` of the Take rendered with `seed`.
fn stamp(seed: u64, frame: u32) -> Option<Stamp> {
    Some(Stamp { seed, frame })
}

fn output(root: &TestRoot, name: &str) -> PathBuf {
    root.bundles().join(name)
}

#[test]
fn an_export_writes_a_webm_of_the_timeline_frame_by_frame() {
    let root = TestRoot::new();
    let project = create(&root);
    let (shot, seed) = shot_with_take(&root, project);
    let track = add_track(&root, project);
    // Frames 2 to 9 of the Take, then from its start again.
    place(
        &root,
        project,
        track,
        shot.shot,
        r(0, 1),
        (r(2, 24), r(10, 24)),
    );
    place(
        &root,
        project,
        track,
        shot.shot,
        r(8, 24),
        (r(0, 1), r(4, 24)),
    );

    for (codec, name) in [(ExportCodec::Av1, "av1"), (ExportCodec::Vp9, "vp9")] {
        let path = output(&root, &format!("{name}.webm"));
        export_to_end(&root, project, codec, &path);

        let (spec, stamps) = decode(&path);
        assert_eq!(spec.codec, name);
        assert_eq!((spec.width, spec.height), (WIDTH, HEIGHT));
        assert_eq!(spec.frame_rate, r(24, 1));
        assert_eq!(spec.duration, r(12, 24));
        assert_eq!(studio_media::libav::stream_count(&path).unwrap(), 1);
        let expected: Vec<_> = (2..10)
            .chain(0..4)
            .map(|frame| stamp(seed, frame))
            .collect();
        assert_eq!(stamps, expected, "{name}");
    }
}

#[test]
fn where_clips_overlap_the_top_most_track_wins() {
    let root = TestRoot::new();
    let project = create(&root);
    let (below, below_seed) = shot_with_take(&root, project);
    let (above, above_seed) = shot_with_take(&root, project);
    let bottom = add_track(&root, project);
    let top = add_track(&root, project);
    place(
        &root,
        project,
        top,
        above.shot,
        r(3, 24),
        (r(0, 1), r(4, 24)),
    );
    place(
        &root,
        project,
        bottom,
        below.shot,
        r(0, 1),
        (r(0, 1), r(10, 24)),
    );

    let path = output(&root, "overlap.webm");
    export_to_end(&root, project, ExportCodec::Vp9, &path);

    let expected: Vec<_> = (0..3)
        .map(|frame| stamp(below_seed, frame))
        .chain((0..4).map(|frame| stamp(above_seed, frame)))
        .chain((7..10).map(|frame| stamp(below_seed, frame)))
        .collect();
    assert_eq!(decode(&path).1, expected);
}

#[test]
fn a_clip_shows_its_shots_selected_take_as_it_is_when_exported() {
    let root = TestRoot::new();
    let project = create(&root);
    let (shot, first) = shot_with_take(&root, project);
    let (takes, _) = shot.takes();
    shot.root
        .apply(Command::Reroll {
            project,
            shot: shot.shot,
            node: shot.video,
        })
        .unwrap();
    let (_, events) = shot.run_to_end();
    let second = seed_of(&root, &shot, yielded(&events));
    assert_ne!(first, second);
    let track = add_track(&root, project);
    place(
        &root,
        project,
        track,
        shot.shot,
        r(0, 1),
        (r(0, 1), r(2, 24)),
    );

    let path = output(&root, "second.webm");
    export_to_end(&root, project, ExportCodec::Vp9, &path);
    assert_eq!(decode(&path).1, [stamp(second, 0), stamp(second, 1)]);

    shot.select(takes[0].id).unwrap();
    let path = output(&root, "first.webm");
    export_to_end(&root, project, ExportCodec::Vp9, &path);
    assert_eq!(decode(&path).1, [stamp(first, 0), stamp(first, 1)]);
}

#[test]
fn a_clip_longer_than_its_take_holds_the_last_frame() {
    let root = TestRoot::new();
    let project = create(&root);
    let (shot, seed) = shot_with_take(&root, project);
    let track = add_track(&root, project);
    place(
        &root,
        project,
        track,
        shot.shot,
        r(0, 1),
        (r(10, 24), r(14, 24)),
    );

    let path = output(&root, "held.webm");
    export_to_end(&root, project, ExportCodec::Vp9, &path);

    let expected = [10, 11, 11, 11].map(|frame| stamp(seed, frame));
    assert_eq!(decode(&path).1, expected);
}

#[test]
fn an_export_records_history_and_changes_nothing_else() {
    let root = TestRoot::new();
    let project = create(&root);
    let (shot, _) = shot_with_take(&root, project);
    let track = add_track(&root, project);
    place(
        &root,
        project,
        track,
        shot.shot,
        r(0, 1),
        (r(0, 1), r(6, 24)),
    );
    let before = root.snapshot(project);
    assert_eq!(history(&root, project), []);

    let path = output(&root, "out.webm");
    let (id, events) = export_to_end(&root, project, ExportCodec::Av1, &path);

    let progress: Vec<f32> = events
        .iter()
        .filter_map(|event| match event {
            Event::ExportProgress {
                export, progress, ..
            } if *export == id => Some(*progress),
            _ => None,
        })
        .collect();
    assert_eq!(progress.last(), Some(&1.0), "{progress:?}");
    assert!(progress.windows(2).all(|w| w[0] < w[1]), "{progress:?}");
    assert!(
        events.iter().all(|e| !matches!(e, Event::Changed { .. })),
        "{events:?}"
    );
    assert_eq!(root.snapshot(project), before);
    let record = ExportRecord {
        export: id,
        revision: before.revision,
        settings: ExportSettings {
            codec: ExportCodec::Av1,
            path: path.clone(),
        },
    };
    assert_eq!(history(&root, project), std::slice::from_ref(&record));

    // The history outlives the session, and undo leaves it alone.
    root.undo(project).unwrap();
    let root = root.restart();
    let (project, _) = root.open(&root.bundles().join("Pilot.studio")).unwrap();
    assert_eq!(history(&root, project), [record]);
}

#[test]
fn an_export_that_fails_says_why_and_leaves_no_history_or_file() {
    let root = TestRoot::new();
    let project = create(&root);
    let (shot, _) = shot_with_take(&root, project);
    let track = add_track(&root, project);
    place(
        &root,
        project,
        track,
        shot.shot,
        r(0, 1),
        (r(0, 1), r(6, 24)),
    );
    let events = root.engine.subscribe();

    let path = output(&root, "no-such-folder").join("out.webm");
    let id = export(&root, project, ExportCodec::Vp9, &path).unwrap();
    let events = until_exported(&events, id);

    match events.last() {
        Some(Event::ExportFinished {
            outcome: ExportOutcome::Failed { reason },
            ..
        }) => assert!(!reason.is_empty()),
        other => panic!("expected a failed Export, got {other:?}"),
    }
    assert!(!path.exists());
    assert_eq!(history(&root, project), []);
}

#[test]
fn an_export_with_nothing_it_can_show_is_refused() {
    let root = TestRoot::new();
    let project = create(&root);
    let path = output(&root, "out.webm");
    let refused = |root: &TestRoot, path: &Path| export(root, project, ExportCodec::Vp9, path);

    assert!(matches!(
        refused(&root, &path),
        Err(Error::InvalidArgument { .. })
    ));

    let shot = Shot::in_project(&root, project);
    let track = add_track(&root, project);
    let clip = place(
        &root,
        project,
        track,
        shot.shot,
        r(0, 1),
        (r(0, 1), r(6, 24)),
    );
    assert_eq!(refused(&root, &path), Err(Error::ClipHasNoMedia { clip }));

    // A deliverable is written outside the project, and outside any other.
    shot.run_to_end();
    root.create("Other", "");
    for bundle in ["Pilot.studio", "Other.studio"] {
        let inside = root.bundles().join(bundle).join("out.webm");
        assert!(matches!(
            refused(&root, &inside),
            Err(Error::InvalidArgument { .. })
        ));
    }
    assert!(!path.exists());
}

/// A path is taken as a path, whatever libav would make of its name, and the
/// history records where the file went. Windows has no colons in names.
#[cfg(unix)]
#[test]
fn a_relative_path_is_recorded_as_the_file_it_wrote() {
    let root = TestRoot::new();
    let project = create(&root);
    let (shot, _) = shot_with_take(&root, project);
    let track = add_track(&root, project);
    place(
        &root,
        project,
        track,
        shot.shot,
        r(0, 1),
        (r(0, 1), r(2, 24)),
    );
    let relative = PathBuf::from(format!("take:{}.webm", std::process::id()));
    let written = std::env::current_dir().unwrap().join(&relative);

    export_to_end(&root, project, ExportCodec::Vp9, &relative);

    let exists = written.is_file();
    let _ = std::fs::remove_file(&written);
    assert!(exists);
    assert_eq!(history(&root, project)[0].settings.path, written);
}

#[test]
fn an_export_is_driven_over_json_rpc_like_any_command() {
    let engine = Headless::start();
    let mut client = engine.client();
    let mut send = |command| client.request(Request::new(command)).unwrap();
    let Reply::Opened { project, .. } = send(Command::CreateProject {
        path: engine.bundles(),
        name: "Pilot".to_owned(),
        script: String::new(),
        edit_rate: studio_core::EditRate::new(24, 1).unwrap(),
        primary_format: Format::new(WIDTH, HEIGHT).unwrap(),
    }) else {
        panic!("expected Opened");
    };
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures/counter-h264.mp4");
    let Reply::AssetImported { asset, .. } = send(Command::ImportMedia {
        project,
        path: fixture,
    }) else {
        panic!("expected AssetImported");
    };
    let Reply::TrackAdded { track, .. } = send(Command::AddTrack {
        project,
        kind: TrackKind::Video,
    }) else {
        panic!("expected TrackAdded");
    };
    send(Command::PlaceClip {
        project,
        track,
        source: ClipSource::Asset { asset },
        start: r(0, 1),
        in_point: r(0, 1),
        out_point: r(2, 24),
    });
    client
        .connection(ConnectionCommand::Subscribe { project })
        .unwrap();
    let path = engine.bundles().join("rpc.webm");

    let reply = client
        .request(Request::new(Command::Export {
            project,
            codec: ExportCodec::Vp9,
            path: path.clone(),
        }))
        .unwrap();

    let Reply::ExportStarted { export } = reply else {
        panic!("expected ExportStarted, got {reply:?}");
    };
    loop {
        if let Event::ExportFinished {
            export: finished,
            outcome,
            ..
        } = client.next_event()
        {
            assert_eq!((finished, outcome), (export, ExportOutcome::Succeeded));
            break;
        }
    }
    assert_eq!(decode(&path).1.len(), 2);
}
