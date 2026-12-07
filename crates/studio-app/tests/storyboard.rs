//! Ticket #44: planning the Storyboard's Scenes and Shots through the
//! in-process Command/Event API of the test composition root.

mod common;

use common::TestRoot;
use studio_core::api::{Command, Event, Mutation, Reply};
use studio_core::{Error, NodeGraph, ProjectId, Revision, ShotId, Storyboard};

/// The Storyboard's Scenes, each with its Shots, by name, then the unplaced Shots.
fn outline(storyboard: &Storyboard) -> (Vec<(&str, Vec<&str>)>, Vec<&str>) {
    let scenes = storyboard
        .scenes
        .iter()
        .map(|scene| {
            let shots = scene.shots.iter().map(|shot| shot.name.as_str()).collect();
            (scene.name.as_str(), shots)
        })
        .collect();
    let unplaced = storyboard
        .unplaced
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    (scenes, unplaced)
}

#[test]
fn scenes_are_created_in_order() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");

    root.create_scene(project, "Cold open").unwrap();
    root.create_scene(project, "The door").unwrap();

    assert_eq!(
        outline(&root.storyboard(project)),
        (vec![("Cold open", vec![]), ("The door", vec![])], vec![])
    );
}

#[test]
fn scenes_can_be_inserted_renamed_reordered_and_deleted_with_their_shots() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    let open = root.create_scene(project, "Cold open").unwrap();
    let door = root.create_scene(project, "The door").unwrap();
    root.create_shot(project, Some(door), "Knock").unwrap();
    let reply = root
        .send(Command::CreateScene {
            project,
            name: "Storm".into(),
            index: Some(0),
        })
        .unwrap();
    let Reply::SceneCreated { scene: storm, .. } = reply else {
        panic!("expected SceneCreated, got {reply:?}");
    };

    root.apply(Command::RenameScene {
        project,
        scene: open,
        name: "Lighthouse".into(),
    })
    .unwrap();
    root.apply(Command::ReorderScene {
        project,
        scene: storm,
        index: 2,
    })
    .unwrap();
    let reordered = root.storyboard(project);
    root.apply(Command::DeleteScene {
        project,
        scene: door,
    })
    .unwrap();

    assert_eq!(
        outline(&reordered),
        (
            vec![
                ("Lighthouse", vec![]),
                ("The door", vec!["Knock"]),
                ("Storm", vec![])
            ],
            vec![]
        )
    );
    assert_eq!(
        outline(&root.storyboard(project)),
        (vec![("Lighthouse", vec![]), ("Storm", vec![])], vec![]),
        "deleting a Scene deletes its Shots"
    );
}

#[test]
fn shots_are_created_in_a_scene_or_unplaced_renamed_reordered_moved_and_deleted() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    let open = root.create_scene(project, "Cold open").unwrap();
    let door = root.create_scene(project, "The door").unwrap();
    let wide = root.create_shot(project, Some(open), "Wide").unwrap();
    let close = root.create_shot(project, Some(open), "Close").unwrap();
    let insert = root.create_shot(project, None, "Insert").unwrap();
    let knock = root.create_shot(project, Some(door), "Knock").unwrap();
    let created = root.storyboard(project);

    root.apply(Command::RenameShot {
        project,
        shot: close,
        name: "Close-up".into(),
    })
    .unwrap();
    // Reorder within its Scene: Wide goes after Close-up.
    root.apply(Command::MoveShot {
        project,
        shot: wide,
        scene: Some(open),
        index: Some(1),
    })
    .unwrap();
    // Place the unplaced Insert first in The door.
    root.apply(Command::MoveShot {
        project,
        shot: insert,
        scene: Some(door),
        index: Some(0),
    })
    .unwrap();
    // Unplace Wide.
    root.apply(Command::MoveShot {
        project,
        shot: wide,
        scene: None,
        index: None,
    })
    .unwrap();
    let moved = root.storyboard(project);
    root.apply(Command::DeleteShot {
        project,
        shot: knock,
    })
    .unwrap();

    assert_eq!(
        outline(&created),
        (
            vec![
                ("Cold open", vec!["Wide", "Close"]),
                ("The door", vec!["Knock"])
            ],
            vec!["Insert"]
        )
    );
    assert_eq!(
        outline(&moved),
        (
            vec![
                ("Cold open", vec!["Close-up"]),
                ("The door", vec!["Insert", "Knock"])
            ],
            vec!["Wide"]
        )
    );
    assert_eq!(
        outline(&root.storyboard(project)),
        (
            vec![
                ("Cold open", vec!["Close-up"]),
                ("The door", vec!["Insert"])
            ],
            vec!["Wide"]
        )
    );
}

#[test]
fn each_new_shot_owns_exactly_one_empty_node_graph() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    let scene = root.create_scene(project, "Cold open").unwrap();
    let placed = root.create_shot(project, Some(scene), "Wide").unwrap();
    let unplaced = root.create_shot(project, None, "Insert").unwrap();

    let storyboard = root.storyboard(project);
    let shot = &storyboard.scenes[0].shots[0];
    let loose = &storyboard.unplaced[0];
    assert_eq!((shot.id, loose.id), (placed, unplaced));
    for shot in [shot, loose] {
        assert_eq!(shot.graph, NodeGraph::default(), "{shot:?}");
    }
}

/// One of every Storyboard mutation, in order, with the `changed` event it emits.
fn every_mutation(root: &TestRoot, project: ProjectId) -> Vec<Mutation> {
    let open = root.create_scene(project, "Cold open").unwrap();
    let door = root.create_scene(project, "The door").unwrap();
    let wide = root.create_shot(project, Some(open), "Wide").unwrap();
    let insert = root.create_shot(project, None, "Insert").unwrap();
    for command in [
        Command::RenameScene {
            project,
            scene: open,
            name: "Lighthouse".into(),
        },
        Command::ReorderScene {
            project,
            scene: door,
            index: 0,
        },
        Command::RenameShot {
            project,
            shot: wide,
            name: "Wide, dusk".into(),
        },
        Command::MoveShot {
            project,
            shot: insert,
            scene: Some(door),
            index: None,
        },
        Command::MoveShot {
            project,
            shot: wide,
            scene: Some(door),
            index: Some(0),
        },
        Command::DeleteShot {
            project,
            shot: insert,
        },
        Command::DeleteScene {
            project,
            scene: open,
        },
    ] {
        root.apply(command).unwrap();
    }
    use Mutation::*;
    vec![
        CreateScene,
        CreateScene,
        CreateShot,
        CreateShot,
        RenameScene,
        ReorderScene,
        RenameShot,
        MoveShot,
        MoveShot,
        DeleteShot,
        DeleteScene,
    ]
}

#[test]
fn every_storyboard_mutation_bumps_the_revision_and_emits_a_change() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    let events = root.engine.subscribe();

    let expected = every_mutation(&root, project);

    let changes: Vec<_> = events
        .try_iter()
        .map(|event| match event {
            Event::Changed {
                project: changed,
                revision,
                what,
            } => {
                assert_eq!(changed, project);
                (revision, what)
            }
            other => panic!("expected only changed events, got {other:?}"),
        })
        .collect();
    let revisions = (1..=expected.len() as u64).map(Revision);
    assert_eq!(changes, revisions.zip(expected).collect::<Vec<_>>());
    assert_eq!(
        root.snapshot(project).revision,
        Revision(changes.len() as u64)
    );
}

#[test]
fn every_storyboard_mutation_undoes_back_to_empty_and_redoes_forward() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    let events = root.engine.subscribe();
    let count = every_mutation(&root, project).len();
    let done = root.storyboard(project);
    let mut states = vec![done.clone()];
    // Record every intermediate Storyboard by undoing one step at a time.
    for _ in 0..count {
        root.undo(project).unwrap();
        states.push(root.storyboard(project));
    }

    assert_eq!(root.storyboard(project), Storyboard::default());
    assert_eq!(root.undo(project), Err(Error::NothingToUndo));
    // Redo walks forward through exactly the Storyboards undo walked back
    // through, so each undo restored exactly what came before.
    for state in states.iter().rev().skip(1) {
        root.redo(project).unwrap();
        assert_eq!(&root.storyboard(project), state);
    }
    assert_eq!(root.storyboard(project), done);
    assert_eq!(root.redo(project), Err(Error::NothingToRedo));
    let distinct: std::collections::HashSet<_> = states.iter().map(|s| format!("{s:?}")).collect();
    assert_eq!(
        distinct.len(),
        count + 1,
        "every step changed the Storyboard"
    );
    assert_eq!(events.try_iter().count(), 3 * count);
}

#[test]
fn redoing_a_create_brings_back_the_same_ids() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    let scene = root.create_scene(project, "Cold open").unwrap();
    let shot = root.create_shot(project, Some(scene), "Wide").unwrap();
    root.apply(Command::DeleteScene { project, scene }).unwrap();

    root.undo(project).unwrap();

    let storyboard = root.storyboard(project);
    assert_eq!(storyboard.scenes[0].id, scene);
    assert_eq!(storyboard.scenes[0].shots[0].id, shot);
}

#[test]
fn the_storyboard_survives_closing_and_reopening_and_ids_are_never_reused() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");
    every_mutation(&root, project);
    let deleted_scene = root.create_scene(project, "Cut").unwrap();
    let deleted_shot = root.create_shot(project, None, "Cut").unwrap();
    root.apply(Command::DeleteShot {
        project,
        shot: deleted_shot,
    })
    .unwrap();
    root.apply(Command::DeleteScene {
        project,
        scene: deleted_scene,
    })
    .unwrap();
    let before = root.snapshot(project);
    root.send(Command::CloseProject { project }).unwrap();

    let root = root.restart();
    let (reopened, _) = root.open(&bundle).unwrap();
    let scene = root.create_scene(reopened, "New").unwrap();
    let shot = root.create_shot(reopened, None, "New").unwrap();

    assert_eq!(root.snapshot(reopened).project.storyboard.scenes.len(), 2);
    assert!(scene > deleted_scene, "{scene:?} reuses an id");
    assert!(shot > deleted_shot, "{shot:?} reuses an id");
    assert_eq!(
        root.undo(reopened).unwrap(),
        Revision(before.revision.0 + 3)
    );
    root.undo(reopened).unwrap();
    assert_eq!(root.snapshot(reopened).project, before.project);
    assert_eq!(
        outline(&before.project.storyboard),
        (vec![("The door", vec!["Wide, dusk"])], vec![])
    );
}

#[test]
fn a_refused_storyboard_mutation_changes_nothing_and_emits_nothing() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    let scene = root.create_scene(project, "Cold open").unwrap();
    let shot = root.create_shot(project, Some(scene), "Wide").unwrap();
    let gone = root.create_scene(project, "Cut").unwrap();
    root.apply(Command::DeleteScene {
        project,
        scene: gone,
    })
    .unwrap();
    let before = root.snapshot(project);
    let events = root.engine.subscribe();
    let no_shot = ShotId(99);

    let refusals = [
        (
            Command::RenameScene {
                project,
                scene: gone,
                name: "Back".into(),
            },
            Some(Error::SceneNotFound { scene: gone }),
        ),
        (
            Command::CreateShot {
                project,
                name: "Orphan".into(),
                scene: Some(gone),
                index: None,
            },
            Some(Error::SceneNotFound { scene: gone }),
        ),
        (
            Command::MoveShot {
                project,
                shot,
                scene: Some(gone),
                index: None,
            },
            Some(Error::SceneNotFound { scene: gone }),
        ),
        (
            Command::DeleteShot {
                project,
                shot: no_shot,
            },
            Some(Error::ShotNotFound { shot: no_shot }),
        ),
        (
            Command::RenameShot {
                project,
                shot: no_shot,
                name: "Close".into(),
            },
            Some(Error::ShotNotFound { shot: no_shot }),
        ),
        (
            Command::CreateScene {
                project,
                name: "  ".into(),
                index: None,
            },
            None,
        ),
        (
            Command::RenameShot {
                project,
                shot,
                name: String::new(),
            },
            None,
        ),
        (
            Command::CreateScene {
                project,
                name: "Far".into(),
                index: Some(2),
            },
            None,
        ),
        (
            Command::ReorderScene {
                project,
                scene,
                index: 1,
            },
            None,
        ),
        (
            Command::MoveShot {
                project,
                shot,
                scene: Some(scene),
                index: Some(1),
            },
            None,
        ),
    ];

    for (command, expected) in refusals {
        let refused = root.send(command.clone()).unwrap_err();
        match expected {
            Some(expected) => assert_eq!(refused, expected, "{command:?}"),
            None => assert!(
                matches!(refused, Error::InvalidArgument { .. }),
                "{command:?}: {refused:?}"
            ),
        }
    }
    assert_eq!(root.snapshot(project), before);
    assert_eq!(events.try_iter().count(), 0);
    assert_eq!(
        Error::SceneNotFound { scene }.code(),
        1400,
        "Storyboard errors have stable codes"
    );
    assert_eq!(Error::ShotNotFound { shot }.code(), 1401);
}
