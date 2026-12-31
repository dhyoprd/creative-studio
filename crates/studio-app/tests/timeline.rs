//! Ticket #52: video Tracks and Clips on the Timeline, placed from a Shot or
//! an imported Asset, through the in-process Command/Event API of the test
//! composition root.

mod common;

use std::path::Path;

use common::TestRoot;
use common::headless::Headless;
use common::shot::{Shot, yielded};
use studio_core::api::{Command, Event, Mutation, Reply, Request};
use studio_core::{
    AssetId, Clip, ClipId, ClipSound, ClipSource, Error, ProjectId, Rational, Revision, SceneId,
    ShotId, TakeId, Timeline, Track, TrackId, TrackKind,
};

fn r(num: i64, den: u32) -> Rational {
    Rational::new(num, den).unwrap()
}

/// The MediaReader contract suite's fixtures, shared with `studio-media`.
/// The H.264 one is 30 frames at 30000/1001 fps: 1001/1000 seconds.
fn import(root: &TestRoot, project: ProjectId, fixture: &str) -> AssetId {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures")
        .join(fixture);
    match root.send(Command::ImportMedia { project, path }).unwrap() {
        Reply::AssetImported { asset, .. } => asset,
        other => panic!("expected AssetImported, got {other:?}"),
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

/// Places `source` on `track` at `start`, showing it from `from` to `to`.
fn place(
    root: &TestRoot,
    project: ProjectId,
    track: TrackId,
    source: ClipSource,
    start: Rational,
    (from, to): (Rational, Rational),
) -> Result<ClipId, Error> {
    match root.send(Command::PlaceClip {
        project,
        track,
        source,
        start,
        in_point: from,
        out_point: to,
        with_sound: false,
    })? {
        Reply::ClipPlaced { clip, .. } => Ok(clip),
        other => panic!("expected ClipPlaced, got {other:?}"),
    }
}

fn timeline(root: &TestRoot, project: ProjectId) -> Timeline {
    root.snapshot(project).project.timeline
}

fn video_track(id: TrackId, clips: Vec<Clip>) -> Track {
    Track {
        id,
        kind: TrackKind::Video,
        clips,
    }
}

#[test]
fn adding_a_track_and_placing_a_clip_are_revisioned_undoable_mutations() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    let asset = import(&root, project, "counter-h264.mp4");
    let events = root.engine.subscribe();

    let track = add_track(&root, project);
    let source = ClipSource::Asset { asset };
    let span = (r(1001, 30000), r(1001, 3000));
    let clip = place(&root, project, track, source.clone(), r(5, 24), span).unwrap();

    let placed = Clip {
        id: clip,
        source,
        start: r(5, 24),
        in_point: span.0,
        out_point: span.1,
        sound: ClipSound::default(),
        linked: None,
    };
    let expected = Timeline {
        tracks: vec![video_track(track, vec![placed])],
    };
    assert_eq!(timeline(&root, project), expected);
    assert_eq!(root.snapshot(project).revision, Revision(3));
    let changed = |revision, what| Event::Changed {
        project,
        revision: Revision(revision),
        what,
    };
    assert_eq!(
        events.try_iter().collect::<Vec<_>>(),
        [
            changed(2, Mutation::AddTrack),
            changed(3, Mutation::PlaceClip)
        ]
    );

    root.undo(project).unwrap();
    assert_eq!(
        timeline(&root, project).tracks,
        [video_track(track, vec![])]
    );
    root.undo(project).unwrap();
    assert_eq!(timeline(&root, project), Timeline::default());
    root.redo(project).unwrap();
    root.redo(project).unwrap();
    assert_eq!(timeline(&root, project), expected);
}

fn follow(shot: ShotId) -> ClipSource {
    ClipSource::Shot {
        shot,
        pinned_take: None,
        output: None,
    }
}

fn clip(root: &TestRoot, project: ProjectId, id: ClipId) -> Clip {
    let timeline = timeline(root, project);
    let (_, clip) = timeline.clip(id).expect("the Clip is on the Timeline");
    clip.clone()
}

/// The Asset a Clip shows now.
fn media(root: &TestRoot, project: ProjectId, clip: ClipId) -> Option<AssetId> {
    let project = root.snapshot(project).project;
    project.clip_media(clip).map(|asset| asset.id)
}

/// The Asset of the Take of `shot` whose id is `take`.
fn take_asset(shot: &Shot, take: TakeId) -> AssetId {
    let (takes, _) = shot.takes();
    let take = takes.iter().find(|t| t.id == take).expect("the Take");
    take.outputs[0].asset
}

/// A Shot with two Takes, the second one selected.
fn two_takes(shot: &Shot) -> (TakeId, TakeId) {
    let first = yielded(&shot.run_to_end().1);
    shot.root
        .apply(Command::Reroll {
            project: shot.project,
            owner: shot.shot.into(),
            node: shot.video,
        })
        .unwrap();
    let second = yielded(&shot.run_to_end().1);
    assert_ne!(first, second);
    (first, second)
}

/// Applies `command`, which must announce itself as `what`, and then undoes
/// and redoes it.
fn apply_and_undo(root: &TestRoot, project: ProjectId, command: Command, what: Mutation) {
    let before = timeline(root, project);
    let events = root.engine.subscribe();
    let revision = root.apply(command).unwrap();
    assert_eq!(
        events.try_iter().collect::<Vec<_>>(),
        [Event::Changed {
            project,
            revision,
            what,
        }]
    );
    let after = timeline(root, project);
    assert_ne!(after, before);
    root.undo(project).unwrap();
    assert_eq!(timeline(root, project), before);
    root.redo(project).unwrap();
    assert_eq!(timeline(root, project), after);
}

#[test]
fn a_shot_clip_follows_the_selected_take_unless_it_is_pinned() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let project = shot.project;
    let track = add_track(&root, project);
    let span = (Rational::ZERO, r(1, 2));

    // Placed before the Shot has a Take, so it has nothing to show yet.
    let following = place(
        &root,
        project,
        track,
        follow(shot.shot),
        Rational::ZERO,
        span,
    )
    .unwrap();
    assert_eq!(media(&root, project, following), None);
    let (first, second) = two_takes(&shot);
    let pinned = place(&root, project, track, follow(shot.shot), r(1, 2), span).unwrap();
    apply_and_undo(
        &root,
        project,
        Command::PinClip {
            project,
            clip: pinned,
            take: Some(second),
        },
        Mutation::PinClip,
    );
    assert_eq!(
        clip(&root, project, pinned).source,
        ClipSource::Shot {
            shot: shot.shot,
            pinned_take: Some(second),
            output: None
        }
    );

    shot.select(first).unwrap();

    assert_eq!(
        media(&root, project, following),
        Some(take_asset(&shot, first))
    );
    assert_eq!(
        media(&root, project, pinned),
        Some(take_asset(&shot, second))
    );

    root.apply(Command::PinClip {
        project,
        clip: pinned,
        take: None,
    })
    .unwrap();
    assert_eq!(
        media(&root, project, pinned),
        Some(take_asset(&shot, first))
    );
}

#[test]
fn a_takes_media_is_placed_through_its_shot_not_as_an_imported_asset() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let project = shot.project;
    let take = yielded(&shot.run_to_end().1);
    let generated = take_asset(&shot, take);
    let track = add_track(&root, project);
    let before = root.snapshot(project);
    let source = ClipSource::Asset { asset: generated };

    let placed = place(
        &root,
        project,
        track,
        source,
        Rational::ZERO,
        (Rational::ZERO, r(1, 2)),
    );

    assert!(
        matches!(placed, Err(Error::InvalidArgument { .. })),
        "{placed:?}"
    );
    assert_eq!(root.snapshot(project), before);
}

#[test]
fn pinning_needs_a_shot_clip_and_one_of_the_shots_takes() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let project = shot.project;
    let asset = import(&root, project, "quadrants.png");
    let track = add_track(&root, project);
    let span = (Rational::ZERO, r(1, 2));
    let of_shot = place(
        &root,
        project,
        track,
        follow(shot.shot),
        Rational::ZERO,
        span,
    )
    .unwrap();
    let of_asset = place(
        &root,
        project,
        track,
        ClipSource::Asset { asset },
        r(1, 2),
        span,
    )
    .unwrap();
    let revision = root.snapshot(project).revision;
    let pin = |clip, take| {
        root.send(Command::PinClip {
            project,
            clip,
            take: Some(take),
        })
    };

    assert_eq!(
        pin(of_shot, TakeId(99)),
        Err(Error::TakeNotFound {
            owner: shot.shot.into(),
            take: TakeId(99),
        })
    );
    assert!(matches!(
        pin(of_asset, TakeId(99)),
        Err(Error::InvalidArgument { .. })
    ));
    assert_eq!(root.snapshot(project).revision, revision);
}

#[test]
fn clips_move_trim_and_come_off_the_timeline() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    let asset = import(&root, project, "quadrants.png");
    let below = add_track(&root, project);
    let above = add_track(&root, project);
    let source = ClipSource::Asset { asset };
    // A still holds for however long its Clip lasts.
    let span = (Rational::ZERO, Rational::whole(2));
    let late = place(
        &root,
        project,
        below,
        source.clone(),
        Rational::whole(5),
        span,
    )
    .unwrap();
    let early = place(&root, project, below, source.clone(), Rational::ZERO, span).unwrap();
    let order = |root: &TestRoot| -> Vec<Vec<ClipId>> {
        timeline(root, project)
            .tracks
            .iter()
            .map(|track| track.clips.iter().map(|c| c.id).collect())
            .collect()
    };
    assert_eq!(order(&root), [vec![early, late], vec![]]);

    apply_and_undo(
        &root,
        project,
        Command::MoveClip {
            project,
            clip: early,
            track: None,
            start: Rational::whole(7),
        },
        Mutation::MoveClip,
    );
    assert_eq!(order(&root), [vec![late, early], vec![]]);
    assert_eq!(clip(&root, project, early).start, Rational::whole(7));

    apply_and_undo(
        &root,
        project,
        Command::MoveClip {
            project,
            clip: late,
            track: Some(above),
            start: Rational::ZERO,
        },
        Mutation::MoveClip,
    );
    assert_eq!(order(&root), [vec![early], vec![late]]);

    apply_and_undo(
        &root,
        project,
        Command::TrimClip {
            project,
            clip: late,
            in_point: r(1001, 30000),
            out_point: r(1001, 3000),
        },
        Mutation::TrimClip,
    );
    let trimmed = clip(&root, project, late);
    assert_eq!(
        (trimmed.start, trimmed.in_point, trimmed.out_point),
        (Rational::ZERO, r(1001, 30000), r(1001, 3000))
    );

    apply_and_undo(
        &root,
        project,
        Command::RemoveClip {
            project,
            clip: late,
        },
        Mutation::RemoveClip,
    );
    assert_eq!(order(&root), [vec![early], vec![]]);
}

#[test]
fn a_change_that_would_break_the_timeline_is_refused_and_changes_nothing() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    let video = import(&root, project, "counter-h264.mp4");
    let track = add_track(&root, project);
    let source = ClipSource::Asset { asset: video };
    let second = (Rational::ZERO, Rational::whole(1));
    let first = place(
        &root,
        project,
        track,
        source.clone(),
        Rational::ZERO,
        second,
    )
    .unwrap();
    // Clips that only touch don't overlap.
    let next = place(
        &root,
        project,
        track,
        source.clone(),
        Rational::whole(1),
        second,
    )
    .unwrap();
    let before = root.snapshot(project);
    let invalid = |result: Result<ClipId, Error>| {
        assert!(
            matches!(result, Err(Error::InvalidArgument { .. })),
            "{result:?}"
        );
    };
    let at = |start, span| place(&root, project, track, source.clone(), start, span);

    invalid(at(r(-1, 24), second));
    invalid(at(Rational::whole(3), (r(-1, 24), Rational::whole(1))));
    invalid(at(Rational::whole(3), (r(1, 2), r(1, 2))));
    // The video lasts 1001/1000 seconds.
    invalid(at(Rational::whole(3), (Rational::ZERO, r(1002, 1000))));
    invalid(at(Rational::whole(i64::MAX), second));
    assert_eq!(at(r(1, 2), second), Err(Error::ClipOverlap { clip: first }));
    assert_eq!(
        root.send(Command::MoveClip {
            project,
            clip: next,
            track: None,
            start: r(1, 2),
        }),
        Err(Error::ClipOverlap { clip: first })
    );
    assert_eq!(
        root.send(Command::TrimClip {
            project,
            clip: first,
            in_point: Rational::ZERO,
            out_point: r(1001, 1000),
        }),
        Err(Error::ClipOverlap { clip: next })
    );
    assert_eq!(
        place(
            &root,
            project,
            TrackId(9),
            source.clone(),
            Rational::ZERO,
            second
        ),
        Err(Error::TrackNotFound { track: TrackId(9) })
    );
    let missing = ClipSource::Asset { asset: AssetId(9) };
    assert_eq!(
        place(&root, project, track, missing, Rational::whole(3), second),
        Err(Error::AssetNotFound { asset: AssetId(9) })
    );
    assert_eq!(
        place(
            &root,
            project,
            track,
            follow(ShotId(9)),
            Rational::whole(3),
            second
        ),
        Err(Error::ShotNotFound { shot: ShotId(9) })
    );
    assert_eq!(
        root.send(Command::RemoveClip {
            project,
            clip: ClipId(9),
        }),
        Err(Error::ClipNotFound { clip: ClipId(9) })
    );

    assert_eq!(root.snapshot(project), before);
}

#[test]
fn deleting_a_shot_that_a_clip_uses_is_refused_naming_the_clip() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    let scene = root.create_scene(project, "Cold open").unwrap();
    let shot = root
        .create_shot(project, Some(scene), "Lighthouse")
        .unwrap();
    let track = add_track(&root, project);
    let span = (Rational::ZERO, Rational::whole(1));
    let clip = place(&root, project, track, follow(shot), Rational::ZERO, span).unwrap();
    let before = root.snapshot(project);
    let in_use = Err(Error::ShotInUse { shot, clip });

    assert_eq!(root.apply(Command::DeleteShot { project, shot }), in_use);
    assert_eq!(root.apply(Command::DeleteScene { project, scene }), in_use);
    assert_eq!(root.snapshot(project), before);

    root.apply(Command::RemoveClip { project, clip }).unwrap();
    root.apply(Command::DeleteShot { project, shot }).unwrap();
}

#[test]
fn the_timeline_survives_closing_and_reopening_the_bundle_exactly() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let project = shot.project;
    let (first, _) = two_takes(&shot);
    let asset = import(&root, project, "counter-h264.mp4");
    let below = add_track(&root, project);
    let above = add_track(&root, project);
    let pinned = ClipSource::Shot {
        shot: shot.shot,
        pinned_take: Some(first),
        output: None,
    };
    // Times no decimal or f64 holds exactly.
    let span = (r(1001, 30000), r(1001, 3000));
    place(&root, project, below, follow(shot.shot), r(1, 3), span).unwrap();
    place(
        &root,
        project,
        below,
        pinned,
        r(100_000_000_001, 30000),
        span,
    )
    .unwrap();
    let asset = ClipSource::Asset { asset };
    let removed = place(&root, project, above, asset, r(1, 7), span).unwrap();
    let kept = root.snapshot(project).project;

    let bundle = root.bundles().join("Pilot.studio");
    root.apply_session(Command::CloseProject { project });
    let (project, _) = root.open(&bundle).unwrap();

    assert_eq!(root.snapshot(project).project, kept);
    // Ids are never reused, even once their Clip is gone.
    root.apply(Command::RemoveClip {
        project,
        clip: removed,
    })
    .unwrap();
    root.apply_session(Command::CloseProject { project });
    let (project, _) = root.open(&bundle).unwrap();
    let source = ClipSource::Shot {
        shot: shot.shot,
        pinned_take: None,
        output: None,
    };
    let next = place(&root, project, above, source, Rational::ZERO, span).unwrap();
    assert!(next > removed, "{next} reuses an id");
}

#[test]
fn clip_times_cross_the_wire_unchanged() {
    let engine = Headless::start();
    let mut client = engine.client();
    let mut send = |command| client.request(Request::new(command));
    let Ok(Reply::Opened { project, .. }) = send(Command::CreateProject {
        path: engine.bundles(),
        name: "Pilot".to_owned(),
        script: String::new(),
        edit_rate: studio_core::EditRate::new(30000, 1001).unwrap(),
        primary_format: studio_core::Format::new(1080, 1920).unwrap(),
    }) else {
        panic!("expected Opened");
    };
    let Ok(Reply::ShotCreated { shot, .. }) = send(Command::CreateShot {
        project,
        name: "Lighthouse".to_owned(),
        scene: None,
        index: None,
    }) else {
        panic!("expected ShotCreated");
    };
    let Ok(Reply::TrackAdded { track, .. }) = send(Command::AddTrack {
        project,
        kind: TrackKind::Video,
    }) else {
        panic!("expected TrackAdded");
    };
    let start = r(100_000_000_001, 30000);
    let span = (r(1001, 30000), r(1001, 3000));
    let Ok(Reply::ClipPlaced { clip, .. }) = send(Command::PlaceClip {
        project,
        track,
        source: follow(shot),
        start,
        in_point: span.0,
        out_point: span.1,
        with_sound: false,
    }) else {
        panic!("expected ClipPlaced");
    };

    let Ok(Reply::Snapshot { snapshot }) = send(Command::Snapshot { project }) else {
        panic!("expected Snapshot");
    };

    let (_, placed) = snapshot.project.timeline.clip(clip).unwrap();
    assert_eq!(
        (placed.start, placed.in_point, placed.out_point),
        (start, span.0, span.1)
    );
}

/// Runs the Shot in a new or given Scene and returns its Take's length, which
/// is the half second its Text-to-video Node asks for.
fn shot_with_take(root: &TestRoot, project: ProjectId, scene: Option<SceneId>) -> ShotId {
    let shot = Shot::in_project(root, project);
    let (_, events) = shot.run_to_end();
    yielded(&events);
    if let Some(scene) = scene {
        root.apply(Command::MoveShot {
            project,
            shot: shot.shot,
            scene: Some(scene),
            index: None,
        })
        .unwrap();
    }
    shot.shot
}

/// What `seed_timeline` replied.
fn seed(root: &TestRoot, project: ProjectId) -> (Revision, Vec<ClipId>, Vec<ShotId>) {
    match root
        .send(Command::SeedTimeline {
            project,
            track: None,
        })
        .unwrap()
    {
        Reply::TimelineSeeded {
            revision,
            placed,
            skipped,
            ..
        } => (revision, placed, skipped),
        other => panic!("expected TimelineSeeded, got {other:?}"),
    }
}

#[test]
fn seeding_places_every_storyboard_shot_with_a_take_as_one_undoable_step() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    let scene = root.create_scene(project, "Cold open").unwrap();
    let first = shot_with_take(&root, project, Some(scene));
    let empty = root.create_shot(project, Some(scene), "Unmade").unwrap();
    let second = shot_with_take(&root, project, Some(scene));
    shot_with_take(&root, project, None);
    let before = root.snapshot(project);
    let events = root.engine.subscribe();

    let (revision, placed, skipped) = seed(&root, project);

    assert_eq!(skipped, [empty]);
    let [a, b] = placed[..] else {
        panic!("expected two Clips, got {placed:?}");
    };
    let clip = |id, shot, start| Clip {
        id,
        source: follow(shot),
        start,
        in_point: Rational::ZERO,
        out_point: r(1, 2),
        sound: ClipSound::default(),
        linked: None,
    };
    let seeded = timeline(&root, project);
    let [track] = &seeded.tracks[..] else {
        panic!("expected one Track, got {seeded:?}");
    };
    assert_eq!(
        track.clips,
        [clip(a, first, Rational::ZERO), clip(b, second, r(1, 2))]
    );
    assert_eq!(revision, Revision(before.revision.0 + 1));
    assert_eq!(
        events.try_iter().collect::<Vec<_>>(),
        [Event::Changed {
            project,
            revision,
            what: Mutation::SeedTimeline,
        }]
    );

    // Seeding again finds nothing to place, and is no step of its own: one
    // undo takes back the first cut, its Track and all.
    assert_eq!(seed(&root, project), (revision, vec![], vec![empty]));
    root.undo(project).unwrap();
    assert_eq!(timeline(&root, project), Timeline::default());
    root.redo(project).unwrap();
    assert_eq!(timeline(&root, project), seeded);
}

#[test]
fn seeding_crosses_the_wire() {
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &[]);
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
    let Ok(Reply::SceneCreated { scene, .. }) = send(Command::CreateScene {
        project,
        name: "Cold open".to_owned(),
        index: None,
    }) else {
        panic!("expected SceneCreated");
    };
    let Ok(Reply::ShotCreated { shot, .. }) = send(Command::CreateShot {
        project,
        name: "Lighthouse".to_owned(),
        scene: Some(scene),
        index: None,
    }) else {
        panic!("expected ShotCreated");
    };

    let reply = send(Command::SeedTimeline {
        project,
        track: None,
    });

    assert!(
        matches!(
            &reply,
            Ok(Reply::TimelineSeeded { placed, skipped, .. })
                if placed.is_empty() && skipped == &[shot]
        ),
        "{reply:?}"
    );
    let refused = send(Command::SeedTimeline {
        project,
        track: Some(TrackId(9)),
    });
    assert!(
        matches!(refused, Err(Error::TrackNotFound { track: TrackId(9) })),
        "{refused:?}"
    );
}
