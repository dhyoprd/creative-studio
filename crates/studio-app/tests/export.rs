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
    FrameRequest, MediaReader, MediaSpec, ParamValue, PixelFormat, ProjectId, Rational, ShotId,
    TakeId, TimeRange, TrackId, TrackKind, VideoSpec,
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
    create_at(root, "Pilot", 24)
}

/// Creates `<name>.studio` with an Edit Rate of `fps`.
fn create_at(root: &TestRoot, name: &str, fps: u32) -> ProjectId {
    match root
        .send(Command::CreateProject {
            path: root.bundles().to_owned(),
            name: name.to_owned(),
            script: String::new(),
            edit_rate: studio_core::EditRate::new(fps, 1).unwrap(),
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
                output: None,
            },
            start,
            in_point: from,
            out_point: to,
            with_sound: false,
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
    export_range(root, project, codec, path, None)
}

fn export_range(
    root: &TestRoot,
    project: ProjectId,
    codec: ExportCodec,
    path: &Path,
    range: Option<TimeRange>,
) -> Result<ExportId, Error> {
    match root.send(Command::Export {
        project,
        codec,
        path: path.to_owned(),
        range,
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
            outcome: ExportOutcome::Succeeded {
                over_full_scale: false
            },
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

/// The file holding `take`'s media, in the bundle `<name>.studio`.
fn media_of(root: &TestRoot, name: &str, shot: &Shot<'_>, take: TakeId) -> PathBuf {
    let (takes, _) = shot.takes();
    let take = takes.iter().find(|t| t.id == take).unwrap();
    let project = root.snapshot(shot.project).project;
    let asset = project
        .assets
        .iter()
        .find(|a| a.id == take.outputs[0].asset)
        .unwrap();
    let bundle = root.bundles().join(format!("{name}.studio"));
    common::blob(&bundle, &asset.blob.to_hex())
}

/// The seed stamped into `take`'s media.
fn seed_of(root: &TestRoot, shot: &Shot<'_>, take: TakeId) -> u64 {
    let (_, stamps) = decode(&media_of(root, "Pilot", shot, take));
    stamps[0].expect("a stamped Take").seed
}

/// Imports the media at `file` and places it on a new Track from 0, showing
/// it from `from` to `to`.
fn place_media(
    root: &TestRoot,
    project: ProjectId,
    file: PathBuf,
    (from, to): (Rational, Rational),
) {
    let asset = root.import(project, file);
    let track = add_track(root, project);
    root.send(Command::PlaceClip {
        project,
        track,
        source: ClipSource::Asset { asset },
        start: r(0, 1),
        in_point: from,
        out_point: to,
        with_sound: false,
    })
    .unwrap();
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
            owner: shot.shot.into(),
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
fn a_clip_longer_than_its_take_is_black_past_the_takes_end() {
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

    let path = output(&root, "tail.webm");
    export_to_end(&root, project, ExportCodec::Vp9, &path);

    let expected = [stamp(seed, 10), stamp(seed, 11), None, None];
    assert_eq!(decode(&path).1, expected);
}

#[test]
fn selecting_a_shorter_take_leaves_a_gap_and_the_clips_points_as_they_were() {
    let root = TestRoot::new();
    let project = create(&root);
    let (below, below_seed) = shot_with_take(&root, project);
    let (above, _) = shot_with_take(&root, project);
    let bottom = add_track(&root, project);
    let top = add_track(&root, project);
    let span = (r(0, 1), r(12, 24));
    place(&root, project, bottom, below.shot, r(0, 1), span);
    let clip = place(&root, project, top, above.shot, r(0, 1), span);
    // A new Take a quarter of a second long: 6 frames.
    root.apply(Command::SetParam {
        project,
        owner: above.shot.into(),
        node: above.video,
        name: "duration".to_owned(),
        value: Some(ParamValue::Rational(r(1, 4))),
    })
    .unwrap();
    let (_, events) = above.run_to_end();
    let short = seed_of(&root, &above, yielded(&events));

    let path = output(&root, "shorter.webm");
    export_to_end(&root, project, ExportCodec::Vp9, &path);

    // The Track below shows through the gap.
    let expected: Vec<_> = (0..6)
        .map(|frame| stamp(short, frame))
        .chain((6..12).map(|frame| stamp(below_seed, frame)))
        .collect();
    assert_eq!(decode(&path).1, expected);
    let timeline = root.snapshot(project).project.timeline;
    let (_, stored) = timeline.clip(clip).unwrap();
    assert_eq!((stored.in_point, stored.out_point), span);
}

fn range(start: Rational, end: Rational) -> Option<TimeRange> {
    Some(TimeRange { start, end })
}

#[test]
fn a_range_export_holds_exactly_the_timeline_frames_that_start_in_it() {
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
        (r(0, 1), r(12, 24)),
    );

    // On the frame grid, and between frames: frames 3 to 8 start in both.
    for (name, asked) in [
        ("on", range(r(3, 24), r(9, 24))),
        ("between", range(r(5, 48), r(17, 48))),
    ] {
        let path = output(&root, &format!("{name}.webm"));
        let events = root.engine.subscribe();
        let id = export_range(&root, project, ExportCodec::Vp9, &path, asked).unwrap();
        until_exported(&events, id);

        let (spec, stamps) = decode(&path);
        assert_eq!(spec.duration, r(6, 24), "{name}");
        let expected: Vec<_> = (3..9).map(|frame| stamp(seed, frame)).collect();
        assert_eq!(stamps, expected, "{name}");
        // Kept so that the same Export can be repeated.
        assert_eq!(
            history(&root, project).last().unwrap().settings.range,
            asked
        );
    }
}

#[test]
fn a_range_that_holds_no_frame_is_refused() {
    let root = TestRoot::new();
    let project = create(&root);
    let path = output(&root, "out.webm");

    for (start, end) in [
        (r(1, 1), r(1, 1)),
        (r(2, 1), r(1, 1)),
        (r(-1, 24), r(1, 1)),
        // Between two frames.
        (r(1, 48), r(1, 24)),
    ] {
        let refused = export_range(&root, project, ExportCodec::Vp9, &path, range(start, end));

        assert!(
            matches!(refused, Err(Error::InvalidArgument { .. })),
            "{start} to {end}: {refused:?}"
        );
    }
    assert!(!path.exists());
}

#[test]
fn a_range_export_needs_media_only_for_the_clips_it_shows() {
    let root = TestRoot::new();
    let project = create(&root);
    let (shot, seed) = shot_with_take(&root, project);
    let takeless = Shot::in_project(&root, project);
    let track = add_track(&root, project);
    place(
        &root,
        project,
        track,
        shot.shot,
        r(0, 1),
        (r(0, 1), r(4, 24)),
    );
    place(
        &root,
        project,
        track,
        takeless.shot,
        r(4, 24),
        (r(0, 1), r(4, 24)),
    );

    let path = output(&root, "rendered.webm");
    let events = root.engine.subscribe();
    let asked = range(r(0, 1), r(4, 24));
    let id = export_range(&root, project, ExportCodec::Vp9, &path, asked).unwrap();
    until_exported(&events, id);

    let expected: Vec<_> = (0..4).map(|frame| stamp(seed, frame)).collect();
    assert_eq!(decode(&path).1, expected);
}

fn cancel(root: &TestRoot, project: ProjectId, export: ExportId) -> Result<Reply, Error> {
    root.send(Command::CancelExport { project, export })
}

#[test]
fn a_cancelled_export_finishes_as_cancelled_and_leaves_no_history_or_file() {
    let root = TestRoot::new();
    let project = create(&root);
    let path = output(&root, "out.webm");
    std::fs::write(&path, "what was there").unwrap();
    let events = root.engine.subscribe();
    // An hour of black: far longer to render than the test takes to cancel.
    let hour = range(r(0, 1), r(3600, 1));
    let id = export_range(&root, project, ExportCodec::Vp9, &path, hour).unwrap();

    assert_eq!(
        cancel(&root, project, id),
        Ok(Reply::ExportCancelRequested { export: id })
    );

    let events = until_exported(&events, id);
    assert_eq!(
        events.last(),
        Some(&Event::ExportFinished {
            project,
            export: id,
            outcome: ExportOutcome::Cancelled,
        })
    );
    // It stopped rendering, rather than finishing and throwing the file away.
    assert!(
        events
            .iter()
            .all(|e| !matches!(e, Event::ExportProgress { progress, .. } if *progress > 0.5)),
        "{events:?}"
    );
    assert_eq!(history(&root, project), []);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "what was there");
    let partial = common::files_under(root.bundles())
        .into_iter()
        .find(|file| file.extension().is_some_and(|e| e == "partial"));
    assert_eq!(partial, None);
}

#[test]
fn only_an_export_in_progress_of_the_project_can_be_cancelled() {
    let root = TestRoot::new();
    let project = create(&root);
    let not_running = |export| Err(Error::ExportNotRunning { export });
    assert_eq!(
        cancel(&root, project, ExportId(1)),
        not_running(ExportId(1))
    );

    let (other, ..) = root.create("Other", "");
    let events = root.engine.subscribe();
    let path = output(&root, "out.webm");
    let hour = range(r(0, 1), r(3600, 1));
    let id = export_range(&root, project, ExportCodec::Vp9, &path, hour).unwrap();
    assert_eq!(cancel(&root, other, id), not_running(id));
    cancel(&root, project, id).unwrap();
    until_exported(&events, id);

    assert_eq!(cancel(&root, project, id), not_running(id));
    let second = range(r(0, 1), r(2, 24));
    let id = export_range(&root, project, ExportCodec::Vp9, &path, second).unwrap();
    until_exported(&events, id);
    assert_eq!(cancel(&root, project, id), not_running(id));
    assert_eq!(history(&root, project).len(), 1);
}

#[test]
fn gaps_and_time_past_the_timeline_are_exported_as_black_frames() {
    let root = TestRoot::new();
    let project = create(&root);
    let (shot, seed) = shot_with_take(&root, project);
    let track = add_track(&root, project);
    for start in [r(2, 24), r(6, 24)] {
        place(&root, project, track, shot.shot, start, (r(0, 1), r(2, 24)));
    }

    let path = output(&root, "gaps.webm");
    let events = root.engine.subscribe();
    let asked = range(r(0, 1), r(11, 24));
    let id = export_range(&root, project, ExportCodec::Vp9, &path, asked).unwrap();
    until_exported(&events, id);

    let (spec, stamps) = decode(&path);
    assert_eq!(spec.duration, r(11, 24));
    let shown = [stamp(seed, 0), stamp(seed, 1)];
    let black = [None; 2];
    let expected = [&black[..], &shown, &black, &shown, &black, &[None]].concat();
    assert_eq!(stamps, expected);
}

#[test]
fn an_image_asset_clip_holds_its_still_for_the_clips_duration() {
    let root = TestRoot::new();
    let project = create(&root);
    let still =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures/quadrants.png");
    place_media(&root, project, still, (r(0, 1), r(8, 24)));

    let path = output(&root, "still.webm");
    export_to_end(&root, project, ExportCodec::Vp9, &path);

    // The luma at the centre of each quadrant of every frame.
    let mut stream = Reader::new(Decoding::Software)
        .open(&path, FrameRequest::new(PixelFormat::Nv12))
        .unwrap();
    let quadrants: Vec<[u8; 4]> = std::iter::from_fn(|| stream.next_frame().unwrap())
        .map(|frame| {
            let (w, h) = (frame.width as usize, frame.height as usize);
            [(1, 1), (3, 1), (1, 3), (3, 3)].map(|(x, y)| frame.data[y * h / 4 * w + x * w / 4])
        })
        .collect();
    assert_eq!(quadrants.len(), 8);
    // Red, green, blue and white, in every frame alike.
    let [red, green, blue, white] = quadrants[0];
    assert!(white > green && green > red && red > blue, "{quadrants:?}");
    for frame in &quadrants {
        assert!(
            frame
                .iter()
                .zip(quadrants[0])
                .all(|(a, b)| a.abs_diff(b) <= 3),
            "{quadrants:?}"
        );
    }
}

#[test]
fn a_clip_at_another_rate_shows_the_latest_source_frame_at_each_time() {
    let root = TestRoot::new();
    // Half a second generated at 30 fps: 15 stamped frames.
    let source = create_at(&root, "Source", 30);
    let shot = Shot::in_project(&root, source);
    let (_, events) = shot.run_to_end();
    let media = media_of(&root, "Source", &shot, yielded(&events));
    let seed = decode(&media).1[0].expect("a stamped Take").seed;
    let project = create(&root);
    place_media(&root, project, media, (r(0, 1), r(12, 24)));

    let path = output(&root, "conformed.webm");
    export_to_end(&root, project, ExportCodec::Vp9, &path);

    // At n/24 s, source frame floor(n * 30 / 24): every fifth one is dropped.
    let expected = [0, 1, 2, 3, 5, 6, 7, 8, 10, 11, 12, 13].map(|frame| stamp(seed, frame));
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
            range: None,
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
        with_sound: false,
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
            range: None,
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
            assert_eq!(
                (finished, outcome),
                (
                    export,
                    ExportOutcome::Succeeded {
                        over_full_scale: false
                    }
                )
            );
            break;
        }
    }
    assert_eq!(decode(&path).1.len(), 2);
}
