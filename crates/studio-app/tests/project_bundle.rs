//! Ticket #42: the `.studio` bundle and the session commands, driven through
//! the in-process Command/Event API of the test composition root.

mod common;

use common::{TestRoot, database_in};
use studio_core::api::{Command, Event, Mutation, Reply, Snapshot};
use studio_core::{EditRate, Error, Format, Project, Revision, Storyboard};

#[test]
fn creating_a_project_makes_a_studio_folder_with_a_sqlite_database_and_blobs() {
    let root = TestRoot::new();

    let (_, bundle, _) = root.create("Pilot", "A lighthouse keeper finds a door.");

    assert_eq!(bundle, root.bundles().join("Pilot.studio"));
    assert!(bundle.join("blobs").is_dir());
    let databases = database_in(&bundle);
    assert_eq!(databases.len(), 1, "one SQLite database in {bundle:?}");
}

#[test]
fn session_commands_work_through_the_in_process_client_and_bump_no_revision() {
    let root = TestRoot::new();
    let events = root.engine.subscribe();

    let (pilot, pilot_bundle, created_at) = root.create("Pilot", "");
    let (teaser, _, _) = root.create("Teaser", "");
    let listed = root.send(Command::ListOpenProjects).unwrap();
    root.send(Command::CloseProject { project: pilot }).unwrap();
    let (reopened, reopened_at) = root.open(&pilot_bundle).unwrap();

    assert_eq!(created_at, Revision(0));
    assert_eq!(reopened_at, Revision(0));
    let Reply::OpenProjects { projects } = listed else {
        panic!("expected OpenProjects, got {listed:?}");
    };
    let names: Vec<_> = projects
        .iter()
        .map(|p| (p.project, p.name.as_str()))
        .collect();
    assert_eq!(names, [(pilot, "Pilot"), (teaser, "Teaser")]);
    assert_ne!(reopened, pilot, "a reopened project gets a new handle");
    assert_eq!(
        root.send(Command::Snapshot { project: pilot }),
        Err(Error::ProjectNotOpen { project: pilot })
    );
    assert_eq!(root.snapshot(reopened).revision, Revision(0));
    assert_eq!(
        events.try_iter().count(),
        0,
        "session commands emit no change"
    );
}

#[test]
fn setting_and_replacing_the_script_bumps_the_revision_emits_changes_and_undoes() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "Draft zero.");
    let events = root.engine.subscribe();

    let set = root.set_script(project, "Draft one.").unwrap();
    let replaced = root.set_script(project, "Draft two.").unwrap();
    let after_replace = root.snapshot(project);
    let undone = root.undo(project).unwrap();
    let after_undo = root.snapshot(project);
    let redone = root.redo(project).unwrap();
    let after_redo = root.snapshot(project);

    assert_eq!([set, replaced, undone, redone], [1, 2, 3, 4].map(Revision));
    assert_eq!(after_replace.project.script, "Draft two.");
    assert_eq!(after_undo.project.script, "Draft one.");
    assert_eq!(after_redo.project.script, "Draft two.");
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
    assert_eq!(
        changes,
        [
            (Revision(1), Mutation::SetScript),
            (Revision(2), Mutation::SetScript),
            (Revision(3), Mutation::Undo),
            (Revision(4), Mutation::Redo),
        ]
    );
}

#[test]
fn undo_walks_back_to_the_created_script_and_no_further() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "Draft zero.");
    root.set_script(project, "Draft one.").unwrap();
    root.set_script(project, "Draft two.").unwrap();

    root.undo(project).unwrap();
    root.undo(project).unwrap();

    assert_eq!(root.snapshot(project).project.script, "Draft zero.");
    assert_eq!(root.undo(project), Err(Error::NothingToUndo));
    assert_eq!(root.snapshot(project).revision, Revision(4));
}

#[test]
fn a_new_mutation_after_undo_abandons_the_redo() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "Draft zero.");
    root.set_script(project, "Draft one.").unwrap();
    root.undo(project).unwrap();

    root.set_script(project, "Another draft.").unwrap();

    assert_eq!(root.redo(project), Err(Error::NothingToRedo));
    assert_eq!(root.snapshot(project).project.script, "Another draft.");
}

#[test]
fn a_command_naming_a_stale_expected_revision_is_rejected_and_changes_nothing() {
    let root = TestRoot::new();
    let (project, _, created_at) = root.create("Pilot", "Draft zero.");
    let current = root.set_script(project, "Draft one.").unwrap();
    let events = root.engine.subscribe();

    let stale = root.send_at(
        created_at,
        Command::SetScript {
            project,
            script: "Overwrite.".into(),
        },
    );
    let fresh = root.send_at(
        current,
        Command::SetScript {
            project,
            script: "Draft two.".into(),
        },
    );

    let error = stale.unwrap_err();
    assert_eq!(
        error,
        Error::StaleRevision {
            expected: Revision(0),
            current: Revision(1),
        }
    );
    assert_eq!(error.code(), 1200);
    assert_eq!(
        fresh,
        Ok(Reply::Applied {
            revision: Revision(2)
        })
    );
    assert_eq!(root.snapshot(project).project.script, "Draft two.");
    assert_eq!(
        events.try_iter().count(),
        1,
        "only the fresh command changed anything"
    );
}

#[test]
fn a_snapshot_returns_the_project_at_the_current_revision() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "Draft zero.");
    root.set_script(project, "Draft one.").unwrap();

    let snapshot = root.snapshot(project);

    assert_eq!(
        snapshot,
        Snapshot {
            revision: Revision(1),
            cue_fits: Vec::new(),
            project: Project {
                clones: Vec::new(),
                voices: Vec::new(),
                cues: Vec::new(),
                characters: Vec::new(),
                name: "Pilot".into(),
                script: "Draft one.".into(),
                edit_rate: EditRate::new(24, 1).unwrap(),
                primary_format: Format::new(1080, 1920).unwrap(),
                storyboard: Storyboard::default(),
                assets: Vec::new(),
                timeline: Default::default(),
                routing_policy: Default::default(),
            },
        }
    );
}

#[test]
fn a_project_closed_and_reopened_in_a_fresh_root_keeps_its_state() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "Draft zero.");
    root.set_script(project, "Draft one.").unwrap();
    root.set_script(project, "Draft two.").unwrap();
    root.undo(project).unwrap();
    let before = root.snapshot(project);
    root.send(Command::CloseProject { project }).unwrap();

    let root = root.restart();
    let (reopened, revision) = root.open(&bundle).unwrap();

    assert_eq!(revision, Revision(3));
    assert_eq!(root.snapshot(reopened), before);
    assert_eq!(
        root.undo(reopened),
        Err(Error::NothingToUndo),
        "undo history lasts only for the session"
    );
}

#[test]
fn an_older_engine_refuses_a_newer_project_with_a_typed_error() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "Draft zero.");
    root.send(Command::CloseProject { project }).unwrap();
    let [database] = database_in(&bundle).try_into().expect("one database");
    rusqlite::Connection::open(&database)
        .unwrap()
        .pragma_update(None, "user_version", 999)
        .unwrap();

    let refused = root.open(&bundle).unwrap_err();

    assert!(
        matches!(
            refused,
            Error::ProjectTooNew {
                project_version: 999,
                ..
            }
        ),
        "{refused:?}"
    );
    assert_eq!(refused.code(), 1102);
    assert!(
        refused.to_string().contains("needs a newer engine"),
        "{refused}"
    );
}

#[test]
fn the_test_root_builds_services_over_its_temporary_cache_directory() {
    let root = TestRoot::new();

    let services = root.engine.services();

    assert_eq!(services.cache_dir, root.cache_dir());
    assert!(
        services.cache_dir.is_dir(),
        "composing creates the cache directory"
    );
}
