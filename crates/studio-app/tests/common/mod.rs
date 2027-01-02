//! The test composition root: `Services` built exactly as the `studio-app`
//! binary builds them, with temporary bundle and cache directories.

#![allow(dead_code)] // each integration test binary uses a different part of it

pub mod cloning;
pub mod edited;
pub mod elevenlabs;
pub mod faces;
pub mod fal;
pub mod film;
pub mod graph_ui;
pub mod harbour;
pub mod headless;
pub mod heard_timeline;
pub mod jobs;
pub mod local;
pub mod loopback;
pub mod m3_scenario;
pub mod m4_scenario;
pub mod m5_scenario;
pub mod m6_scenario;
pub mod pier;
pub mod scenario;
pub mod secrecy;
pub mod shot;
pub mod sounds;
pub mod spoken;
pub mod studio;
pub mod timeline_ui;
pub mod ui;
pub mod videos;
pub mod weights;
pub mod wire;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use studio_app::AppConfig;
use studio_core::api::{Command, Reply, Request};
use studio_core::{
    AssetId, CueId, EditRate, Engine, Error, Format, NodeId, NodeTypeId, Owner, ParamValue,
    PortRef, ProjectId, Revision, RunId, SceneId, Services, ShotId, Storyboard,
};
use studio_media::{ManualDevice, SoundDevice};
use studio_render::TextureRegistry;
use tempfile::TempDir;

/// The config every engine of a test in this process starts from. It asks no
/// Provider for prices, and whatever it does ask for goes to this machine,
/// where nobody answers unless the test says who.
pub fn config(cache_dir: PathBuf) -> AppConfig {
    let mut config = AppConfig::new(cache_dir);
    config.providers.refresh_prices = false;
    config.providers.loopback_port = Some(NOBODY);
    config
}

/// A port that no server of a test is given, as they get free ones above 1023.
pub const NOBODY: u16 = 1;

pub struct TestRoot {
    pub engine: Engine,
    /// Where the engine's previews go, as the desktop's window draws them.
    pub previews: Arc<TextureRegistry>,
    bundles: TempDir,
    cache: TempDir,
}

impl TestRoot {
    pub fn new() -> Self {
        Self::with_bundles(tempfile::tempdir().expect("temporary bundle directory"))
    }

    /// A fresh composition root over an existing bundle directory, with a
    /// new cache directory.
    pub fn with_bundles(bundles: TempDir) -> Self {
        Self::configured(bundles, |_| {})
    }

    /// A fresh root whose test Provider reports `steps` progress polls
    /// before each Job finishes.
    pub fn with_provider_steps(steps: u32) -> Self {
        Self::with_config(|config| config.providers.test_provider.progress_steps = steps)
    }

    /// A fresh root composed from the default config as `configure` changes it.
    pub fn with_config(configure: impl FnOnce(&mut AppConfig)) -> Self {
        let bundles = tempfile::tempdir().expect("temporary bundle directory");
        Self::configured(bundles, configure)
    }

    fn configured(bundles: TempDir, configure: impl FnOnce(&mut AppConfig)) -> Self {
        let cache = tempfile::tempdir().expect("temporary cache directory");
        Self::composed(bundles, cache, configure)
    }

    fn composed(bundles: TempDir, cache: TempDir, configure: impl FnOnce(&mut AppConfig)) -> Self {
        Self::heard_from(bundles, cache, configure, None)
    }

    fn heard_from(
        bundles: TempDir,
        cache: TempDir,
        configure: impl FnOnce(&mut AppConfig),
        device: Option<Arc<dyn SoundDevice>>,
    ) -> Self {
        let mut config = config(cache.path().join("cache"));
        configure(&mut config);
        let previews = Arc::new(TextureRegistry::new());
        let engine = studio_app::compose_with(&config, previews.clone(), device);
        Self {
            engine: engine.expect("compose"),
            previews,
            bundles,
            cache,
        }
    }

    /// A fresh root whose playback is heard on `device`.
    pub fn heard_on(device: &ManualDevice) -> Self {
        Self::heard_on_with(device, |_| {})
    }

    /// [`TestRoot::heard_on`], composed from the default config as `configure`
    /// changes it.
    pub fn heard_on_with(device: &ManualDevice, configure: impl FnOnce(&mut AppConfig)) -> Self {
        let bundles = tempfile::tempdir().expect("temporary bundle directory");
        let cache = tempfile::tempdir().expect("temporary cache directory");
        Self::heard_from(bundles, cache, configure, Some(Arc::new(device.clone())))
    }

    /// A fresh root composed from the default config, with its `Services`
    /// as `adjust` changes them, such as to register another Node type.
    pub fn with_services(adjust: impl FnOnce(&mut Services)) -> Self {
        Self::with(|_| {}, adjust)
    }

    /// A fresh root composed from the default config as `configure` changes
    /// it, with its `Services` as `adjust` changes them.
    pub fn with(
        configure: impl FnOnce(&mut AppConfig),
        adjust: impl FnOnce(&mut Services),
    ) -> Self {
        let dirs = [(); 2].map(|()| tempfile::tempdir().expect("temporary directory"));
        Self::with_services_in(dirs, configure, adjust)
    }

    /// [`TestRoot::with`], over the folders that [`TestRoot::stop`] handed
    /// back.
    pub fn with_services_in(
        [bundles, cache]: [TempDir; 2],
        configure: impl FnOnce(&mut AppConfig),
        adjust: impl FnOnce(&mut Services),
    ) -> Self {
        let mut config = config(cache.path().join("cache"));
        configure(&mut config);
        let previews = Arc::new(TextureRegistry::new());
        let mut services =
            studio_app::build_services_with(&config, previews.clone()).expect("services");
        adjust(&mut services);
        Self {
            engine: Engine::new(services),
            previews,
            bundles,
            cache,
        }
    }

    /// Shuts the engine down and composes a new one over the same bundle and
    /// cache directories, as after an engine restart.
    pub fn restart(self) -> Self {
        self.restart_with(|_| {})
    }

    /// [`TestRoot::restart`], with the new engine composed from the default
    /// config as `configure` changes it.
    pub fn restart_with(self, configure: impl FnOnce(&mut AppConfig)) -> Self {
        self.engine.shutdown();
        Self::composed(self.bundles, self.cache, configure)
    }

    /// Stops the engine, and hands back the folders of its projects and of
    /// all else it keeps.
    pub fn stop(self) -> [TempDir; 2] {
        self.engine.shutdown();
        [self.bundles, self.cache]
    }

    /// The per-user cache directory this root composed `Services` with.
    pub fn cache_dir(&self) -> PathBuf {
        self.cache.path().join("cache")
    }

    /// The folder this root's weights and cache are in.
    pub fn dir(&self) -> &Path {
        self.cache.path()
    }

    pub fn bundles(&self) -> &Path {
        self.bundles.path()
    }

    pub fn send(&self, command: Command) -> Result<Reply, Error> {
        self.engine.request(Request::new(command))
    }

    pub fn send_at(&self, revision: Revision, command: Command) -> Result<Reply, Error> {
        self.engine
            .request(Request::new(command).expecting(revision))
    }

    /// Creates `<name>.studio` in the bundle directory.
    pub fn create(&self, name: &str, script: &str) -> (ProjectId, PathBuf, Revision) {
        let reply = self
            .send(Command::CreateProject {
                path: self.bundles().to_owned(),
                name: name.to_owned(),
                script: script.to_owned(),
                edit_rate: EditRate::new(24, 1).unwrap(),
                primary_format: Format::new(1080, 1920).unwrap(),
            })
            .expect("create project");
        match reply {
            Reply::Opened {
                project,
                bundle,
                revision,
            } => (project, bundle, revision),
            other => panic!("expected Opened, got {other:?}"),
        }
    }

    /// Sends a session command that must succeed, such as `close_project`.
    pub fn apply_session(&self, command: Command) {
        self.send(command).expect("session command");
    }

    pub fn open(&self, bundle: &Path) -> Result<(ProjectId, Revision), Error> {
        match self.send(Command::OpenProject {
            path: bundle.to_owned(),
        })? {
            Reply::Opened {
                project, revision, ..
            } => Ok((project, revision)),
            other => panic!("expected Opened, got {other:?}"),
        }
    }

    pub fn set_script(&self, project: ProjectId, script: &str) -> Result<Revision, Error> {
        applied(self.send(Command::SetScript {
            project,
            script: script.to_owned(),
        }))
    }

    pub fn undo(&self, project: ProjectId) -> Result<Revision, Error> {
        applied(self.send(Command::Undo { project }))
    }

    pub fn redo(&self, project: ProjectId) -> Result<Revision, Error> {
        applied(self.send(Command::Redo { project }))
    }

    pub fn snapshot(&self, project: ProjectId) -> studio_core::api::Snapshot {
        match self.send(Command::Snapshot { project }).expect("snapshot") {
            Reply::Snapshot { snapshot } => snapshot,
            other => panic!("expected Snapshot, got {other:?}"),
        }
    }
}

fn applied(reply: Result<Reply, Error>) -> Result<Revision, Error> {
    match reply? {
        Reply::Applied { revision } => Ok(revision),
        other => panic!("expected Applied, got {other:?}"),
    }
}

/// The bundle's one SQLite database, found by its file header rather than
/// by name, so tests depend only on "a folder with a SQLite database".
pub fn database_in(bundle: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(bundle)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file())
        .filter(|path| std::fs::read(path).is_ok_and(|b| b.starts_with(b"SQLite format 3\0")))
        .collect()
}

impl TestRoot {
    /// Appends a Scene to the Storyboard.
    pub fn create_scene(&self, project: ProjectId, name: &str) -> Result<SceneId, Error> {
        match self.send(Command::CreateScene {
            project,
            name: name.to_owned(),
            index: None,
        })? {
            Reply::SceneCreated { scene, .. } => Ok(scene),
            other => panic!("expected SceneCreated, got {other:?}"),
        }
    }

    pub fn create_cue(&self, project: ProjectId, name: &str) -> CueId {
        let created = self.send(Command::CreateCue {
            project,
            name: name.to_owned(),
            index: None,
        });
        match created {
            Ok(Reply::CueCreated { cue, .. }) => cue,
            other => panic!("expected CueCreated, got {other:?}"),
        }
    }

    /// Appends a Shot to `scene`, or to the unplaced Shots.
    pub fn create_shot(
        &self,
        project: ProjectId,
        scene: Option<SceneId>,
        name: &str,
    ) -> Result<ShotId, Error> {
        match self.send(Command::CreateShot {
            project,
            name: name.to_owned(),
            scene,
            index: None,
        })? {
            Reply::ShotCreated { shot, .. } => Ok(shot),
            other => panic!("expected ShotCreated, got {other:?}"),
        }
    }

    /// Applies a mutation and returns the revision it reached.
    pub fn apply(&self, command: Command) -> Result<Revision, Error> {
        applied(self.send(command))
    }

    /// Imports the media file at `path` as an Asset.
    pub fn import(&self, project: ProjectId, path: PathBuf) -> AssetId {
        match self
            .send(Command::ImportMedia { project, path })
            .expect("import media")
        {
            Reply::AssetImported { asset, .. } => asset,
            other => panic!("expected AssetImported, got {other:?}"),
        }
    }

    /// Starts a Run of the Shot, of `targets` if any are given.
    pub fn run(
        &self,
        project: ProjectId,
        owner: impl Into<Owner>,
        targets: Option<Vec<NodeId>>,
    ) -> Result<RunId, Error> {
        match self.send(Command::Run {
            project,
            owner: owner.into(),
            targets,
            acceptance: None,
        })? {
            Reply::RunStarted { run } => Ok(run),
            other => panic!("expected RunStarted, got {other:?}"),
        }
    }

    /// Adds a Node of `node_type` to the Shot's graph, with `params` set.
    pub fn add_node<const N: usize>(
        &self,
        project: ProjectId,
        owner: impl Into<Owner>,
        node_type: &str,
        params: [(&str, ParamValue); N],
    ) -> NodeId {
        match self
            .send(Command::AddNode {
                project,
                owner: owner.into(),
                node_type: NodeTypeId::new(node_type),
                params: params
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), value))
                    .collect(),
            })
            .expect("add a Node")
        {
            Reply::NodeAdded { node, .. } => node,
            other => panic!("expected NodeAdded, got {other:?}"),
        }
    }

    /// Feeds input `input` of Node `to` from output `output` of Node `from`.
    pub fn connect(
        &self,
        project: ProjectId,
        owner: impl Into<Owner>,
        (from, output): (NodeId, &str),
        (to, input): (NodeId, &str),
    ) {
        self.apply(Command::Connect {
            project,
            owner: owner.into(),
            from: PortRef::new(from, output),
            to: PortRef::new(to, input),
        })
        .expect("connect");
    }

    /// Marks Node `node` as an Output Node.
    pub fn set_output(&self, project: ProjectId, owner: impl Into<Owner>, node: NodeId) {
        self.apply(Command::SetOutputNode {
            project,
            owner: owner.into(),
            node,
            output: true,
        })
        .expect("set the Output Node");
    }

    /// The project's Storyboard at its current revision.
    pub fn storyboard(&self, project: ProjectId) -> Storyboard {
        self.snapshot(project).project.storyboard
    }
}

/// Where the blob with `hash` lives in `bundle`.
pub fn blob(bundle: &Path, hash: &str) -> PathBuf {
    bundle.join("blobs").join(&hash[..2]).join(hash)
}

/// Every file under `dir`, or none if there is no such folder.
pub fn files_under(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flat_map(|entry| {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files_under(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

/// Copies all that is under `from` to `to`.
pub fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_folder(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}
