//! The `.studio` bundle (ADR-0007): a folder holding one SQLite database and
//! a `blobs/` directory, so copying the folder moves the whole project.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::types::FromSql;
use rusqlite::{Connection, ErrorCode, OpenFlags, Row, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::analysis::AnalysisId;
use crate::asset::{Asset, AssetId};
use crate::blobs::{BlobHash, BlobStore};
use crate::character::{Character, CharacterId};
use crate::compile::CacheKey;
use crate::cue::{Cue, CueId};
use crate::error::Error;
use crate::export::{ExportId, ExportRecord};
use crate::fallback::Fallbacks;
use crate::graph::{NodeGraph, NodeId};
use crate::jobs::{JobHandle, JobRequest};
use crate::ledger::{
    JobChange, JobRecord, JobRecordId, JobState, LastResult, NewJob, Timestamp, Unfinished,
};
use crate::media::{Correction, MediaSpec};
use crate::mixing::{ClipSound, Gain};
use crate::model::{EditRate, Format, NextIds, Project, Revision, State};
use crate::money::Usd;
use crate::owner::Owner;
use crate::pricing::Estimate;
use crate::providers::{EndpointId, ProviderId};
use crate::routing::RoutingPolicy;
use crate::sets::SetItemId;
use crate::storyboard::{Scene, SceneId, Shot, ShotId, Storyboard};
use crate::take::{Take, TakeId, TakeOutput};
use crate::time::Rational;
use crate::timeline::{
    Clip, ClipId, ClipSource, Placed, PlacedTake, Timeline, Track, TrackId, TrackKind,
};
use crate::voice::{Voice, VoiceId};

const DATABASE: &str = "project.sqlite";
const BLOBS: &str = "blobs";
const EXTENSION: &str = "studio";

/// Whether `folder` is a project bundle: `<name>.studio`, holding a database.
pub(crate) fn is_bundle(folder: &Path) -> bool {
    folder.extension().is_some_and(|e| e == EXTENSION) && folder.join(DATABASE).is_file()
}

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
    // 2: the Storyboard. Positions order Scenes, and Shots within their
    // Scene or among the unplaced Shots (scene IS NULL). Each Shot's Node
    // Graph is one JSON document in its serde form.
    "ALTER TABLE project ADD COLUMN next_scene INTEGER NOT NULL DEFAULT 1;
     ALTER TABLE project ADD COLUMN next_shot INTEGER NOT NULL DEFAULT 1;
     CREATE TABLE scene (
        id INTEGER PRIMARY KEY,
        position INTEGER NOT NULL UNIQUE,
        name TEXT NOT NULL
     );
     CREATE TABLE shot (
        id INTEGER PRIMARY KEY,
        scene INTEGER REFERENCES scene (id),
        position INTEGER NOT NULL,
        name TEXT NOT NULL,
        node_graph TEXT NOT NULL,
        UNIQUE (scene, position)
     );
     -- NULLs are distinct in UNIQUE, so the unplaced Shots need their own.
     CREATE UNIQUE INDEX unplaced_shot_position ON shot (position) WHERE scene IS NULL;",
    // 3: Assets. `blob` names the file under blobs/ holding the bytes;
    // `spec` is the probed MediaSpec in its serde form, `kind` included.
    "ALTER TABLE project ADD COLUMN next_asset INTEGER NOT NULL DEFAULT 1;
     CREATE TABLE asset (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL,
        blob TEXT NOT NULL CHECK (length(blob) = 64),
        spec TEXT NOT NULL
     );",
    // 4: Takes. Each Shot's Takes in the order its Runs yielded them, and
    // each Take's Output Node media as links to Assets. `cache_key` is the
    // Output Node's CacheKey in hex.
    "ALTER TABLE project ADD COLUMN next_take INTEGER NOT NULL DEFAULT 1;
     ALTER TABLE shot ADD COLUMN selected_take INTEGER;
     CREATE TABLE take (
        id INTEGER PRIMARY KEY,
        shot INTEGER NOT NULL REFERENCES shot (id),
        position INTEGER NOT NULL,
        compiled_at INTEGER NOT NULL,
        UNIQUE (shot, position)
     );
     CREATE TABLE take_output (
        take INTEGER NOT NULL REFERENCES take (id),
        position INTEGER NOT NULL,
        node INTEGER NOT NULL,
        cache_key TEXT NOT NULL CHECK (length(cache_key) = 64),
        asset INTEGER NOT NULL REFERENCES asset (id),
        PRIMARY KEY (take, position)
     );",
    // 5: the Timeline. Positions order Tracks from the bottom; a Track's
    // Clips are ordered by their start, which never ties. Times are exact fractions of a second. A
    // Clip places either a Shot, perhaps pinned to a Take, or an Asset.
    "ALTER TABLE project ADD COLUMN next_track INTEGER NOT NULL DEFAULT 1;
     ALTER TABLE project ADD COLUMN next_clip INTEGER NOT NULL DEFAULT 1;
     CREATE TABLE track (
        id INTEGER PRIMARY KEY,
        position INTEGER NOT NULL UNIQUE,
        kind TEXT NOT NULL
     );
     CREATE TABLE clip (
        id INTEGER PRIMARY KEY,
        track INTEGER NOT NULL REFERENCES track (id),
        shot INTEGER REFERENCES shot (id),
        pinned_take INTEGER REFERENCES take (id),
        asset INTEGER REFERENCES asset (id),
        start_num INTEGER NOT NULL,
        start_den INTEGER NOT NULL,
        in_num INTEGER NOT NULL,
        in_den INTEGER NOT NULL,
        out_num INTEGER NOT NULL,
        out_den INTEGER NOT NULL,
        CHECK ((shot IS NULL) <> (asset IS NULL)),
        CHECK (pinned_take IS NULL OR shot IS NOT NULL)
     );",
    // 6: the Export history. It is no part of the project's state, so
    // saving a revision leaves it alone. `settings` is the ExportSettings in
    // its serde form, and `revision` the one that was Exported.
    "ALTER TABLE project ADD COLUMN next_export INTEGER NOT NULL DEFAULT 1;
     CREATE TABLE export_history (
        id INTEGER PRIMARY KEY,
        revision INTEGER NOT NULL,
        settings TEXT NOT NULL
     );",
    // 7: the Job ledger. Like the Export history it is no part of the
    // project's state. A Job outlives its Shot, so `shot` is no reference,
    // and a Job outside a Run has neither Shot nor Node. `endpoint` is the
    // one compiled and `ran_on` the one it went to, which `provider` serves,
    // on this machine if `local`. `request`, `handle` and `error` are in
    // their serde form, as is `ports`, the Node's outputs the Job fills.
    // Times are in milliseconds since 1970, and costs in US dollars.
    "CREATE TABLE job (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        shot INTEGER,
        node INTEGER,
        cache_key TEXT NOT NULL CHECK (length(cache_key) = 64),
        endpoint TEXT NOT NULL,
        ran_on TEXT NOT NULL,
        provider TEXT NOT NULL,
        local INTEGER NOT NULL,
        request TEXT NOT NULL,
        ports TEXT NOT NULL,
        handle TEXT,
        state TEXT NOT NULL,
        est_cost_usd REAL NOT NULL,
        actual_cost_usd REAL,
        created_at INTEGER NOT NULL,
        submitted_at INTEGER,
        finished_at INTEGER,
        error TEXT,
        dismissed INTEGER NOT NULL DEFAULT 0
     );
     CREATE INDEX job_by_key ON job (cache_key);
     CREATE INDEX job_by_node ON job (shot, node);",
    // 8: when a Job was given up, so that the next engine to open the project
    // still asks its Provider to cancel it.
    "ALTER TABLE job ADD COLUMN cancel_requested_at INTEGER;",
    // 9: exact costs in the Job ledger, in billionths of a US dollar, and
    // whether an estimate is a minimum. Before, each was the nearest `f32`,
    // which is right to six decimal places for any Job below sixteen dollars.
    "ALTER TABLE job ADD COLUMN est_cost INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE job ADD COLUMN est_cost_is_minimum INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE job ADD COLUMN actual_cost INTEGER;
     UPDATE job SET
        est_cost = CAST(round(round(est_cost_usd, 6) * 1e9) AS INTEGER),
        actual_cost = CAST(round(round(actual_cost_usd, 6) * 1e9) AS INTEGER);
     ALTER TABLE job DROP COLUMN est_cost_usd;
     ALTER TABLE job DROP COLUMN actual_cost_usd;",
    // 10: the project's RoutingPolicy in its serde form.
    r#"ALTER TABLE project ADD COLUMN routing_policy TEXT NOT NULL DEFAULT
        '{"preset":"balanced","reach":"any","commercial_only":false,"confirm_threshold":"1.00"}';"#,
    // 11: whether each Asset is the user's media: imported, or made from what
    // is. Nobody recorded that of a Take's Assets before, so all count as it.
    "ALTER TABLE asset ADD COLUMN user_media INTEGER NOT NULL DEFAULT 1;",
    // 12: the Jobs that went to another Endpoint than the one compiled. A
    // Job's are the `Fallbacks` behind its result, its own included, and a
    // Take's are those of its Nodes.
    "ALTER TABLE job ADD COLUMN fallbacks TEXT NOT NULL DEFAULT '{}';
     ALTER TABLE take ADD COLUMN fallbacks TEXT NOT NULL DEFAULT '[]';",
    // 13: each Shot's Set in its serde form. One from before reads as the
    // default: a camera that nobody has directed.
    "ALTER TABLE shot ADD COLUMN stage TEXT NOT NULL DEFAULT '{}';",
    // 14: Characters, each with its references, in order, in their serde
    // form. `references` is a word of SQL's.
    "ALTER TABLE project ADD COLUMN next_character INTEGER NOT NULL DEFAULT 1;
     CREATE TABLE character (
        id INTEGER PRIMARY KEY,
        position INTEGER NOT NULL,
        name TEXT NOT NULL,
        images TEXT NOT NULL
    );",
    // 15: the Characters behind each Take, in their serde form.
    "ALTER TABLE take ADD COLUMN characters TEXT NOT NULL DEFAULT '[]';",
    // 16: the analysis each Job is part of, in its serde form, and the id of
    // the next one.
    "ALTER TABLE project ADD COLUMN next_analysis INTEGER NOT NULL DEFAULT 1;
     ALTER TABLE job ADD COLUMN analysis TEXT;",
    // 17: a Shot's Set under its own name, as near as SQL lets it: `set` is a
    // word of its.
    "ALTER TABLE shot RENAME COLUMN stage TO shot_set;",
    // 18: the Cue whose Run submitted a Job, which then has no Shot.
    "ALTER TABLE job ADD COLUMN cue INTEGER;
     CREATE INDEX job_by_cue_node ON job (cue, node);",
    // 19: audio Tracks, which have a `layout`, and the Output Node that a Clip
    // on one names for its sound.
    "ALTER TABLE track ADD COLUMN layout TEXT;
     ALTER TABLE clip ADD COLUMN output INTEGER;",
    // 20: how Clips and Tracks sound, of which those with pictures keep the
    // defaults.
    "ALTER TABLE clip ADD COLUMN gain INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE track ADD COLUMN gain INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE track ADD COLUMN pan INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE track ADD COLUMN muted INTEGER NOT NULL DEFAULT 0;",
    // 21: how long Clips are faded in and out and crossfaded, which none was.
    "ALTER TABLE clip ADD COLUMN fade_in_num INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE clip ADD COLUMN fade_in_den INTEGER NOT NULL DEFAULT 1;
     ALTER TABLE clip ADD COLUMN fade_out_num INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE clip ADD COLUMN fade_out_den INTEGER NOT NULL DEFAULT 1;
     ALTER TABLE clip ADD COLUMN crossfade_num INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE clip ADD COLUMN crossfade_den INTEGER NOT NULL DEFAULT 1;",
    // 22: the Clip that each is linked with, which none was.
    "ALTER TABLE clip ADD COLUMN linked INTEGER;",
    // 23: Cues, each with its Node Graph and the Shots it is anchored to in
    // their serde form, and their Takes. A Take is a Shot's or a Cue's.
    "ALTER TABLE project ADD COLUMN next_cue INTEGER NOT NULL DEFAULT 1;
     CREATE TABLE cue (
        id INTEGER PRIMARY KEY,
        position INTEGER NOT NULL UNIQUE,
        name TEXT NOT NULL,
        anchored_shots TEXT NOT NULL,
        node_graph TEXT NOT NULL,
        selected_take INTEGER
     );
     CREATE TABLE new_take (
        id INTEGER PRIMARY KEY,
        shot INTEGER REFERENCES shot (id),
        cue INTEGER REFERENCES cue (id),
        position INTEGER NOT NULL,
        compiled_at INTEGER NOT NULL,
        fallbacks TEXT NOT NULL,
        characters TEXT NOT NULL,
        UNIQUE (shot, position),
        UNIQUE (cue, position),
        CHECK ((shot IS NULL) <> (cue IS NULL))
     );
     INSERT INTO new_take (id, shot, position, compiled_at, fallbacks, characters)
        SELECT id, shot, position, compiled_at, fallbacks, characters FROM take;
     DROP TABLE take;
     ALTER TABLE new_take RENAME TO take;",
    // 24: Clips of Cues.
    "CREATE TABLE new_clip (
        id INTEGER PRIMARY KEY,
        track INTEGER NOT NULL REFERENCES track (id),
        shot INTEGER REFERENCES shot (id),
        cue INTEGER REFERENCES cue (id),
        pinned_take INTEGER REFERENCES take (id),
        output INTEGER,
        asset INTEGER REFERENCES asset (id),
        start_num INTEGER NOT NULL,
        start_den INTEGER NOT NULL,
        in_num INTEGER NOT NULL,
        in_den INTEGER NOT NULL,
        out_num INTEGER NOT NULL,
        out_den INTEGER NOT NULL,
        gain INTEGER NOT NULL,
        fade_in_num INTEGER NOT NULL,
        fade_in_den INTEGER NOT NULL,
        fade_out_num INTEGER NOT NULL,
        fade_out_den INTEGER NOT NULL,
        crossfade_num INTEGER NOT NULL,
        crossfade_den INTEGER NOT NULL,
        linked INTEGER,
        CHECK ((shot IS NOT NULL) + (cue IS NOT NULL) + (asset IS NOT NULL) = 1),
        CHECK (asset IS NULL OR (pinned_take IS NULL AND output IS NULL))
     );
     INSERT INTO new_clip (id, track, shot, pinned_take, output, asset,
                           start_num, start_den, in_num, in_den, out_num, out_den, gain,
                           fade_in_num, fade_in_den, fade_out_num, fade_out_den,
                           crossfade_num, crossfade_den, linked)
        SELECT id, track, shot, pinned_take, output, asset,
               start_num, start_den, in_num, in_den, out_num, out_den, gain,
               fade_in_num, fade_in_den, fade_out_num, fade_out_den,
               crossfade_num, crossfade_den, linked FROM clip;
     DROP TABLE clip;
     ALTER TABLE new_clip RENAME TO clip;",
    // 25: Voices, each with its reference sounds and its bindings, in order, in
    // their serde form, and the one each Character speaks in, which none did.
    // `references` is a word of SQL's.
    "ALTER TABLE project ADD COLUMN next_voice INTEGER NOT NULL DEFAULT 1;
     CREATE TABLE voice (
        id INTEGER PRIMARY KEY,
        position INTEGER NOT NULL UNIQUE,
        name TEXT NOT NULL,
        description TEXT,
        sounds TEXT NOT NULL,
        bindings TEXT NOT NULL
     );
     ALTER TABLE character ADD COLUMN voice INTEGER REFERENCES voice (id);",
    // 26: When each word is said in what an Output Node made, in its serde
    // form, which nobody knows of what was made before.
    "ALTER TABLE take_output ADD COLUMN words TEXT;",
    // 27: The clones that were made of the project's Voices, and what each Job
    // clones, if it does, both in their serde form.
    "ALTER TABLE project ADD COLUMN clones TEXT NOT NULL DEFAULT '[]';
     ALTER TABLE job ADD COLUMN cloning TEXT;",
    // 28: what each Asset was made with, in its serde form. Nobody knows that
    // of the Takes there are.
    "ALTER TABLE asset ADD COLUMN made_with TEXT NOT NULL DEFAULT '[]';
     UPDATE asset SET made_with = '[\"unrecorded\"]'
        WHERE id IN (SELECT asset FROM take_output);",
    // 29: what makes 3D media upright and as large as it is, in its serde form.
    // NULL for what needs nothing.
    "ALTER TABLE asset ADD COLUMN correction TEXT;",
    // 30: what each Scene's Location holds, in its serde form, which was
    // nothing. The ids in it and in the Sets of Shots are of one kind.
    "ALTER TABLE scene ADD COLUMN location TEXT NOT NULL DEFAULT '{}';
     ALTER TABLE project ADD COLUMN next_set_item INTEGER NOT NULL DEFAULT 1;",
];

/// The columns [`Bundle::job_record`] reads, in its order.
const JOB_RECORD: &str = "id, shot, node, cache_key, endpoint, ran_on, state, handle, \
                          est_cost, actual_cost, created_at, submitted_at, \
                          finished_at, error, dismissed, cancel_requested_at, \
                          est_cost_is_minimum, fallbacks, analysis, cue, cloning";

/// `owner` as the columns `shot` and `cue`, of which it fills one.
fn owner_columns(owner: Owner) -> Result<[Option<i64>; 2], Error> {
    let shot = owner.shot().map(|shot| stored(shot.0)).transpose()?;
    let cue = owner.cue().map(|cue| stored(cue.0)).transpose()?;
    Ok([shot, cue])
}

/// Whose a row is by those two columns, if anyone's, or what is wrong with it.
fn stored_owner(shot: Option<u64>, cue: Option<u64>) -> Result<Option<Owner>, &'static str> {
    match (shot, cue) {
        (shot, None) => Ok(shot.map(|shot| Owner::Shot(ShotId(shot)))),
        (None, cue) => Ok(cue.map(|cue| Owner::Cue(CueId(cue)))),
        (Some(_), Some(_)) => Err("is of both a Shot and a Cue"),
    }
}

/// What a Clip places by its columns, or what is wrong with them.
fn stored_source(
    [shot, cue]: [Option<u64>; 2],
    pinned_take: Option<TakeId>,
    output: Option<NodeId>,
    asset: Option<AssetId>,
) -> Result<ClipSource, &'static str> {
    match (stored_owner(shot, cue)?, asset) {
        (Some(owner), None) => Ok(ClipSource::from(PlacedTake {
            owner,
            pinned_take,
            output,
        })),
        (None, Some(asset)) => Ok(ClipSource::Asset { asset }),
        (Some(_), Some(_)) => Err("is of both a Take and an Asset"),
        (None, None) => Err("places nothing"),
    }
}

/// An open bundle. It holds SQLite's exclusive lock until dropped, so no
/// other engine process can write the project meanwhile.
pub(crate) struct Bundle {
    path: PathBuf,
    conn: Connection,
    blobs: BlobStore,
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
                                  format_width, format_height, revision, routing_policy)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                project.name,
                project.script,
                project.edit_rate.num(),
                project.edit_rate.den(),
                project.primary_format.width(),
                project.primary_format.height(),
                stored(Revision::INITIAL.0)?,
                written(&project.routing_policy)?,
            ],
        )
        .map_err(Error::storage)?;
        Ok(Bundle {
            path: path.to_owned(),
            conn,
            blobs: BlobStore::new(path.join(BLOBS)),
        })
    }

    /// Opens an existing bundle, migrating it forward, loads its project, and
    /// sweeps blobs no Asset references, which a crash between writing a
    /// blob and committing its row leaves behind (ADR-0007).
    pub(crate) fn open(path: &Path) -> Result<(Bundle, State, Revision), Error> {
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
            blobs: BlobStore::new(path.join(BLOBS)),
        };
        let (state, revision) = bundle.load()?;
        let mut referenced: BTreeSet<BlobHash> =
            state.project.assets.iter().map(|a| a.blob).collect();
        // What a Job that is still going passes on is part of its result, and
        // may be in no Asset: a sound that was trimmed is not.
        let passed_on = bundle.unfinished_jobs()?.into_iter();
        referenced.extend(passed_on.filter_map(|job| Some(job.passed_on?.blob)));
        bundle.blobs.sweep(&referenced).map_err(Error::storage)?;
        Ok((bundle, state, revision))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The bundle's blobs. A blob must be placed before the row naming it
    /// is saved.
    pub(crate) fn blobs(&self) -> &BlobStore {
        &self.blobs
    }

    /// Reads the project. A row that is missing or out of range means the
    /// bundle was never finished or was damaged outside the engine.
    fn load(&self) -> Result<(State, Revision), Error> {
        let (
            name,
            script,
            rate_num,
            rate_den,
            width,
            height,
            revision,
            next_scene,
            next_shot,
            next_asset,
            next_take,
            next_track,
            next_clip,
            routing_policy,
            next_character,
            next_cue,
            next_voice,
            clones,
            next_set_item,
        ) = self
            .conn
            .query_row(
                "SELECT name, script, edit_rate_num, edit_rate_den,
                        format_width, format_height, revision, next_scene, next_shot,
                        next_asset, next_take, next_track, next_clip, routing_policy, next_character,
                        next_cue, next_voice, clones, next_set_item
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
                        unsigned(row, 6)?,
                        unsigned(row, 7)?,
                        unsigned(row, 8)?,
                        unsigned(row, 9)?,
                        unsigned(row, 10)?,
                        unsigned(row, 11)?,
                        unsigned(row, 12)?,
                        row.get::<_, String>(13)?,
                        unsigned(row, 14)?,
                        unsigned(row, 15)?,
                        unsigned(row, 16)?,
                        row.get::<_, String>(17)?,
                        unsigned(row, 18)?,
                    ))
                },
            )
            .map_err(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => {
                    self.damaged("it has no project row".to_owned())
                }
                _ => self.reading("a damaged project row", error),
            })?;
        let invalid = |error: Error| self.damaged(format!("its project row is damaged: {error}"));
        let assets = self.load_assets()?;
        let storyboard = self.load_storyboard()?;
        let mut project = Project {
            name,
            script,
            edit_rate: EditRate::new(rate_num, rate_den).map_err(invalid)?,
            primary_format: Format::new(width, height).map_err(invalid)?,
            cues: self.load_cues(&storyboard)?,
            storyboard,
            characters: self.load_characters()?,
            voices: self.load_voices()?,
            clones: serde_json::from_str(&clones)
                .map_err(|error| self.damaged(format!("its clones are damaged: {error}")))?,
            assets,
            timeline: Timeline::default(),
            routing_policy: serde_json::from_str(&routing_policy)
                .map_err(|error| self.damaged(format!("its Routing Policy is damaged: {error}")))?,
        };
        (project.check_sets())
            .map_err(|error| self.damaged(format!("one of its Sets is damaged: {error}")))?;
        self.load_takes(&mut project)?;
        project.timeline = self.load_timeline(&project)?;
        let stored_ids = NextIds {
            scene: SceneId(next_scene),
            shot: ShotId(next_shot),
            cue: CueId(next_cue),
            asset: AssetId(next_asset),
            take: TakeId(next_take),
            track: TrackId(next_track),
            clip: ClipId(next_clip),
            character: CharacterId(next_character),
            voice: VoiceId(next_voice),
            set_item: SetItemId(next_set_item),
        };
        // Never trust a counter behind the ids already in use.
        let next_ids = stored_ids.past(&project);
        let state = State { project, next_ids };
        Ok((state, Revision(revision)))
    }

    /// Reads the Scenes and Shots in their stored order.
    fn load_storyboard(&self) -> Result<Storyboard, Error> {
        let mut storyboard = Storyboard::default();
        let mut scenes = self
            .conn
            .prepare("SELECT id, name, location FROM scene ORDER BY position")
            .map_err(Error::storage)?;
        let rows = scenes
            .query_map([], |row| {
                let scene = Scene::new(SceneId(unsigned(row, 0)?), row.get(1)?);
                Ok((scene, row.get::<_, String>(2)?))
            })
            .map_err(Error::storage)?;
        for row in rows {
            let (mut scene, location) =
                row.map_err(|error| self.reading("damaged Scene rows", error))?;
            scene.location = serde_json::from_str(&location).map_err(|error| {
                let id = scene.id;
                self.damaged(format!("the Location of Scene {id} is damaged: {error}"))
            })?;
            storyboard.scenes.push(scene);
        }
        let mut shots = self
            .conn
            .prepare(
                "SELECT id, scene, name, node_graph, selected_take, shot_set FROM shot
                 ORDER BY scene, position",
            )
            .map_err(Error::storage)?;
        let rows = shots
            .query_map([], |row| {
                Ok((
                    ShotId(unsigned(row, 0)?),
                    match row.get::<_, Option<i64>>(1)? {
                        None => None,
                        Some(_) => Some(SceneId(unsigned(row, 1)?)),
                    },
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    optional_unsigned(row, 4)?.map(TakeId),
                    row.get::<_, String>(5)?,
                ))
            })
            .map_err(Error::storage)?;
        for row in rows {
            let (id, scene, name, graph, selected_take, set) =
                row.map_err(|error| self.reading("damaged Shot rows", error))?;
            let graph: NodeGraph = serde_json::from_str(&graph).map_err(|error| {
                self.damaged(format!("the Node Graph of Shot {id} is damaged: {error}"))
            })?;
            let set = serde_json::from_str(&set).map_err(|error| {
                self.damaged(format!("the Set of Shot {id} is damaged: {error}"))
            })?;
            let shot = Shot {
                id,
                name,
                graph,
                set,
                takes: Vec::new(),
                selected_take,
            };
            let shots = match scene {
                None => &mut storyboard.unplaced,
                Some(scene) => {
                    let owner = storyboard.scenes.iter_mut().find(|s| s.id == scene);
                    let owner = owner.ok_or_else(|| {
                        self.damaged(format!(
                            "Shot {id} is in Scene {scene}, which does not exist"
                        ))
                    })?;
                    &mut owner.shots
                }
            };
            shots.push(shot);
        }
        Ok(storyboard)
    }

    /// Reads the Cues in their stored order, without their Takes. Each Shot one
    /// is anchored to must be in `storyboard`.
    fn load_cues(&self, storyboard: &Storyboard) -> Result<Vec<Cue>, Error> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT id, name, anchored_shots, node_graph, selected_take
                 FROM cue ORDER BY position",
            )
            .map_err(Error::storage)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    CueId(unsigned(row, 0)?),
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    optional_unsigned(row, 4)?.map(TakeId),
                ))
            })
            .map_err(Error::storage)?;
        rows.map(|row| {
            let (id, name, shots, graph, selected_take) =
                row.map_err(|error| self.reading("damaged Cue rows", error))?;
            let anchored_shots: Vec<ShotId> = serde_json::from_str(&shots).map_err(|error| {
                self.damaged(format!(
                    "the anchored Shots of Cue {id} are damaged: {error}"
                ))
            })?;
            let missing = |shot: &&ShotId| storyboard.shot(**shot).is_none();
            if let Some(shot) = anchored_shots.iter().find(missing) {
                let what = format!("Cue {id} is anchored to a missing Shot {shot}");
                return Err(self.damaged(what));
            }
            let graph = serde_json::from_str(&graph).map_err(|error| {
                self.damaged(format!("the Node Graph of Cue {id} is damaged: {error}"))
            })?;
            Ok(Cue {
                id,
                name,
                anchored_shots,
                graph,
                takes: Vec::new(),
                selected_take,
            })
        })
        .collect()
    }

    /// Reads the Characters in their stored order. One that names an Asset
    /// which isn't there is kept, as a Node that does is: `compile` says so.
    fn load_characters(&self) -> Result<Vec<Character>, Error> {
        let mut statement = self
            .conn
            .prepare("SELECT id, name, images, voice FROM character ORDER BY position")
            .map_err(Error::storage)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    CharacterId(unsigned(row, 0)?),
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    optional_unsigned(row, 3)?.map(VoiceId),
                ))
            })
            .map_err(Error::storage)?;
        rows.map(|row| {
            let (id, name, images, voice) =
                row.map_err(|error| self.reading("damaged Character rows", error))?;
            let references = serde_json::from_str(&images).map_err(|error| {
                self.damaged(format!(
                    "the references of Character {id} are damaged: {error}"
                ))
            })?;
            Ok(Character {
                id,
                name,
                references,
                voice,
            })
        })
        .collect()
    }

    /// Reads the Voices in their stored order. One that names an Asset which isn't
    /// there is kept, as a Character that does is.
    fn load_voices(&self) -> Result<Vec<Voice>, Error> {
        let mut statement = self
            .conn
            .prepare("SELECT id, name, description, sounds, bindings FROM voice ORDER BY position")
            .map_err(Error::storage)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    VoiceId(unsigned(row, 0)?),
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })
            .map_err(Error::storage)?;
        rows.map(|row| {
            let (id, name, description, sounds, bindings) =
                row.map_err(|error| self.reading("damaged Voice rows", error))?;
            let damaged = |what: &str, error: serde_json::Error| {
                self.damaged(format!("the {what} of Voice {id} are damaged: {error}"))
            };
            Ok(Voice {
                id,
                name,
                description,
                references: serde_json::from_str(&sounds)
                    .map_err(|error| damaged("references", error))?,
                bindings: serde_json::from_str(&bindings)
                    .map_err(|error| damaged("bindings", error))?,
            })
        })
        .collect()
    }

    /// Reads the Assets in id order. Each must name a blob that exists, or
    /// the bundle lost bytes outside the engine.
    fn load_assets(&self) -> Result<Vec<Asset>, Error> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT id, name, blob, spec, user_media, made_with, correction
                 FROM asset ORDER BY id",
            )
            .map_err(Error::storage)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    AssetId(unsigned(row, 0)?),
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, bool>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            })
            .map_err(Error::storage)?;
        let mut assets = Vec::new();
        for row in rows {
            let (id, name, blob, spec, user_media, made_with, correction) =
                row.map_err(|error| self.reading("damaged Asset rows", error))?;
            let blob = BlobHash::from_hex(&blob).ok_or_else(|| {
                self.damaged(format!("Asset {id} names an invalid blob {blob:?}"))
            })?;
            let spec: MediaSpec = serde_json::from_str(&spec).map_err(|error| {
                self.damaged(format!("the media spec of Asset {id} is damaged: {error}"))
            })?;
            let made_with = serde_json::from_str(&made_with).map_err(|error| {
                self.damaged(format!("what Asset {id} was made with is damaged: {error}"))
            })?;
            let correction = match correction {
                Some(correction) => serde_json::from_str(&correction).map_err(|error| {
                    self.damaged(format!("the correction of Asset {id} is damaged: {error}"))
                })?,
                None => Correction::NONE,
            };
            if !self.blobs.path(&blob).is_file() {
                return Err(self.damaged(format!("the blob {blob} of Asset {id} is missing")));
            }
            assets.push(Asset {
                id,
                name,
                blob,
                spec,
                user_media,
                made_with,
                correction,
            });
        }
        Ok(assets)
    }

    /// Reads the Takes of each Shot and Cue, in order, into `project`. Every
    /// Take must belong to one that is there and link only to the project's
    /// Assets, and every selected Take must be one of its owner's.
    fn load_takes(&self, project: &mut Project) -> Result<(), Error> {
        let mut outputs: BTreeMap<TakeId, Vec<TakeOutput>> = BTreeMap::new();
        let mut statement = self
            .conn
            .prepare(
                "SELECT take, node, cache_key, asset, words FROM take_output
                 ORDER BY take, position",
            )
            .map_err(Error::storage)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    TakeId(unsigned(row, 0)?),
                    NodeId(unsigned(row, 1)?),
                    row.get::<_, String>(2)?,
                    AssetId(unsigned(row, 3)?),
                    row.get::<_, Option<String>>(4)?,
                ))
            })
            .map_err(Error::storage)?;
        for row in rows {
            let (take, node, key, asset, words) =
                row.map_err(|error| self.reading("damaged Take output rows", error))?;
            let key = BlobHash::from_hex(&key).ok_or_else(|| {
                self.damaged(format!("Take {take} names an invalid cache key {key:?}"))
            })?;
            if project.asset(asset).is_err() {
                return Err(self.damaged(format!("Take {take} names a missing Asset {asset}")));
            }
            let words = words.map(|words| serde_json::from_str(&words)).transpose();
            let words = words.map_err(|error| {
                self.damaged(format!(
                    "the word timings of Take {take} are damaged: {error}"
                ))
            })?;
            outputs.entry(take).or_default().push(TakeOutput {
                node,
                key: CacheKey(key),
                asset,
                words,
            });
        }
        let mut statement = self
            .conn
            .prepare(
                "SELECT id, shot, compiled_at, fallbacks, characters, cue
                 FROM take ORDER BY position",
            )
            .map_err(Error::storage)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    TakeId(unsigned(row, 0)?),
                    optional_unsigned(row, 1)?,
                    Revision(unsigned(row, 2)?),
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    optional_unsigned(row, 5)?,
                ))
            })
            .map_err(Error::storage)?;
        for row in rows {
            let (id, shot, compiled_at, fallbacks, characters, cue) =
                row.map_err(|error| self.reading("damaged Take rows", error))?;
            let owner = stored_owner(shot, cue)
                .map_err(|why| self.damaged(format!("Take {id} {why}")))?
                .ok_or_else(|| self.damaged(format!("Take {id} is of no Shot or Cue")))?;
            let fallbacks = serde_json::from_str(&fallbacks).map_err(|error| {
                self.damaged(format!("the fallbacks of Take {id} are damaged: {error}"))
            })?;
            let characters = serde_json::from_str(&characters).map_err(|error| {
                self.damaged(format!("the Characters of Take {id} are damaged: {error}"))
            })?;
            let owned = project
                .owned_mut(owner)
                .map_err(|_| self.damaged(format!("Take {id} is of {owner}, which is missing")))?;
            owned.takes.push(Take {
                id,
                compiled_at,
                outputs: outputs.remove(&id).unwrap_or_default(),
                fallbacks,
                characters,
            });
        }
        for owner in project.owners() {
            let owned = project.owned(owner)?;
            if let Some(take) = owned.selected_take
                && owned.take(take).is_none()
            {
                return Err(self.damaged(format!(
                    "{owner} selects Take {take}, which is not one of its own"
                )));
            }
        }
        Ok(())
    }

    /// Reads the Tracks from the bottom up, then puts each Clip on its Track.
    /// Every Clip must be one the engine would have placed: its times sound,
    /// its source present, and clear of the other Clips on its Track.
    fn load_timeline(&self, project: &Project) -> Result<Timeline, Error> {
        let mut timeline = Timeline::default();
        let mut tracks = self
            .conn
            .prepare("SELECT id, kind, layout, gain, pan, muted FROM track ORDER BY position")
            .map_err(Error::storage)?;
        let rows = tracks
            .query_map([], |row| {
                let id = TrackId(unsigned(row, 0)?);
                let written = serde_json::json!({
                    "kind": row.get::<_, String>(1)?,
                    "layout": row.get::<_, Option<String>>(2)?,
                    "gain": row.get::<_, i32>(3)?,
                    "pan": row.get::<_, i32>(4)?,
                    "muted": row.get::<_, bool>(5)?,
                });
                Ok((id, written))
            })
            .map_err(Error::storage)?;
        for row in rows {
            let (id, written) = row.map_err(|error| self.reading("damaged Track rows", error))?;
            let kind: TrackKind = serde_json::from_value(written).map_err(|error| {
                self.damaged(format!("the kind of Track {id} is damaged: {error}"))
            })?;
            let track = Track {
                id,
                kind,
                clips: Vec::new(),
            };
            timeline.insert_track(track, None)?;
        }
        let mut clips = self
            .conn
            .prepare(
                "SELECT id, track, shot, pinned_take, asset,
                        start_num, start_den, in_num, in_den, out_num, out_den, output, gain,
                        fade_in_num, fade_in_den, fade_out_num, fade_out_den,
                        crossfade_num, crossfade_den, linked, cue
                 FROM clip ORDER BY id",
            )
            .map_err(Error::storage)?;
        let rows = clips
            .query_map([], |row| {
                let id = ClipId(unsigned(row, 0)?);
                let track = TrackId(unsigned(row, 1)?);
                let owner = [optional_unsigned(row, 2)?, optional_unsigned(row, 20)?];
                let pinned_take = optional_unsigned(row, 3)?.map(TakeId);
                let output = optional_unsigned(row, 11)?.map(NodeId);
                let asset = optional_unsigned(row, 4)?.map(AssetId);
                let source = stored_source(owner, pinned_take, output, asset);
                let time =
                    |column| Ok::<_, rusqlite::Error>((row.get(column)?, row.get(column + 1)?));
                let times = [
                    time(5)?,
                    time(7)?,
                    time(9)?,
                    time(13)?,
                    time(15)?,
                    time(17)?,
                ];
                let linked = optional_unsigned(row, 19)?.map(ClipId);
                Ok((id, track, source, times, row.get::<_, i32>(12)?, linked))
            })
            .map_err(Error::storage)?;
        for row in rows {
            let (id, track, source, times, gain, linked) =
                row.map_err(|error| self.reading("damaged Clip rows", error))?;
            let damaged = |error: Error| self.damaged(format!("Clip {id} is damaged: {error}"));
            let source = source.map_err(|why| self.damaged(format!("Clip {id} {why}")))?;
            let [start, in_point, out_point, fade_in, fade_out, crossfade] =
                times.map(|(num, den): (i64, u32)| Rational::new(num, den));
            let clip = Clip {
                id,
                source,
                start: start.map_err(damaged)?,
                in_point: in_point.map_err(damaged)?,
                out_point: out_point.map_err(damaged)?,
                linked,
                sound: ClipSound {
                    gain: Gain::new(gain).map_err(damaged)?,
                    fade_in: fade_in.map_err(damaged)?,
                    fade_out: fade_out.map_err(damaged)?,
                    crossfade: crossfade.map_err(damaged)?,
                },
            };
            clip.sound.check().map_err(damaged)?;
            let kind = timeline.track(track).map_err(damaged)?.kind;
            (clip.check_source(kind, project)).map_err(damaged)?;
            timeline.insert_clip(track, clip).map_err(damaged)?;
        }
        (timeline.check_links()).map_err(|error| self.damaged(error.to_string()))?;
        Ok(timeline)
    }

    /// The error for a bundle damaged outside the engine.
    fn damaged(&self, reason: String) -> Error {
        Error::NotAProject {
            path: self.path.clone(),
            reason,
        }
    }

    /// What an error reading `rows` (such as "a damaged project row") means:
    /// a value SQLite can't convert is damage, anything else a storage failure.
    fn reading(&self, rows: &str, error: rusqlite::Error) -> Error {
        match error {
            rusqlite::Error::FromSqlConversionFailure(..)
            | rusqlite::Error::IntegralValueOutOfRange(..)
            | rusqlite::Error::InvalidColumnType(..) => {
                self.damaged(format!("it has {rows}: {error}"))
            }
            _ => Error::storage(error),
        }
    }

    /// Hands out the next Export id, never to be handed out again.
    pub(crate) fn allocate_export(&mut self) -> Result<ExportId, Error> {
        let next: u64 = self
            .conn
            .query_row(
                "UPDATE project SET next_export = next_export + 1 WHERE id = 1
                 RETURNING next_export - 1",
                [],
                |row| unsigned(row, 0),
            )
            .map_err(|error| self.reading("a damaged project row", error))?;
        Ok(ExportId(next))
    }

    /// Hands out the next analysis id, never to be handed out again.
    pub(crate) fn allocate_analysis(&mut self) -> Result<AnalysisId, Error> {
        let next: u64 = self
            .conn
            .query_row(
                "UPDATE project SET next_analysis = next_analysis + 1 WHERE id = 1
                 RETURNING next_analysis - 1",
                [],
                |row| unsigned(row, 0),
            )
            .map_err(|error| self.reading("a damaged project row", error))?;
        Ok(AnalysisId(next))
    }

    /// Adds an entry to the Export history, at no new revision.
    pub(crate) fn record_export(&mut self, record: &ExportRecord) -> Result<(), Error> {
        let settings =
            serde_json::to_string(&record.settings).map_err(|error| Error::Internal {
                message: format!("cannot serialise Export settings: {error}"),
            })?;
        self.conn
            .execute(
                "INSERT INTO export_history (id, revision, settings) VALUES (?1, ?2, ?3)",
                params![
                    stored(record.export.0)?,
                    stored(record.revision.0)?,
                    settings
                ],
            )
            .map_err(Error::storage)?;
        Ok(())
    }

    /// The Export history, oldest first.
    pub(crate) fn exports(&self) -> Result<Vec<ExportRecord>, Error> {
        let mut rows = self
            .conn
            .prepare("SELECT id, revision, settings FROM export_history ORDER BY id")
            .map_err(Error::storage)?;
        let rows = rows
            .query_map([], |row| {
                Ok((
                    ExportId(unsigned(row, 0)?),
                    Revision(unsigned(row, 1)?),
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(Error::storage)?;
        rows.map(|row| {
            let (export, revision, settings) =
                row.map_err(|error| self.reading("damaged Export history rows", error))?;
            let settings = serde_json::from_str(&settings).map_err(|error| {
                self.damaged(format!(
                    "the settings of Export {export} are damaged: {error}"
                ))
            })?;
            Ok(ExportRecord {
                export,
                revision,
                settings,
            })
        })
        .collect()
    }

    /// Durably records `job` as submitting at `at`, at no new revision.
    pub(crate) fn record_job(&mut self, job: &NewJob, at: Timestamp) -> Result<JobRecord, Error> {
        let [shot, cue] = job.owner.map_or(Ok([None, None]), owner_columns)?;
        self.conn
            .execute(
                "INSERT INTO job (shot, node, cache_key, endpoint, ran_on, provider, local,
                                  request, ports, state, est_cost, est_cost_is_minimum,
                                  created_at, fallbacks, analysis, cue, cloning)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                         ?16, ?17)",
                params![
                    shot,
                    job.node.map(|n| stored(n.0)).transpose()?,
                    job.key.0.to_hex(),
                    job.chosen().0,
                    job.endpoint.id.0,
                    job.endpoint.provider.0,
                    job.endpoint.local,
                    json(&job.request)?,
                    json(&job.ports)?,
                    word(JobState::Submitting)?,
                    stored(job.est_cost.usd.as_nanos())?,
                    job.est_cost.minimum,
                    stored(at.0)?,
                    json(&job.fallbacks)?,
                    job.analysis.as_ref().map(json).transpose()?,
                    cue,
                    job.cloning.as_ref().map(json).transpose()?,
                ],
            )
            .map_err(Error::storage)?;
        self.job(JobRecordId(
            u64::try_from(self.conn.last_insert_rowid()).map_err(Error::storage)?,
        ))
    }

    /// Durably applies `change` to the Job `id`, at no new revision, and
    /// returns its record. `None` means that where the Job stands allows no
    /// such change, or it is made already, and nothing was written.
    pub(crate) fn change_job(
        &mut self,
        id: JobRecordId,
        change: &JobChange,
        at: Timestamp,
    ) -> Result<Option<JobRecord>, Error> {
        let mut record = self.job(id)?;
        if !record.apply(change, at) {
            return Ok(None);
        }
        let handle = match change {
            JobChange::Submitted(handle) => Some(json(handle)?),
            _ => None,
        };
        self.conn
            .execute(
                "UPDATE job SET state = ?2, handle = coalesce(?3, handle), submitted_at = ?4,
                                finished_at = ?5, error = ?6, cancel_requested_at = ?7,
                                dismissed = ?8, actual_cost = ?9
                 WHERE id = ?1",
                params![
                    stored(id.0)?,
                    word(record.state)?,
                    handle,
                    record.submitted_at.map(|t| stored(t.0)).transpose()?,
                    record.finished_at.map(|t| stored(t.0)).transpose()?,
                    record.error.as_ref().map(json).transpose()?,
                    record
                        .cancel_requested_at
                        .map(|t| stored(t.0))
                        .transpose()?,
                    record.dismissed,
                    record
                        .actual_cost_usd
                        .map(|usd| stored(usd.as_nanos()))
                        .transpose()?,
                ],
            )
            .map_err(Error::storage)?;
        Ok(Some(record))
    }

    /// Every Job in the ledger, oldest first.
    pub(crate) fn jobs(&self) -> Result<Vec<JobRecord>, Error> {
        self.job_rows("ORDER BY id", [], |row| self.job_record(row))
    }

    /// The Jobs that were still going when they were last written of, oldest
    /// first.
    pub(crate) fn unfinished_jobs(&self) -> Result<Vec<Unfinished>, Error> {
        let going = params![word(JobState::Submitting)?, word(JobState::Submitted)?];
        self.job_rows("WHERE state IN (?1, ?2) ORDER BY id", going, |row| {
            let record = self.job_record(row)?;
            let request: String = self.job_column(row, 24)?;
            // Nothing else of it is needed, so one from a time that asked in
            // another form does no harm.
            let request = serde_json::from_str::<JobRequest>(&request);
            let request = request.inspect_err(|error| {
                tracing::warn!(job = record.id.0, %error, "cannot read what a Job was asked for");
            });
            let request = request.ok();
            Ok(Unfinished {
                three_d_kind: request.as_ref().and_then(JobRequest::three_d_kind),
                passed_on: request.and_then(|request| request.passed_on().cloned()),
                fallbacks: self.job_json(row, 17)?,
                provider: ProviderId(self.job_column(row, 21)?),
                local: self.job_column(row, 22)?,
                ports: self.job_json(row, 23)?,
                handle: self.optional_job_json(row, 7)?,
                record,
            })
        })
    }

    /// The Jobs in the ledger that a Job for `node` of `owner`, making what
    /// `key` names, would repeat without anybody knowing their fate, oldest
    /// first: those `unknown` and not dismissed that made the same or were
    /// for the same Node, whatever it asked for then. Once a later Job of the
    /// same key or Node has succeeded, the user has gone past them. A Job that
    /// is for no Node repeats only what made the same.
    pub(crate) fn unknown_jobs(
        &self,
        owner: Option<Owner>,
        node: Option<NodeId>,
        key: &CacheKey,
    ) -> Result<Vec<JobRecordId>, Error> {
        let mut statement = self
            .conn
            .prepare_cached(
                "SELECT id FROM job AS old
                 WHERE state = ?4 AND dismissed = 0 AND (
                    (cache_key = ?1 AND NOT EXISTS (
                        SELECT 1 FROM job WHERE cache_key = ?1 AND id > old.id AND state = ?5))
                    OR (shot IS ?2 AND cue IS ?6 AND node = ?3 AND NOT EXISTS (
                        SELECT 1 FROM job
                        WHERE shot IS ?2 AND cue IS ?6 AND node = ?3 AND id > old.id
                            AND state = ?5)))
                 ORDER BY id",
            )
            .map_err(Error::storage)?;
        let [shot, cue] = owner.map_or(Ok([None, None]), owner_columns)?;
        let of = params![
            key.0.to_hex(),
            shot,
            node.map(|node| stored(node.0)).transpose()?,
            word(JobState::Unknown)?,
            word(JobState::Succeeded)?,
            cue,
        ];
        let jobs = statement.query_map(of, |row| unsigned(row, 0).map(JobRecordId));
        jobs.and_then(Iterator::collect).map_err(Error::storage)
    }

    /// The Job `id`, or [`Error::JobNotFound`].
    pub(crate) fn job(&self, id: JobRecordId) -> Result<JobRecord, Error> {
        let found = self.job_rows("WHERE id = ?1", params![stored(id.0)?], |row| {
            self.job_record(row)
        })?;
        found
            .into_iter()
            .next()
            .ok_or(Error::JobNotFound { job: id })
    }

    /// Where the last result of each Node of `owner` came from: its last Job
    /// that made something. One that failed or was cancelled left the Node's
    /// last result as it was, and one still going has made nothing yet.
    pub(crate) fn last_results(&self, owner: Owner) -> Result<BTreeMap<NodeId, LastResult>, Error> {
        let [shot, cue] = owner_columns(owner)?;
        let of = params![shot, word(JobState::Succeeded)?, cue];
        let last = self.job_rows(
            "WHERE id IN (
                SELECT MAX(id) FROM job
                WHERE shot IS ?1 AND cue IS ?3 AND node IS NOT NULL AND state = ?2
                GROUP BY node)",
            of,
            |row| {
                let record = self.job_record(row)?;
                let last = LastResult {
                    key: record.key,
                    ran_on: record.ran_on,
                    fallbacks: self.job_json(row, 17)?,
                };
                Ok(record.node.map(|node| (node, last)))
            },
        )?;
        Ok(last.into_iter().flatten().collect())
    }

    /// What `read` makes of each Job row that `which` selects.
    fn job_rows<T>(
        &self,
        which: &str,
        params: impl rusqlite::Params,
        read: impl Fn(&Row<'_>) -> Result<T, Error>,
    ) -> Result<Vec<T>, Error> {
        let mut statement = self
            .conn
            .prepare(&format!(
                "SELECT {JOB_RECORD}, provider, local, ports, request FROM job {which}"
            ))
            .map_err(Error::storage)?;
        let mut rows = statement.query(params).map_err(Error::storage)?;
        let mut read_rows = Vec::new();
        while let Some(row) = rows.next().map_err(Error::storage)? {
            read_rows.push(read(row)?);
        }
        Ok(read_rows)
    }

    /// The record in a row of the columns [`JOB_RECORD`].
    fn job_record(&self, row: &Row<'_>) -> Result<JobRecord, Error> {
        let damaged_rows = |error| self.reading("damaged Job rows", error);
        let number = |column| unsigned(row, column).map_err(damaged_rows);
        let optional = |column| optional_unsigned(row, column).map_err(damaged_rows);
        let id = JobRecordId(number(0)?);
        let key: String = self.job_column(row, 3)?;
        let key = BlobHash::from_hex(&key)
            .ok_or_else(|| self.damaged(format!("Job {id} names an invalid cache key {key:?}")))?;
        let handle: Option<JobHandle> = self.optional_job_json(row, 7)?;
        let mut fallbacks: Fallbacks = self.job_json(row, 17)?;
        Ok(JobRecord {
            id,
            owner: stored_owner(optional(1)?, optional(19)?)
                .map_err(|why| self.damaged(format!("Job {id} {why}")))?,
            node: optional(2)?.map(NodeId),
            analysis: self.optional_job_json(row, 18)?,
            cloning: self.optional_job_json(row, 20)?,
            key: CacheKey(key),
            endpoint: EndpointId(self.job_column(row, 4)?),
            ran_on: EndpointId(self.job_column(row, 5)?),
            fallback: fallbacks.remove(&CacheKey(key)),
            state: serde_json::from_value(self.job_column::<String>(row, 6)?.into()).map_err(
                |error| self.damaged(format!("the state of Job {id} is damaged: {error}")),
            )?,
            job: handle.map(|handle| handle.id),
            est_cost: Estimate {
                usd: Usd::from_nanos(number(8)?),
                minimum: self.job_column(row, 16)?,
            },
            actual_cost_usd: optional(9)?.map(Usd::from_nanos),
            created_at: Timestamp(number(10)?),
            submitted_at: optional(11)?.map(Timestamp),
            finished_at: optional(12)?.map(Timestamp),
            error: self.optional_job_json(row, 13)?,
            dismissed: self.job_column(row, 14)?,
            cancel_requested_at: optional(15)?.map(Timestamp),
        })
    }

    fn job_column<T: FromSql>(&self, row: &Row<'_>, column: usize) -> Result<T, Error> {
        row.get(column)
            .map_err(|error| self.reading("damaged Job rows", error))
    }

    fn job_json<T: DeserializeOwned>(&self, row: &Row<'_>, column: usize) -> Result<T, Error> {
        self.optional_job_json(row, column)?
            .ok_or_else(|| self.damaged("it has damaged Job rows: a value is missing".to_owned()))
    }

    fn optional_job_json<T: DeserializeOwned>(
        &self,
        row: &Row<'_>,
        column: usize,
    ) -> Result<Option<T>, Error> {
        let text: Option<String> = self.job_column(row, column)?;
        text.map(|text| serde_json::from_str(&text))
            .transpose()
            .map_err(|error| self.damaged(format!("it has damaged Job rows: {error}")))
    }

    /// Durably records `state` as of `revision`, all or nothing. The
    /// Storyboard is written whole.
    pub(crate) fn save(&mut self, state: &State, revision: Revision) -> Result<(), Error> {
        let tx = self.conn.transaction().map_err(Error::storage)?;
        let project = &state.project;
        tx.execute(
            "UPDATE project SET script = ?1, revision = ?2, next_scene = ?3, next_shot = ?4,
                                next_asset = ?5, next_take = ?6, next_track = ?7,
                                next_clip = ?8, routing_policy = ?9,
                                next_character = ?10, next_cue = ?11, next_voice = ?12,
                                clones = ?13, next_set_item = ?14
             WHERE id = 1",
            params![
                project.script,
                stored(revision.0)?,
                stored(state.next_ids.scene.0)?,
                stored(state.next_ids.shot.0)?,
                stored(state.next_ids.asset.0)?,
                stored(state.next_ids.take.0)?,
                stored(state.next_ids.track.0)?,
                stored(state.next_ids.clip.0)?,
                written(&project.routing_policy)?,
                stored(state.next_ids.character.0)?,
                stored(state.next_ids.cue.0)?,
                stored(state.next_ids.voice.0)?,
                json(&project.clones)?,
                stored(state.next_ids.set_item.0)?,
            ],
        )
        .map_err(Error::storage)?;
        // Rows go before the rows they reference.
        tx.execute_batch(
            "DELETE FROM clip; DELETE FROM track; DELETE FROM take_output; DELETE FROM take;
             DELETE FROM shot; DELETE FROM cue; DELETE FROM scene; DELETE FROM asset;
             DELETE FROM character; DELETE FROM voice;",
        )
        .map_err(Error::storage)?;
        {
            let mut voice_row = tx
                .prepare(
                    "INSERT INTO voice (id, position, name, description, sounds, bindings)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )
                .map_err(Error::storage)?;
            for (position, voice) in project.voices.iter().enumerate() {
                voice_row
                    .execute(params![
                        stored(voice.id.0)?,
                        stored(position as u64)?,
                        voice.name,
                        voice.description,
                        json(&voice.references)?,
                        json(&voice.bindings)?,
                    ])
                    .map_err(Error::storage)?;
            }
        }
        {
            let mut character_row = tx
                .prepare(
                    "INSERT INTO character (id, position, name, images, voice)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )
                .map_err(Error::storage)?;
            for (position, character) in project.characters.iter().enumerate() {
                character_row
                    .execute(params![
                        stored(character.id.0)?,
                        stored(position as u64)?,
                        character.name,
                        json(&character.references)?,
                        character.voice.map(|voice| stored(voice.0)).transpose()?,
                    ])
                    .map_err(Error::storage)?;
            }
        }
        {
            let mut scene_row = tx
                .prepare("INSERT INTO scene (id, position, name, location) VALUES (?1, ?2, ?3, ?4)")
                .map_err(Error::storage)?;
            let mut shot_row = tx
                .prepare(
                    "INSERT INTO shot (id, scene, position, name, node_graph, selected_take,
                                       shot_set)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )
                .map_err(Error::storage)?;
            let mut insert_shots = |scene: Option<SceneId>, shots: &[Shot]| {
                for (position, shot) in shots.iter().enumerate() {
                    let graph =
                        serde_json::to_string(&shot.graph).map_err(|error| Error::Internal {
                            message: format!("cannot serialise a Node Graph: {error}"),
                        })?;
                    let set =
                        serde_json::to_string(&shot.set).map_err(|error| Error::Internal {
                            message: format!("cannot serialise a Set: {error}"),
                        })?;
                    shot_row
                        .execute(params![
                            stored(shot.id.0)?,
                            scene.map(|s| stored(s.0)).transpose()?,
                            stored(position as u64)?,
                            shot.name,
                            graph,
                            shot.selected_take.map(|t| stored(t.0)).transpose()?,
                            set,
                        ])
                        .map_err(Error::storage)?;
                }
                Ok::<_, Error>(())
            };
            for (position, scene) in project.storyboard.scenes.iter().enumerate() {
                scene_row
                    .execute(params![
                        stored(scene.id.0)?,
                        stored(position as u64)?,
                        scene.name,
                        json(&scene.location)?,
                    ])
                    .map_err(Error::storage)?;
                insert_shots(Some(scene.id), &scene.shots)?;
            }
            insert_shots(None, &project.storyboard.unplaced)?;
        }
        {
            let mut cue_row = tx
                .prepare(
                    "INSERT INTO cue (id, position, name, anchored_shots, node_graph,
                                      selected_take)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )
                .map_err(Error::storage)?;
            for (position, cue) in project.cues.iter().enumerate() {
                cue_row
                    .execute(params![
                        stored(cue.id.0)?,
                        stored(position as u64)?,
                        cue.name,
                        json(&cue.anchored_shots)?,
                        json(&cue.graph)?,
                        cue.selected_take.map(|t| stored(t.0)).transpose()?,
                    ])
                    .map_err(Error::storage)?;
            }
        }
        {
            let mut asset_row = tx
                .prepare(
                    "INSERT INTO asset (id, name, blob, spec, user_media, made_with,
                                        correction)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )
                .map_err(Error::storage)?;
            for asset in &project.assets {
                let spec = serde_json::to_string(&asset.spec).map_err(|error| Error::Internal {
                    message: format!("cannot serialise a media spec: {error}"),
                })?;
                let corrected = !asset.correction.is_none();
                asset_row
                    .execute(params![
                        stored(asset.id.0)?,
                        asset.name,
                        asset.blob.to_hex(),
                        spec,
                        asset.user_media,
                        json(&asset.made_with)?,
                        corrected.then(|| json(&asset.correction)).transpose()?,
                    ])
                    .map_err(Error::storage)?;
            }
        }
        {
            let mut take_row = tx
                .prepare(
                    "INSERT INTO take (id, shot, position, compiled_at, fallbacks, characters,
                                       cue)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )
                .map_err(Error::storage)?;
            let mut output_row = tx
                .prepare(
                    "INSERT INTO take_output (take, position, node, cache_key, asset, words)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )
                .map_err(Error::storage)?;
            for owner in project.owners() {
                let [shot, cue] = owner_columns(owner)?;
                for (position, take) in project.owned(owner)?.takes.iter().enumerate() {
                    take_row
                        .execute(params![
                            stored(take.id.0)?,
                            shot,
                            stored(position as u64)?,
                            stored(take.compiled_at.0)?,
                            json(&take.fallbacks)?,
                            json(&take.characters)?,
                            cue,
                        ])
                        .map_err(Error::storage)?;
                    for (position, output) in take.outputs.iter().enumerate() {
                        output_row
                            .execute(params![
                                stored(take.id.0)?,
                                stored(position as u64)?,
                                stored(output.node.0)?,
                                output.key.0.to_hex(),
                                stored(output.asset.0)?,
                                output.words.as_ref().map(json).transpose()?,
                            ])
                            .map_err(Error::storage)?;
                    }
                }
            }
        }
        save_timeline(&tx, &project.timeline)?;
        tx.commit().map_err(Error::storage)
    }
}

/// Writes the Tracks and Clips, after the Shots, Takes and Assets they name.
fn save_timeline(tx: &rusqlite::Transaction<'_>, timeline: &Timeline) -> Result<(), Error> {
    let mut track_row = tx
        .prepare(
            "INSERT INTO track (id, position, kind, layout, gain, pan, muted)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )
        .map_err(Error::storage)?;
    let mut clip_row = tx
        .prepare(
            "INSERT INTO clip (id, track, shot, pinned_take, asset,
                               start_num, start_den, in_num, in_den, out_num, out_den,
                               output, gain,
                               fade_in_num, fade_in_den, fade_out_num, fade_out_den,
                               crossfade_num, crossfade_den, linked, cue)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                     ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
        )
        .map_err(Error::storage)?;
    for (position, track) in timeline.tracks.iter().enumerate() {
        let kind = serde_json::to_value(track.kind).map_err(|error| Error::Internal {
            message: format!("cannot serialise a Track kind: {error}"),
        })?;
        track_row
            .execute(params![
                stored(track.id.0)?,
                stored(position as u64)?,
                kind["kind"].as_str(),
                kind["layout"].as_str(),
                // One with pictures has none of these.
                kind["gain"].as_i64().unwrap_or_default(),
                kind["pan"].as_i64().unwrap_or_default(),
                kind["muted"].as_bool().unwrap_or_default(),
            ])
            .map_err(Error::storage)?;
        for clip in &track.clips {
            let ([shot, cue], pinned_take, output, asset) = match clip.source.placed() {
                Placed::Take(take) => {
                    let owner = owner_columns(take.owner)?;
                    (owner, take.pinned_take, take.output, None)
                }
                Placed::Asset(asset) => ([None, None], None, None, Some(asset.0)),
            };
            clip_row
                .execute(params![
                    stored(clip.id.0)?,
                    stored(track.id.0)?,
                    shot,
                    pinned_take.map(|t| stored(t.0)).transpose()?,
                    asset.map(stored).transpose()?,
                    clip.start.num(),
                    clip.start.den(),
                    clip.in_point.num(),
                    clip.in_point.den(),
                    clip.out_point.num(),
                    clip.out_point.den(),
                    output.map(|node| stored(node.0)).transpose()?,
                    i32::from(clip.sound.gain),
                    clip.sound.fade_in.num(),
                    clip.sound.fade_in.den(),
                    clip.sound.fade_out.num(),
                    clip.sound.fade_out.den(),
                    clip.sound.crossfade.num(),
                    clip.sound.crossfade.den(),
                    clip.linked.map(|linked| stored(linked.0)).transpose()?,
                    cue,
                ])
                .map_err(Error::storage)?;
        }
    }
    Ok(())
}

/// The serde form of `value`, for a column.
fn json(value: &impl Serialize) -> Result<String, Error> {
    serde_json::to_string(value).map_err(|error| Error::Internal {
        message: format!("cannot serialise what a column holds: {error}"),
    })
}

/// `state` as its column spells it, which is as the wire does.
fn word(state: JobState) -> Result<String, Error> {
    match serde_json::to_value(state) {
        Ok(serde_json::Value::String(word)) => Ok(word),
        other => Err(Error::Internal {
            message: format!("cannot serialise a Job state: {other:?}"),
        }),
    }
}

/// Reads a column stored from a `u64`; a negative value is out of range.
fn unsigned(row: &Row<'_>, column: usize) -> rusqlite::Result<u64> {
    let value: i64 = row.get(column)?;
    u64::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(column, value))
}

/// Reads a nullable column stored from a `u64`.
fn optional_unsigned(row: &Row<'_>, column: usize) -> rusqlite::Result<Option<u64>> {
    match row.get::<_, Option<i64>>(column)? {
        None => Ok(None),
        Some(_) => unsigned(row, column).map(Some),
    }
}

/// The stored form of `policy`.
fn written(policy: &RoutingPolicy) -> Result<String, Error> {
    serde_json::to_string(policy).map_err(|error| Error::Internal {
        message: format!("cannot serialise a Routing Policy: {error}"),
    })
}

/// SQLite integers are signed.
fn stored(value: u64) -> Result<i64, Error> {
    i64::try_from(value).map_err(Error::storage)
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

/// Whether SQLite is to enforce the schema's `REFERENCES`.
fn set_foreign_keys(conn: &Connection, enforced: bool) -> Result<(), Error> {
    conn.pragma_update(None, "foreign_keys", enforced)
        .map_err(Error::storage)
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

/// Whether any row refers to one that isn't there.
fn dangles(conn: &Connection) -> rusqlite::Result<bool> {
    conn.prepare("PRAGMA foreign_key_check")?.exists([])
}

/// Applies every migration past the bundle's schema version, each in its own
/// transaction, and refuses a bundle from a newer engine without touching it.
/// `REFERENCES` are enforced from then on, but not before: a table that others
/// refer to can only be made anew without that, so each migration is checked
/// whole instead (<https://www.sqlite.org/lang_altertable.html#otheralter>).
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
    set_foreign_keys(conn, false)?;
    for (step, sql) in (version..).zip(&migrations[version as usize..]) {
        let tx = conn.transaction().map_err(Error::storage)?;
        tx.execute_batch(sql).map_err(Error::storage)?;
        if dangles(&tx).map_err(Error::storage)? {
            return Err(Error::NotAProject {
                path: path.to_owned(),
                reason: "some of its rows refer to others that are missing".to_owned(),
            });
        }
        tx.pragma_update(None, "user_version", step + 1)
            .map_err(Error::storage)?;
        tx.commit().map_err(Error::storage)?;
    }
    set_foreign_keys(conn, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fallback::Fallback;
    use crate::fallback::tests::to;
    use crate::jobs::{FailureKind, JobFailure, JobId};
    use crate::ledger::JobEnd;
    use crate::node_types::{PortDecl, PortType};
    use crate::providers::{Capability, EndpointDescriptor};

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
    fn a_migration_that_leaves_a_row_dangling_is_undone_and_references_hold_after_one() {
        const TWO: &str = "CREATE TABLE book (id INTEGER PRIMARY KEY);
                           CREATE TABLE page (book INTEGER NOT NULL REFERENCES book);
                           INSERT INTO book VALUES (1);
                           INSERT INTO page VALUES (1);";
        let path = Path::new("test.studio");
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, &[TWO], path).unwrap();
        let page_of_no_book = conn.execute("INSERT INTO page VALUES (2)", []);
        assert!(page_of_no_book.is_err());

        let refused = migrate(&mut conn, &[TWO, "DELETE FROM book;"], path);

        assert!(matches!(refused, Err(Error::NotAProject { .. })));
        assert_eq!(version(&conn), 1);
        let books: i64 = conn
            .query_row("SELECT count(*) FROM book", [], |row| row.get(0))
            .unwrap();
        assert_eq!(books, 1);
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

    /// A bundle as the engine wrote it before the Storyboard existed.
    fn version_1_bundle(path: &Path) {
        std::fs::create_dir(path).unwrap();
        let mut conn = Connection::open(path.join(DATABASE)).unwrap();
        conn.pragma_update(None, "application_id", APPLICATION_ID)
            .unwrap();
        migrate(&mut conn, &MIGRATIONS[..1], path).unwrap();
        conn.execute(
            "INSERT INTO project VALUES (1, 'Pilot', 'Draft.', 24, 1, 1080, 1920, 5)",
            [],
        )
        .unwrap();
    }

    #[test]
    fn a_version_1_bundle_opens_with_an_empty_storyboard_it_can_then_keep() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Pilot.studio");
        version_1_bundle(&path);

        let (mut bundle, mut state, revision) = Bundle::open(&path).unwrap();
        let empty = state.project.storyboard.clone();
        let scene = state.next_ids.scene();
        let mut storyboard = Storyboard::default();
        storyboard
            .insert_scene(Scene::new(scene, "Cold open".into()), None)
            .unwrap();
        state.project.storyboard = storyboard;
        bundle.save(&state, revision.next()).unwrap();
        drop(bundle);
        let (_, reopened, reopened_at) = Bundle::open(&path).unwrap();

        assert_eq!(revision, Revision(5));
        assert_eq!(empty, Storyboard::default());
        assert_eq!(reopened_at, Revision(6));
        assert_eq!(reopened.project, state.project);
        assert_eq!(reopened.next_ids, state.next_ids);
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

    /// A bundle as M2's engine wrote it, before the Job ledger, with a Shot
    /// and an Export in it.
    fn version_6_bundle(path: &Path) {
        std::fs::create_dir(path).unwrap();
        let mut conn = Connection::open(path.join(DATABASE)).unwrap();
        conn.pragma_update(None, "application_id", APPLICATION_ID)
            .unwrap();
        migrate(&mut conn, &MIGRATIONS[..6], path).unwrap();
        conn.execute_batch(
            r#"INSERT INTO project (id, name, script, edit_rate_num, edit_rate_den,
                                    format_width, format_height, revision, next_shot, next_export)
               VALUES (1, 'Pilot', 'Draft.', 24, 1, 1080, 1920, 5, 2, 2);
               INSERT INTO shot (id, scene, position, name, node_graph)
               VALUES (1, NULL, 0, 'Lighthouse', '{"next_node":1,"nodes":[],"connections":[]}');
               INSERT INTO export_history (id, revision, settings)
               VALUES (1, 4, '{"codec":"av1","path":"cut.webm"}');"#,
        )
        .unwrap();
    }

    /// A bundle as M4's engine wrote it, before audio Tracks and Cues, with two
    /// Takes and one Clip on each of two Tracks.
    #[test]
    fn a_version_18_bundle_opens_with_its_takes_and_clips_as_they_were() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Pilot.studio");
        std::fs::create_dir(&path).unwrap();
        let mut conn = Connection::open(path.join(DATABASE)).unwrap();
        conn.pragma_update(None, "application_id", APPLICATION_ID)
            .unwrap();
        migrate(&mut conn, &MIGRATIONS[..18], &path).unwrap();
        conn.execute_batch(
            r#"INSERT INTO project (id, name, script, edit_rate_num, edit_rate_den,
                                    format_width, format_height, revision, next_shot,
                                    next_track, next_clip)
               VALUES (1, 'Pilot', '', 24, 1, 1080, 1920, 5, 2, 8, 4);
               INSERT INTO shot (id, scene, position, name, node_graph)
               VALUES (1, NULL, 0, 'Lighthouse', '{"next_node":1,"nodes":[],"connections":[]}');
               INSERT INTO take (id, shot, position, compiled_at)
               VALUES (4, 1, 1, 3), (9, 1, 0, 2);
               UPDATE shot SET selected_take = 9;
               INSERT INTO track (id, position, kind) VALUES (3, 1, 'video'), (7, 0, 'video');
               INSERT INTO clip (id, track, shot, start_num, start_den, in_num, in_den,
                                 out_num, out_den, pinned_take)
               VALUES (1, 3, 1, 1, 3, 0, 1, 1001, 1000, NULL),
                      (3, 7, 1, 0, 1, 1, 24, 2, 1, 4);"#,
        )
        .unwrap();
        drop(conn);

        let (mut bundle, state, revision) = Bundle::open(&path).unwrap();
        bundle.save(&state, revision).unwrap();
        drop(bundle);

        assert_eq!(state.project.cues, []);
        assert_eq!(state.project.voices, []);
        let shot = &state.project.storyboard.unplaced[0];
        let takes: Vec<_> = shot
            .takes
            .iter()
            .map(|t| (t.id.0, t.compiled_at.0))
            .collect();
        assert_eq!(takes, [(9, 2), (4, 3)]);
        assert_eq!(shot.selected_take, Some(TakeId(9)));
        let r = |num, den| Rational::new(num, den).unwrap();
        let track = |id, clip, pinned_take, start, in_point, out_point| Track {
            id: TrackId(id),
            kind: TrackKind::Video,
            clips: vec![Clip {
                id: ClipId(clip),
                source: ClipSource::Shot {
                    shot: ShotId(1),
                    pinned_take,
                    output: None,
                },
                start,
                in_point,
                out_point,
                sound: ClipSound::default(),
                linked: None,
            }],
        };
        let expected = [
            track(7, 3, Some(TakeId(4)), r(0, 1), r(1, 24), r(2, 1)),
            track(3, 1, None, r(1, 3), r(0, 1), r(1001, 1000)),
        ];
        assert_eq!(state.project.timeline.tracks, expected);
    }

    fn a_new_job() -> NewJob {
        NewJob {
            cloning: None,
            analysis: None,
            owner: Some(Owner::Shot(ShotId(1))),
            node: Some(NodeId(2)),
            key: CacheKey(BlobHash::of(b"a Node")),
            fallbacks: Fallbacks::new(),
            endpoint: EndpointDescriptor {
                est_cost_usd: 0.5,
                quality: 0.5,
                ..EndpointDescriptor::new(
                    "fake/video",
                    "fake",
                    "fake",
                    "fake-1",
                    &[Capability::TextToVideo],
                )
            },
            est_cost: Estimate {
                usd: "0.070000001".parse().unwrap(),
                minimum: true,
            },
            request: JobRequest::TextToVideo {
                audio: None,
                controls: Vec::new(),
                characters: Vec::new(),
                prompt: "A lighthouse".to_owned(),
                duration: Rational::whole(1),
                frame_size: Format::new(2, 2).unwrap(),
                resolution: None,
                rate: EditRate::new(24, 1).unwrap(),
                camera: None,
                seed: 7,
            },
            ports: vec![PortDecl::new("video", PortType::Video)],
        }
    }

    /// Records a Job for Node `node` of Shot 1 that makes `makes`, and ends it
    /// as `end`.
    fn a_job(bundle: &mut Bundle, node: u64, makes: &str, end: JobEnd) -> JobRecordId {
        let job = NewJob {
            node: Some(NodeId(node)),
            key: CacheKey(BlobHash::of(makes.as_bytes())),
            ..a_new_job()
        };
        let id = bundle.record_job(&job, Timestamp(5)).unwrap().id;
        let handle = JobHandle::new(JobId(format!("job-{id}")), ());
        for change in [JobChange::Submitted(handle), JobChange::Ended(end)] {
            bundle.change_job(id, &change, Timestamp(6)).unwrap();
        }
        id
    }

    #[test]
    fn a_job_of_unknown_fate_is_repeated_by_its_node_and_by_the_same_request() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Pilot.studio");
        version_6_bundle(&path);
        let (mut bundle, _, _) = Bundle::open(&path).unwrap();
        let unknown = || JobEnd::Unknown(JobFailure::other("lost"));
        let failed = || JobEnd::Failed(JobFailure::other("no"));
        let repeats = |bundle: &Bundle, shot, node, makes: &str| {
            let key = CacheKey(BlobHash::of(makes.as_bytes()));
            bundle
                .unknown_jobs(Some(Owner::Shot(ShotId(shot))), Some(NodeId(node)), &key)
                .unwrap()
        };

        a_job(&mut bundle, 2, "dusk", failed());
        let lost = a_job(&mut bundle, 2, "dusk", unknown());

        assert_eq!(repeats(&bundle, 1, 2, "dusk"), [lost]);
        assert_eq!(repeats(&bundle, 1, 2, "dawn"), [lost], "the same Node");
        assert_eq!(repeats(&bundle, 9, 9, "dusk"), [lost], "the same request");
        assert_eq!(repeats(&bundle, 1, 9, "dawn"), []);
        assert_eq!(repeats(&bundle, 9, 2, "dawn"), [], "another Shot's Node");

        a_job(&mut bundle, 2, "dusk", failed());
        assert_eq!(repeats(&bundle, 1, 2, "dusk"), [lost], "still nothing made");
        a_job(&mut bundle, 2, "dawn", JobEnd::Succeeded);
        assert_eq!(repeats(&bundle, 1, 2, "noon"), [], "the Node has moved on");
        assert_eq!(repeats(&bundle, 1, 2, "dusk"), [lost], "this one never was");
        a_job(&mut bundle, 2, "dusk", JobEnd::Succeeded);
        assert_eq!(repeats(&bundle, 1, 2, "dusk"), []);

        let again = a_job(&mut bundle, 2, "dusk", unknown());
        assert_eq!(repeats(&bundle, 1, 2, "dusk"), [again]);
        bundle
            .conn
            .execute(
                "UPDATE job SET dismissed = 1 WHERE id = ?1",
                [stored(again.0).unwrap()],
            )
            .unwrap();
        assert_eq!(repeats(&bundle, 1, 2, "dusk"), [], "dismissed");
    }

    #[test]
    fn an_asset_from_before_anybody_recorded_whose_it_is_counts_as_the_users() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Pilot.studio");
        version_6_bundle(&path);
        let blob = BlobHash::of(b"png");
        let file = BlobStore::new(path.join(BLOBS)).path(&blob);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, b"png").unwrap();
        let conn = Connection::open(path.join(DATABASE)).unwrap();
        conn.execute(
            r#"INSERT INTO asset (id, name, blob, spec)
               VALUES (1, 'still.png', ?1,
                       '{"kind":"image","width":1,"height":1,"codec":"png"}')"#,
            [blob.to_hex()],
        )
        .unwrap();
        drop(conn);

        let (mut bundle, mut state, revision) = Bundle::open(&path).unwrap();
        assert!(state.project.assets[0].user_media);

        state.project.assets[0].user_media = false;
        bundle.save(&state, revision.next()).unwrap();
        drop(bundle);
        let (_, reopened, _) = Bundle::open(&path).unwrap();
        assert!(!reopened.project.assets[0].user_media, "it is kept");
    }

    #[test]
    fn a_nodes_last_endpoint_is_where_the_last_job_that_made_something_ran() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Pilot.studio");
        version_6_bundle(&path);
        let (mut bundle, _, _) = Bundle::open(&path).unwrap();
        let mut record = |(shot, node): (Option<u64>, Option<u64>), on: &str, end| {
            let job = NewJob {
                owner: shot.map(|shot| Owner::Shot(ShotId(shot))),
                node: node.map(NodeId),
                endpoint: EndpointDescriptor {
                    id: EndpointId(on.to_owned()),
                    ..a_new_job().endpoint
                },
                ..a_new_job()
            };
            let id = bundle.record_job(&job, Timestamp(5)).unwrap().id;
            let handle = JobHandle::new(JobId(format!("job-{id}")), ());
            let submitted = JobChange::Submitted(handle);
            bundle.change_job(id, &submitted, Timestamp(6)).unwrap();
            if let Some(end) = end {
                let ended = JobChange::Ended(end);
                bundle.change_job(id, &ended, Timestamp(7)).unwrap();
            }
            id
        };
        let why = || JobFailure::other("no");
        let (made, node) = (|| Some(JobEnd::Succeeded), (Some(1), Some(2)));

        record(node, "first", made());
        record(node, "second", made());
        record(node, "failed", Some(JobEnd::Failed(why())));
        record(node, "cancelled", Some(JobEnd::Cancelled));
        record(node, "expired", Some(JobEnd::Expired(why())));
        record(node, "unknown", Some(JobEnd::Unknown(why())));
        record(node, "going", None);
        record((Some(1), Some(3)), "its own", made());
        record((Some(1), Some(4)), "failed", Some(JobEnd::Failed(why())));
        record((Some(2), Some(2)), "another Shot's", made());
        record((None, None), "outside any Run", made());

        let last = |bundle: &Bundle| {
            let last = bundle
                .last_results(Owner::Shot(ShotId(1)))
                .unwrap()
                .into_iter();
            last.map(|(node, last)| (node.0, last.ran_on.0))
                .collect::<Vec<_>>()
        };
        let own = (3, "its own".to_owned());
        assert_eq!(last(&bundle), [(2, "second".to_owned()), own]);
    }

    #[test]
    fn a_job_that_fell_back_keeps_where_from_and_why() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Pilot.studio");
        version_6_bundle(&path);
        let (mut bundle, _, _) = Bundle::open(&path).unwrap();
        let new = a_new_job();
        let fallback = Fallback {
            chosen: EndpointId("fake/first".to_owned()),
            ..to("fake/video", None)
        };
        let upstream = CacheKey(BlobHash::of(b"what it works from"));
        let fallbacks = Fallbacks::from([
            (new.key, fallback.clone()),
            (upstream, to("fake/still", None)),
        ]);
        let new = NewJob {
            fallbacks: fallbacks.clone(),
            ..new
        };

        let job = bundle.record_job(&new, Timestamp(5)).unwrap();

        assert_eq!(job.endpoint.0, "fake/first");
        assert_eq!(job.ran_on.0, "fake/video");
        assert_eq!(job.fallback, Some(fallback));
        let left = bundle.unfinished_jobs().unwrap();
        assert_eq!(
            left[0].fallbacks, fallbacks,
            "for the cache, after a restart"
        );
        assert_eq!(left[0].record, job);
        let handle = JobHandle::new(JobId("job".to_owned()), ());
        for change in [
            JobChange::Submitted(handle),
            JobChange::Ended(JobEnd::Succeeded),
        ] {
            bundle.change_job(job.id, &change, Timestamp(6)).unwrap();
        }
        let last = bundle.last_results(Owner::Shot(ShotId(1))).unwrap();
        let expected = LastResult {
            key: new.key,
            ran_on: EndpointId("fake/video".to_owned()),
            fallbacks,
        };
        assert_eq!(last, [(NodeId(2), expected)].into());
    }

    #[test]
    fn a_ledger_of_inexact_costs_becomes_exact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Pilot.studio");
        version_6_bundle(&path);
        let mut conn = Connection::open(path.join(DATABASE)).unwrap();
        migrate(&mut conn, &MIGRATIONS[..8], &path).unwrap();
        let costs: [(f32, Option<f32>); 3] = [(0.3, None), (0.0, Some(1.12)), (0.045, Some(0.01))];
        for (estimated, actual) in costs {
            conn.execute(
                r#"INSERT INTO job (cache_key, endpoint, ran_on, provider, local, request, ports,
                                    state, est_cost_usd, actual_cost_usd, created_at)
                   VALUES (?1, 'fake/video', 'fake/video', 'fake', 0, '{}', '[]', 'succeeded',
                           ?2, ?3, 1)"#,
                params![BlobHash::of(b"a Node").to_hex(), estimated, actual],
            )
            .unwrap();
        }
        drop(conn);

        let (mut bundle, _, _) = Bundle::open(&path).unwrap();

        let usd = |written: &str| written.parse::<Usd>().unwrap();
        let read = |job: &JobRecord| (job.est_cost, job.actual_cost_usd);
        let kept: Vec<_> = bundle.jobs().unwrap().iter().map(read).collect();
        let exactly = |written| Estimate::exactly(usd(written));
        assert_eq!(
            kept,
            [
                (exactly("0.30"), None),
                (exactly("0"), Some(usd("1.12"))),
                (exactly("0.045"), Some(usd("0.01"))),
            ]
        );
        let new = a_new_job();
        let recorded = bundle.record_job(&new, Timestamp(3)).unwrap();
        assert_eq!(recorded.est_cost, new.est_cost, "to the last billionth");
    }

    #[test]
    fn a_bundle_from_before_routing_policies_gets_the_defaults_and_keeps_what_is_set() {
        use crate::routing::{Reach, RoutingPreset};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Pilot.studio");
        version_6_bundle(&path);
        let mut conn = Connection::open(path.join(DATABASE)).unwrap();
        let adds_policies = |step: &&str| step.contains("routing_policy");
        let before = MIGRATIONS.iter().position(adds_policies).unwrap();
        migrate(&mut conn, &MIGRATIONS[..before], &path).unwrap();
        assert_eq!(version(&conn), before as u32);
        drop(conn);

        let (mut bundle, mut state, revision) = Bundle::open(&path).unwrap();
        let given = state.project.routing_policy.clone();
        let policy = RoutingPolicy {
            reach: Reach::Offline,
            budget: Some(Usd::from_cents(2_000)),
            ..given.clone()
        };
        state.project.routing_policy = policy.clone();
        bundle.save(&state, revision.next()).unwrap();
        drop(bundle);
        let (_, reopened, _) = Bundle::open(&path).unwrap();

        assert_eq!(revision, Revision(5), "its other data is as it was");
        assert_eq!(state.project.storyboard.unplaced.len(), 1);
        assert_eq!(
            given,
            RoutingPolicy {
                preset: RoutingPreset::Balanced,
                reach: Reach::Any,
                allowed_providers: None,
                commercial_only: false,
                per_job_cap: None,
                budget: None,
                confirm_threshold: Usd::from_cents(100),
            }
        );
        assert_eq!(reopened.project.routing_policy, policy);
    }

    #[test]
    fn a_bundle_from_before_sets_opens_with_undirected_cameras_it_can_then_change() {
        use crate::camera::{CameraKey, CameraPath, Millionths};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Pilot.studio");
        version_6_bundle(&path);
        let mut conn = Connection::open(path.join(DATABASE)).unwrap();
        let adds_sets = |step: &&str| step.contains("stage");
        let before = MIGRATIONS.iter().position(adds_sets).unwrap();
        migrate(&mut conn, &MIGRATIONS[..before], &path).unwrap();
        drop(conn);

        let (mut bundle, mut state, revision) = Bundle::open(&path).unwrap();
        let given = state.project.storyboard.unplaced[0].set.camera.clone();
        let mut key: CameraKey = given.keys()[0];
        key.camera.focal_length = Millionths::new(85.0).unwrap();
        let camera = CameraPath::new(vec![key]).unwrap();
        state.project.storyboard.unplaced[0].set.camera = camera;
        bundle.save(&state, revision.next()).unwrap();
        drop(bundle);
        let (_, reopened, _) = Bundle::open(&path).unwrap();

        assert_eq!(given, CameraPath::default());
        assert_eq!(reopened.project, state.project);
    }

    #[test]
    fn a_bundle_from_before_characters_opens_with_none_and_can_then_keep_some() {
        use crate::character::CharacterReference;
        use crate::character_lock::TakeCharacter;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Pilot.studio");
        version_6_bundle(&path);
        let mut conn = Connection::open(path.join(DATABASE)).unwrap();
        let adds_them = |step: &&str| step.contains("CREATE TABLE character");
        let before = MIGRATIONS.iter().position(adds_them).unwrap();
        migrate(&mut conn, &MIGRATIONS[..before], &path).unwrap();
        let old_take = "INSERT INTO take (id, shot, position, compiled_at) VALUES (1, 1, 0, 2)";
        conn.execute(old_take, []).unwrap();
        drop(conn);

        let (mut bundle, mut state, revision) = Bundle::open(&path).unwrap();
        let given = state.project.characters.clone();
        let take = &mut state.project.storyboard.unplaced[0].takes[0];
        let given_take = take.characters.clone();
        take.characters.push(TakeCharacter {
            node: NodeId(3),
            character: CharacterId(2),
            name: "Ana".to_owned(),
            sent: vec![CharacterReference {
                asset: AssetId(9),
                crop: None,
            }],
        });
        let deleted = state.next_ids.character();
        // One whose reference isn't there is kept: compile says what is wrong.
        state.project.characters = ["Ana", "Bo"]
            .map(|name| Character {
                id: state.next_ids.character(),
                name: name.to_owned(),
                references: vec![CharacterReference {
                    asset: AssetId(9),
                    crop: None,
                }],
                voice: None,
            })
            .into();
        state.project.characters.reverse();
        bundle.save(&state, revision.next()).unwrap();
        drop(bundle);
        let (_, reopened, _) = Bundle::open(&path).unwrap();

        assert_eq!(given, []);
        assert_eq!(given_take, []);
        assert_eq!(reopened.project, state.project);
        assert_eq!(deleted, CharacterId(1));
        assert_eq!(reopened.next_ids.character, CharacterId(4));
    }

    #[test]
    fn what_takes_from_before_were_made_with_is_unknown_and_of_imported_media_nothing() {
        use crate::made_with::MadeWith;
        use crate::providers::{OutputRights, UsageTerms};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Pilot.studio");
        version_6_bundle(&path);
        let blob = BlobHash::of(b"png");
        let file = BlobStore::new(path.join(BLOBS)).path(&blob);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, b"png").unwrap();
        let mut conn = Connection::open(path.join(DATABASE)).unwrap();
        let adds_it = |step: &&str| step.contains("asset ADD COLUMN made_with");
        let before = MIGRATIONS.iter().position(adds_it).unwrap();
        migrate(&mut conn, &MIGRATIONS[..before], &path).unwrap();
        let (blob, key) = (blob.to_hex(), "0".repeat(64));
        let spec = r#"{"kind":"image","width":1,"height":1,"codec":"png"}"#;
        conn.execute_batch(&format!(
            r#"INSERT INTO asset (id, name, blob, spec)
               VALUES (1, 'photo.png', '{blob}', '{spec}'), (2, 'Take 1', '{blob}', '{spec}');
               INSERT INTO take (id, shot, position, compiled_at, fallbacks, characters)
               VALUES (1, 1, 0, 2, '[]', '[]');
               INSERT INTO take_output (take, position, node, cache_key, asset)
               VALUES (1, 0, 1, '{key}', 2);"#
        ))
        .unwrap();
        drop(conn);

        let (mut bundle, mut state, revision) = Bundle::open(&path).unwrap();
        let assets = &mut state.project.assets;
        let given = [0, 1].map(|index| assets[index].made_with.clone());
        let note = "Not for film".to_owned();
        assets[1].made_with.push(MadeWith::Endpoint {
            endpoint: EndpointId("fake/video".to_owned()),
            output_rights: Some(OutputRights::Commercial),
            usage_terms: Some(UsageTerms::Restricted { note }),
        });
        bundle.save(&state, revision.next()).unwrap();
        drop(bundle);
        let (_, reopened, _) = Bundle::open(&path).unwrap();

        assert_eq!(given, [vec![], vec![MadeWith::Unrecorded]]);
        assert_eq!(reopened.project, state.project);
    }

    #[test]
    fn a_bundle_from_before_voices_opens_with_none_and_can_then_keep_some() {
        use crate::providers::ProviderId;
        use crate::time::TimeRange;
        use crate::voice::{ProviderVoice, VoiceBinding, VoiceMade, VoiceReference};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Pilot.studio");
        version_6_bundle(&path);
        let mut conn = Connection::open(path.join(DATABASE)).unwrap();
        let adds_them = |step: &&str| step.contains("CREATE TABLE voice");
        let before = MIGRATIONS.iter().position(adds_them).unwrap();
        migrate(&mut conn, &MIGRATIONS[..before], &path).unwrap();
        let ana = "INSERT INTO character (id, position, name, images) VALUES (1, 0, 'Ana', '[]')";
        conn.execute(ana, []).unwrap();
        drop(conn);

        let (mut bundle, mut state, revision) = Bundle::open(&path).unwrap();
        assert_eq!(state.project.voices, []);
        assert_eq!(state.project.characters[0].voice, None);
        let deleted = state.next_ids.voice();
        let range = TimeRange {
            start: Rational::ZERO,
            end: Rational::whole(2),
        };
        state.project.voices = ["Mara", "Bo"]
            .map(|name| Voice {
                id: state.next_ids.voice(),
                name: name.to_owned(),
                description: Some("Low and dry".to_owned()),
                references: vec![VoiceReference {
                    asset: AssetId(9),
                    range: Some(range),
                }],
                bindings: vec![VoiceBinding {
                    voice: ProviderVoice {
                        provider: ProviderId("elevenlabs".to_owned()),
                        set: None,
                        voice_id: "abc".to_owned(),
                    },
                    made: VoiceMade::ReadyMade,
                }],
            })
            .into();
        state.project.voices.reverse();
        state.project.characters[0].voice = Some(state.project.voices[0].id);
        bundle.save(&state, revision.next()).unwrap();
        // The rows of both are written again.
        bundle.save(&state, revision.next().next()).unwrap();
        drop(bundle);
        let (_, reopened, _) = Bundle::open(&path).unwrap();

        assert_eq!(reopened.project, state.project);
        assert_eq!(deleted, VoiceId(1));
        assert_eq!(reopened.next_ids.voice, VoiceId(4));
    }

    #[test]
    fn an_m2_bundle_opens_with_an_empty_ledger_it_can_then_keep() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Pilot.studio");
        version_6_bundle(&path);

        let (mut bundle, state, revision) = Bundle::open(&path).unwrap();
        assert_eq!(version(&bundle.conn), MIGRATIONS.len() as u32);
        assert_eq!(bundle.jobs().unwrap(), []);
        assert_eq!(bundle.exports().unwrap().len(), 1, "what it held is kept");
        assert_eq!(state.project.storyboard.unplaced[0].name, "Lighthouse");
        let recorded = bundle.record_job(&a_new_job(), Timestamp(3)).unwrap();
        // Saving the project rewrites its own rows only.
        bundle.save(&state, revision).unwrap();
        drop(bundle);
        let (bundle, reopened, reopened_at) = Bundle::open(&path).unwrap();

        assert_eq!(bundle.jobs().unwrap(), [recorded]);
        assert_eq!((reopened.project, reopened_at), (state.project, revision));
    }

    /// A bundle as the engine wrote it before Cues, with a Job of its Shot.
    fn version_17_bundle(path: &Path) {
        std::fs::create_dir(path).unwrap();
        let mut conn = Connection::open(path.join(DATABASE)).unwrap();
        conn.pragma_update(None, "application_id", APPLICATION_ID)
            .unwrap();
        migrate(&mut conn, &MIGRATIONS[..17], path).unwrap();
        let key = BlobHash::of(b"a Node").to_hex();
        conn.execute_batch(&format!(
            r#"INSERT INTO project (id, name, script, edit_rate_num, edit_rate_den,
                                    format_width, format_height, revision, next_shot)
               VALUES (1, 'Pilot', 'Draft.', 24, 1, 1080, 1920, 5, 2);
               INSERT INTO shot (id, scene, position, name, node_graph)
               VALUES (1, NULL, 0, 'Lighthouse', '{{"next_node":3,"nodes":[],"connections":[]}}');
               INSERT INTO job (shot, node, cache_key, endpoint, ran_on, provider, local, request,
                                ports, state, est_cost, created_at)
               VALUES (1, 2, '{key}', 'fake/video', 'fake/video', 'fake', 0, '{{}}',
                       '[]', 'succeeded', 0, 3);"#,
        ))
        .unwrap();
    }

    #[test]
    fn a_bundle_from_before_cues_keeps_its_shots_jobs_apart_from_theirs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Pilot.studio");
        version_17_bundle(&path);
        let (shot, cue) = (Owner::Shot(ShotId(1)), Owner::Cue(CueId(1)));

        let (mut bundle, _, _) = Bundle::open(&path).unwrap();
        let [old] = &bundle.jobs().unwrap()[..] else {
            panic!("it held one Job");
        };
        assert_eq!((old.owner, old.node), (Some(shot), Some(NodeId(2))));
        let of_a_cue = NewJob {
            owner: Some(cue),
            key: CacheKey(BlobHash::of(b"a line")),
            ..a_new_job()
        };
        let recorded = bundle.record_job(&of_a_cue, Timestamp(4)).unwrap();
        assert_eq!(recorded.owner, Some(cue));
        let ran = |bundle: &Bundle, owner| {
            let last = bundle.last_results(owner).unwrap().into_values();
            last.map(|last| last.key).collect::<Vec<_>>()
        };
        assert_eq!(ran(&bundle, cue), [], "it has made nothing yet");
        let handle = JobHandle::new(JobId("job".to_owned()), ());
        for change in [
            JobChange::Submitted(handle),
            JobChange::Ended(JobEnd::Succeeded),
        ] {
            let changed = bundle.change_job(recorded.id, &change, Timestamp(5));
            changed.unwrap();
        }
        drop(bundle);

        let (mut bundle, _, _) = Bundle::open(&path).unwrap();
        let owners: Vec<_> = (bundle.jobs().unwrap().iter())
            .map(|job| job.owner)
            .collect();
        assert_eq!(owners, [Some(shot), Some(cue)]);
        assert_eq!(ran(&bundle, shot), [old.key]);
        assert_eq!(ran(&bundle, cue), [of_a_cue.key]);

        // A Job of unknown fate holds up its own Node, not the one of the
        // same ids in a Shot.
        let lost = bundle.record_job(&of_a_cue, Timestamp(6)).unwrap().id;
        let nobody_knows = JobFailure::new(FailureKind::Unavailable, "no answer");
        let unknown = JobChange::Ended(JobEnd::Unknown(nobody_knows));
        bundle.change_job(lost, &unknown, Timestamp(7)).unwrap();
        let other = CacheKey(BlobHash::of(b"another line"));
        let node = NodeId(2);
        assert_eq!(
            bundle.unknown_jobs(Some(cue), Some(node), &other).unwrap(),
            [lost]
        );
        assert_eq!(
            bundle.unknown_jobs(Some(shot), Some(node), &other).unwrap(),
            []
        );
    }

    #[test]
    fn the_ledger_hands_an_unfinished_job_back_as_it_was_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Pilot.studio");
        version_6_bundle(&path);
        let (mut bundle, _, _) = Bundle::open(&path).unwrap();
        let new = a_new_job();
        let done = bundle.record_job(&new, Timestamp(1)).unwrap().id;
        let going = bundle.record_job(&new, Timestamp(2)).unwrap().id;
        let handle = JobHandle::new(JobId("job-1".to_owned()), ("queue/1", 3));
        let submitted = JobChange::Submitted(handle.clone());
        for id in [done, going] {
            bundle.change_job(id, &submitted, Timestamp(4)).unwrap();
        }
        let ended = JobChange::Ended(JobEnd::Succeeded);
        bundle.change_job(done, &ended, Timestamp(5)).unwrap();
        let waiting = JobFailure::new(FailureKind::BadKey, "no key is set");
        let waits = JobChange::Waiting(Some(waiting.clone()));
        bundle.change_job(going, &waits, Timestamp(6)).unwrap();
        let given_up = JobChange::CancelRequested;
        let expected = bundle.change_job(going, &given_up, Timestamp(6)).unwrap();
        let again = bundle.change_job(done, &submitted, Timestamp(7)).unwrap();
        drop(bundle);

        let (bundle, _, _) = Bundle::open(&path).unwrap();
        let [left] = &bundle.unfinished_jobs().unwrap()[..] else {
            panic!("one Job is unfinished");
        };

        assert_eq!(again, None, "a finished Job stays finished");
        assert_eq!(Some(&left.record), expected.as_ref());
        assert_eq!(left.record.id, going);
        assert_eq!(left.record.state, JobState::Submitted);
        assert_eq!(left.record.submitted_at, Some(Timestamp(4)));
        assert_eq!(left.record.error, Some(waiting));
        assert_eq!(left.record.cancel_requested_at, Some(Timestamp(6)));
        assert_eq!(left.record.est_cost, new.est_cost, "still a minimum");
        assert_eq!(left.record.actual_cost_usd, None);
        assert_eq!(left.handle, Some(handle));
        assert_eq!((left.provider.0.as_str(), left.local), ("fake", false));
        assert_eq!(left.ports, new.ports);
    }
}
