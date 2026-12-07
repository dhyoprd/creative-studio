//! The `.studio` bundle (ADR-0007): a folder holding one SQLite database and
//! a `blobs/` directory, so copying the folder moves the whole project.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OpenFlags, params};

use crate::error::Error;
use crate::model::{EditRate, Format, Project, Revision};

const DATABASE: &str = "project.sqlite";
const BLOBS: &str = "blobs";
const EXTENSION: &str = "studio";

/// Marks a SQLite file as a studio project ("STUD").
const APPLICATION_ID: i32 = 0x5354_5544;

/// The schema, one forward-only step per entry. Entry `i` takes a bundle from
/// schema version `i` to `i + 1`. Released entries are never edited: change
/// the schema by appending one.
const MIGRATIONS: &[&str] = &[
    // 1: the project row.
    "CREATE TABLE project (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        name TEXT NOT NULL,
        script TEXT NOT NULL,
        edit_rate_num INTEGER NOT NULL,
        edit_rate_den INTEGER NOT NULL,
        format_width INTEGER NOT NULL,
        format_height INTEGER NOT NULL,
        revision INTEGER NOT NULL
    );",
];

/// An open bundle. It holds SQLite's exclusive lock until dropped, so no
/// other engine process can write the project meanwhile.
pub(crate) struct Bundle {
    path: PathBuf,
    conn: Connection,
}

impl Bundle {
    /// Creates `<dir>/<name>.studio/` holding `project` at its initial revision.
    pub(crate) fn create(dir: &Path, project: &Project) -> Result<Bundle, Error> {
        validate_name(&project.name)?;
        let path = dir.join(format!("{}.{EXTENSION}", project.name));
        std::fs::create_dir_all(dir).map_err(Error::storage)?;
        if let Err(error) = std::fs::create_dir(&path) {
            return Err(match error.kind() {
                std::io::ErrorKind::AlreadyExists => Error::ProjectExists { path },
                _ => Error::storage(error),
            });
        }
        let created = Self::initialise(&path, project);
        if created.is_err() {
            // Leave nothing half-made behind; the creation error is the one to report.
            let _ = std::fs::remove_dir_all(&path);
        }
        created
    }

    fn initialise(path: &Path, project: &Project) -> Result<Bundle, Error> {
        std::fs::create_dir(path.join(BLOBS)).map_err(Error::storage)?;
        let mut conn = Connection::open(path.join(DATABASE)).map_err(Error::storage)?;
        lock(&conn, path)?;
        conn.pragma_update(None, "application_id", APPLICATION_ID)
            .map_err(Error::storage)?;
        migrate(&mut conn, MIGRATIONS, path)?;
        conn.execute(
            "INSERT INTO project (id, name, script, edit_rate_num, edit_rate_den,
                                  format_width, format_height, revision)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                project.name,
                project.script,
                project.edit_rate.num(),
                project.edit_rate.den(),
                project.primary_format.width(),
                project.primary_format.height(),
                stored(Revision::INITIAL)?,
            ],
        )
        .map_err(Error::storage)?;
        Ok(Bundle {
            path: path.to_owned(),
            conn,
        })
    }

    /// Opens an existing bundle, migrating it forward, and loads its project.
    pub(crate) fn open(path: &Path) -> Result<(Bundle, Project, Revision), Error> {
        let not_a_project = |reason: &str| Error::NotAProject {
            path: path.to_owned(),
            reason: reason.to_owned(),
        };
        let database = path.join(DATABASE);
        if !database.is_file() {
            return Err(not_a_project(&format!("it has no {DATABASE}")));
        }
        let mut conn = Connection::open_with_flags(
            &database,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(Error::storage)?;
        lock(&conn, path)?;
        let application_id: i32 = conn
            .pragma_query_value(None, "application_id", |row| row.get(0))
            .map_err(|error| opening(error, path))?;
        if application_id != APPLICATION_ID {
            return Err(not_a_project("its database belongs to another application"));
        }
        migrate(&mut conn, MIGRATIONS, path)?;
        std::fs::create_dir_all(path.join(BLOBS)).map_err(Error::storage)?;
        let bundle = Bundle {
            path: path.to_owned(),
            conn,
        };
        let (project, revision) = bundle.load()?;
        Ok((bundle, project, revision))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Reads the project row. A row that is missing or out of range means
    /// the bundle was never finished or was damaged outside the engine.
    fn load(&self) -> Result<(Project, Revision), Error> {
        let damaged = |reason: String| Error::NotAProject {
            path: self.path.clone(),
            reason,
        };
        let (name, script, rate_num, rate_den, width, height, revision) = self
            .conn
            .query_row(
                "SELECT name, script, edit_rate_num, edit_rate_den,
                        format_width, format_height, revision
                 FROM project WHERE id = 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, u32>(2)?,
                        row.get::<_, u32>(3)?,
                        row.get::<_, u32>(4)?,
                        row.get::<_, u32>(5)?,
                        row.get::<_, i64>(6)?,
                    ))
                },
            )
            .map_err(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => damaged("it has no project row".to_owned()),
                rusqlite::Error::FromSqlConversionFailure(..)
                | rusqlite::Error::IntegralValueOutOfRange(..)
                | rusqlite::Error::InvalidColumnType(..) => {
                    damaged(format!("its project row is damaged: {error}"))
                }
                _ => Error::storage(error),
            })?;
        let invalid = |error: Error| damaged(format!("its project row is damaged: {error}"));
        let project = Project {
            name,
            script,
            edit_rate: EditRate::new(rate_num, rate_den).map_err(invalid)?,
            primary_format: Format::new(width, height).map_err(invalid)?,
        };
        let revision = u64::try_from(revision)
            .map_err(|error| damaged(format!("its revision is damaged: {error}")))?;
        Ok((project, Revision(revision)))
    }

    /// Durably records `project` as of `revision`, all or nothing. Only the
    /// Script can change after creation in M1.
    pub(crate) fn save(&mut self, project: &Project, revision: Revision) -> Result<(), Error> {
        self.conn
            .execute(
                "UPDATE project SET script = ?1, revision = ?2 WHERE id = 1",
                params![project.script, stored(revision)?],
            )
            .map_err(Error::storage)?;
        Ok(())
    }
}

/// SQLite integers are signed.
fn stored(revision: Revision) -> Result<i64, Error> {
    i64::try_from(revision.0).map_err(Error::storage)
}

/// A project name becomes a folder name, so it must be one on every OS.
fn validate_name(name: &str) -> Result<(), Error> {
    const FORBIDDEN: &[char] = &['/', '\\', ':', '*', '?', '"', '<', '>', '|'];
    let problem = if name.trim().is_empty() {
        Some("it is empty")
    } else if name.trim() != name {
        Some("it starts or ends with whitespace")
    } else if name.ends_with('.') {
        Some("it ends with a dot")
    } else if name
        .chars()
        .any(|c| c.is_control() || FORBIDDEN.contains(&c))
    {
        Some(r#"it contains a control character or one of / \ : * ? " < > |"#)
    } else {
        None
    };
    match problem {
        Some(problem) => Err(Error::InvalidArgument {
            reason: format!("{name:?} can't be a project name: {problem}"),
        }),
        None => Ok(()),
    }
}

/// Takes SQLite's exclusive lock and keeps it for the connection's lifetime.
/// A bundle another engine holds is refused at once rather than waited for.
fn lock(conn: &Connection, path: &Path) -> Result<(), Error> {
    conn.busy_timeout(Duration::ZERO)
        .and_then(|()| conn.pragma_update(None, "locking_mode", "EXCLUSIVE"))
        .and_then(|()| conn.execute_batch("BEGIN EXCLUSIVE; COMMIT;"))
        .map_err(|error| opening(error, path))
}

/// What a SQLite error while opening a bundle means for the client.
fn opening(error: rusqlite::Error, path: &Path) -> Error {
    match error.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => Error::ProjectLocked {
            path: path.to_owned(),
        },
        Some(ErrorCode::NotADatabase) => Error::NotAProject {
            path: path.to_owned(),
            reason: "its database is not SQLite".to_owned(),
        },
        _ => Error::storage(error),
    }
}

/// Applies every migration past the bundle's schema version, each in its own
/// transaction, and refuses a bundle from a newer engine without touching it.
fn migrate(conn: &mut Connection, migrations: &[&str], path: &Path) -> Result<(), Error> {
    let version: u32 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(Error::storage)?;
    let engine_version = u32::try_from(migrations.len()).expect("fewer than 2^32 migrations");
    if version > engine_version {
        return Err(Error::ProjectTooNew {
            path: path.to_owned(),
            project_version: version,
            engine_version,
        });
    }
    for (step, sql) in (version..).zip(&migrations[version as usize..]) {
        let tx = conn.transaction().map_err(Error::storage)?;
        tx.execute_batch(sql).map_err(Error::storage)?;
        tx.pragma_update(None, "user_version", step + 1)
            .map_err(Error::storage)?;
        tx.commit().map_err(Error::storage)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const V1: &str = "CREATE TABLE note (body TEXT NOT NULL);";
    const V2: &str = "ALTER TABLE note ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;";

    fn version(conn: &Connection) -> u32 {
        conn.pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn migrations_run_forward_from_the_bundles_version_and_keep_its_data() {
        let path = Path::new("test.studio");
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, &[V1], path).unwrap();
        conn.execute("INSERT INTO note (body) VALUES ('kept')", [])
            .unwrap();

        migrate(&mut conn, &[V1, V2], path).unwrap();

        assert_eq!(version(&conn), 2);
        let (body, pinned): (String, i64) = conn
            .query_row("SELECT body, pinned FROM note", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!((body.as_str(), pinned), ("kept", 0));
    }

    #[test]
    fn a_bundle_from_a_newer_engine_is_refused_and_left_untouched() {
        let path = Path::new("test.studio");
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, &[V1, V2], path).unwrap();

        let refused = migrate(&mut conn, &[V1], path);

        assert_eq!(
            refused,
            Err(Error::ProjectTooNew {
                path: path.to_owned(),
                project_version: 2,
                engine_version: 1,
            })
        );
        assert_eq!(version(&conn), 2);
    }

    #[test]
    fn a_failing_migration_leaves_the_bundle_at_its_last_good_version() {
        let path = Path::new("test.studio");
        let mut conn = Connection::open_in_memory().unwrap();

        let failed = migrate(&mut conn, &[V1, "NOT SQL"], path);

        assert!(matches!(failed, Err(Error::Storage { .. })));
        assert_eq!(version(&conn), 1);
    }

    #[test]
    fn names_that_are_not_portable_folder_names_are_refused() {
        for name in [
            "", " ", " Pilot", "Pilot ", "a/b", r"a\b", "a:b", "Pilot.", "a\nb",
        ] {
            assert!(validate_name(name).is_err(), "{name:?}");
        }
        for name in ["Pilot", "Pilot 2", "été", "v1.2 cut"] {
            assert!(validate_name(name).is_ok(), "{name:?}");
        }
    }
}
