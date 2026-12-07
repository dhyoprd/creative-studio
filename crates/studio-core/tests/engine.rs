//! The engine's session and single-writer rules, through its public API.

use std::path::Path;
use std::sync::Arc;

use studio_core::api::{Command, Reply, Request};
use studio_core::{
    EditRate, Engine, Error, Format, FrameRequest, FrameStream, MediaError, MediaReader, MediaSpec,
    ProjectId, Revision, Services,
};
use tempfile::TempDir;

/// These tests never decode: a reader that supports nothing.
struct NoMedia;

impl MediaReader for NoMedia {
    fn probe(&self, _: &Path) -> Result<MediaSpec, MediaError> {
        Err(MediaError::Unsupported {
            reason: "no media in these tests".to_owned(),
        })
    }

    fn open(&self, file: &Path, _: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
        Err(self.probe(file).unwrap_err())
    }
}

fn engine(cache: &TempDir) -> Engine {
    Engine::new(Services {
        cache_dir: cache.path().to_owned(),
        media_reader: Arc::new(NoMedia),
    })
}

fn create(
    engine: &Engine,
    dir: &Path,
    name: &str,
) -> Result<(ProjectId, std::path::PathBuf), Error> {
    match engine.request(Request::new(Command::CreateProject {
        path: dir.to_owned(),
        name: name.to_owned(),
        script: String::new(),
        edit_rate: EditRate::new(30000, 1001).unwrap(),
        primary_format: Format::new(1920, 1080).unwrap(),
    }))? {
        Reply::Opened {
            project, bundle, ..
        } => Ok((project, bundle)),
        other => panic!("expected Opened, got {other:?}"),
    }
}

fn open(engine: &Engine, path: &Path) -> Result<Reply, Error> {
    engine.request(Request::new(Command::OpenProject {
        path: path.to_owned(),
    }))
}

#[test]
fn creating_over_an_existing_bundle_is_refused() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let engine = engine(&cache);
    let (_, bundle) = create(&engine, dir.path(), "Pilot").unwrap();

    let again = create(&engine, dir.path(), "Pilot");

    assert_eq!(again, Err(Error::ProjectExists { path: bundle }));
}

#[test]
fn a_name_that_is_not_a_portable_folder_name_creates_nothing() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let engine = engine(&cache);

    let refused = create(&engine, dir.path(), "../escape");

    assert!(
        matches!(refused, Err(Error::InvalidArgument { .. })),
        "{refused:?}"
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn opening_something_that_is_not_a_bundle_is_refused() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let engine = engine(&cache);
    let missing = dir.path().join("Missing.studio");
    let empty = dir.path().join("Empty.studio");
    std::fs::create_dir(&empty).unwrap();

    for path in [missing, empty] {
        let refused = open(&engine, &path);
        assert!(
            matches!(refused, Err(Error::NotAProject { .. })),
            "{path:?}: {refused:?}"
        );
    }
}

#[test]
fn opening_a_bundle_this_engine_has_open_names_its_handle() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let engine = engine(&cache);
    let (project, bundle) = create(&engine, dir.path(), "Pilot").unwrap();

    let again = open(&engine, &bundle);

    assert_eq!(
        again,
        Err(Error::ProjectAlreadyOpen {
            path: bundle,
            project
        })
    );
}

#[test]
fn a_bundle_open_in_another_engine_is_locked() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let first = engine(&cache);
    let second = engine(&cache);
    let (project, bundle) = create(&first, dir.path(), "Pilot").unwrap();

    let while_open = open(&second, &bundle);
    first
        .request(Request::new(Command::CloseProject { project }))
        .unwrap();
    let after_close = open(&second, &bundle);

    assert_eq!(while_open, Err(Error::ProjectLocked { path: bundle }));
    assert!(
        matches!(after_close, Ok(Reply::Opened { .. })),
        "{after_close:?}"
    );
}

#[test]
fn a_session_command_may_not_expect_a_revision() {
    let cache = tempfile::tempdir().unwrap();
    let engine = engine(&cache);

    let refused = engine.request(Request::new(Command::ListOpenProjects).expecting(Revision(0)));

    assert!(
        matches!(refused, Err(Error::InvalidRequest { .. })),
        "{refused:?}"
    );
}

#[test]
fn every_project_command_needs_an_open_project() {
    let cache = tempfile::tempdir().unwrap();
    let engine = engine(&cache);
    let project = ProjectId(42);

    for command in [
        Command::SetScript {
            project,
            script: String::new(),
        },
        Command::ImportMedia {
            project,
            path: "still.png".into(),
        },
        Command::Undo { project },
        Command::Redo { project },
        Command::Snapshot { project },
        Command::CloseProject { project },
    ] {
        assert_eq!(
            engine.request(Request::new(command.clone())),
            Err(Error::ProjectNotOpen { project }),
            "{command:?}"
        );
    }
}

#[test]
fn queries_check_the_expected_revision_too() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let engine = engine(&cache);
    let (project, _) = create(&engine, dir.path(), "Pilot").unwrap();

    let stale = engine.request(Request::new(Command::Snapshot { project }).expecting(Revision(5)));

    assert_eq!(
        stale,
        Err(Error::StaleRevision {
            expected: Revision(5),
            current: Revision(0)
        })
    );
}

#[test]
fn concurrent_clients_each_get_a_distinct_revision() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let engine = engine(&cache);
    let (project, _) = create(&engine, dir.path(), "Pilot").unwrap();

    let mut revisions: Vec<Revision> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|i| {
                let engine = engine.clone();
                scope.spawn(move || {
                    match engine.request(Request::new(Command::SetScript {
                        project,
                        script: format!("Draft {i}."),
                    })) {
                        Ok(Reply::Applied { revision }) => revision,
                        other => panic!("{other:?}"),
                    }
                })
            })
            .collect();
        workers.into_iter().map(|w| w.join().unwrap()).collect()
    });

    revisions.sort();
    assert_eq!(revisions, (1..=8).map(Revision).collect::<Vec<_>>());
}

#[test]
fn a_bundle_whose_database_is_not_sqlite_is_not_a_project() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let engine = engine(&cache);
    let (project, bundle) = create(&engine, dir.path(), "Pilot").unwrap();
    engine
        .request(Request::new(Command::CloseProject { project }))
        .unwrap();
    for entry in std::fs::read_dir(&bundle).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            std::fs::write(&path, vec![b'x'; 4096]).unwrap();
        }
    }

    let refused = open(&engine, &bundle);

    assert!(
        matches!(refused, Err(Error::NotAProject { .. })),
        "{refused:?}"
    );
}

#[test]
fn a_closed_project_can_be_reopened_at_once_while_others_keep_working() {
    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let engine = engine(&cache);
    let (busy, _) = create(&engine, dir.path(), "Busy").unwrap();
    let (_, bundle) = create(&engine, dir.path(), "Pilot").unwrap();

    std::thread::scope(|scope| {
        let reopener = scope.spawn(|| {
            let mut project = match open(&engine, &bundle) {
                Err(Error::ProjectAlreadyOpen { project, .. }) => project,
                other => panic!("{other:?}"),
            };
            for _ in 0..20 {
                engine
                    .request(Request::new(Command::CloseProject { project }))
                    .unwrap();
                project = match open(&engine, &bundle) {
                    Ok(Reply::Opened { project, .. }) => project,
                    other => panic!("reopening right after close: {other:?}"),
                };
            }
        });
        for i in 0..20 {
            engine
                .request(Request::new(Command::SetScript {
                    project: busy,
                    script: format!("Draft {i}."),
                }))
                .unwrap();
        }
        reopener.join().unwrap();
    });
}

#[test]
fn a_callback_subscriber_has_each_event_before_its_reply_and_can_stop() {
    use std::sync::{Arc, Mutex};
    use studio_core::api::{Event, Mutation};

    let (cache, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let engine = engine(&cache);
    let (project, _) = create(&engine, dir.path(), "Pilot").unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    engine.subscribe_with(move |event| {
        let mut seen = sink.lock().unwrap();
        seen.push(event.clone());
        seen.len() < 2
    });
    let script = |text: &str| Command::SetScript {
        project,
        script: text.to_owned(),
    };

    engine.request(Request::new(script("one"))).unwrap();
    let after_first = seen.lock().unwrap().clone();
    engine.request(Request::new(script("two"))).unwrap();
    engine.request(Request::new(script("three"))).unwrap();

    let changed = |revision| Event::Changed {
        project,
        revision: Revision(revision),
        what: Mutation::SetScript,
    };
    assert_eq!(after_first, [changed(1)]);
    assert_eq!(*seen.lock().unwrap(), [changed(1), changed(2)]);
}
