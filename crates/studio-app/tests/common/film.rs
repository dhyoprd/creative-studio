//! A project with one Shot, whose Node Graph a test builds and Runs through
//! the Command/Event API, in process or over JSON-RPC.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use studio_core::api::{Command, Event, Mutation, Reply, Request, RunOutcome, Snapshot};
use studio_core::{
    Asset, AssetId, BlobHash, CacheKey, Character, CharacterId, CueId, EditRate, EndpointId, Error,
    Format, JobPhase, JobRecord, MediaKind, MediaSpec, NodeId, NodeTypeId, Owner, ParamValue,
    PortRef, ProjectId, ProviderId, ProviderVoice, RunAcceptance, RunId, ShotId, TakeOutput,
    VoiceId,
};
use studio_ml::test_provider::PROVIDER;

use super::studio::Studio;

pub struct Film<'a> {
    pub studio: &'a mut dyn Studio,
    pub project: ProjectId,
    pub shot: ShotId,
    /// Whose Node Graph is built and Run: that of `shot`, unless a test turns
    /// to another.
    pub owner: Owner,
}

impl<'a> Film<'a> {
    /// A new project whose Shot has no Nodes yet.
    pub fn new(
        studio: &'a mut dyn Studio,
        bundles: &Path,
        frames_a_second: u32,
        (width, height): (u32, u32),
    ) -> Film<'a> {
        let created = studio.request(Request::new(Command::CreateProject {
            path: bundles.to_owned(),
            name: "Lighthouse".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(frames_a_second, 1).unwrap(),
            primary_format: Format::new(width, height).unwrap(),
        }));
        let Ok(Reply::Opened { project, .. }) = created else {
            panic!("expected Opened, got {created:?}");
        };
        studio.watch(project);
        let mut film = Film::of(studio, project, ShotId(0));
        let shot = film.create_shot("Lighthouse");
        film.turn_to(shot);
        film
    }

    /// `shot` of a project that is open.
    pub fn of(studio: &'a mut dyn Studio, project: ProjectId, shot: ShotId) -> Film<'a> {
        Film {
            studio,
            project,
            shot,
            owner: shot.into(),
        }
    }

    /// The project at `path`, as another [`Film`] left it with its `shot`.
    pub fn reopened(studio: &'a mut dyn Studio, path: &Path, shot: ShotId) -> Film<'a> {
        let path = path.to_owned();
        let opened = studio.request(Request::new(Command::OpenProject { path }));
        let Ok(Reply::Opened { project, .. }) = opened else {
            panic!("expected Opened, got {opened:?}");
        };
        studio.watch(project);
        Film::of(studio, project, shot)
    }

    /// From here on, `shot` is the one that is built and Run.
    pub fn turn_to(&mut self, shot: ShotId) {
        self.shot = shot;
        self.owner = shot.into();
    }

    /// Another Shot, unplaced.
    pub fn create_shot(&mut self, name: &str) -> ShotId {
        let created = self.send(Command::CreateShot {
            project: self.project,
            name: name.to_owned(),
            scene: None,
            index: None,
        });
        match created {
            Reply::ShotCreated { shot, .. } => shot,
            other => panic!("expected ShotCreated, got {other:?}"),
        }
    }

    pub fn send(&mut self, command: Command) -> Reply {
        self.studio.request(Request::new(command)).unwrap()
    }

    /// Sends a command that must be refused, and returns why it was.
    pub fn refusal(&mut self, command: Command) -> Error {
        self.studio.request(Request::new(command)).unwrap_err()
    }

    pub fn snapshot(&mut self) -> Snapshot {
        let project = self.project;
        match self.send(Command::Snapshot { project }) {
            Reply::Snapshot { snapshot } => snapshot,
            other => panic!("expected Snapshot, got {other:?}"),
        }
    }

    pub fn characters(&mut self) -> Vec<Character> {
        self.snapshot().project.characters
    }

    pub fn create_character(&mut self, name: &str) -> CharacterId {
        let (project, name) = (self.project, name.to_owned());
        match self.send(Command::CreateCharacter { project, name }) {
            Reply::CharacterCreated { character, .. } => character,
            other => panic!("expected CharacterCreated, got {other:?}"),
        }
    }

    pub fn create_voice(&mut self, name: &str) -> VoiceId {
        let (project, name) = (self.project, name.to_owned());
        match self.send(Command::CreateVoice { project, name }) {
            Reply::VoiceCreated { voice, .. } => voice,
            other => panic!("expected VoiceCreated, got {other:?}"),
        }
    }

    /// Binds `voice` to one of the test Provider's own.
    pub fn bind(&mut self, voice: VoiceId, voice_id: &str) {
        self.send(Command::AddVoiceBinding {
            project: self.project,
            voice,
            of: ProviderVoice {
                provider: ProviderId(PROVIDER.to_owned()),
                set: None,
                voice_id: voice_id.to_owned(),
            },
        });
    }

    /// What each Output Node made for the newest Take of the owner.
    pub fn newest_take(&mut self) -> Vec<TakeOutput> {
        let (project, owner) = (self.project, self.owner);
        match self.send(Command::ListTakes { project, owner }) {
            Reply::Takes { mut takes, .. } => takes.pop().expect("a Take").outputs,
            other => panic!("expected Takes, got {other:?}"),
        }
    }

    /// Waits for the next change of this kind, whatever else happens.
    pub fn await_change(&mut self, wanted: Mutation) {
        while !matches!(
            self.studio.next_event(),
            Event::Changed { what, .. } if what == wanted
        ) {}
    }

    pub fn import(&mut self, file: &Path) -> AssetId {
        let (project, path) = (self.project, file.to_owned());
        match self.send(Command::ImportMedia { project, path }) {
            Reply::AssetImported { asset, .. } => asset,
            other => panic!("expected AssetImported, got {other:?}"),
        }
    }

    pub fn add<const N: usize>(
        &mut self,
        node_type: &str,
        params: [(&str, ParamValue); N],
    ) -> NodeId {
        let added = self.send(Command::AddNode {
            project: self.project,
            owner: self.owner,
            node_type: NodeTypeId::new(node_type),
            params: params.map(|(name, value)| (name.to_owned(), value)).into(),
        });
        match added {
            Reply::NodeAdded { node, .. } => node,
            other => panic!("expected NodeAdded, got {other:?}"),
        }
    }

    /// Keeps what came out of `port` of `node` as an Asset.
    pub fn keep(&mut self, node: NodeId, port: &str, name: &str) -> Asset {
        let kept = self.send(Command::KeepAsAsset {
            project: self.project,
            owner: self.owner,
            output: PortRef::new(node, port),
            name: Some(name.to_owned()),
        });
        let Reply::AssetKept { asset, .. } = kept else {
            panic!("expected AssetKept, got {kept:?}");
        };
        self.snapshot().project.asset(asset).unwrap().clone()
    }

    /// Where the file of `asset` is.
    pub fn file_of(&mut self, asset: AssetId) -> PathBuf {
        let project = self.project;
        match self.send(Command::LocateAsset { project, asset }) {
            Reply::AssetLocated { file, .. } => file,
            other => panic!("expected AssetLocated, got {other:?}"),
        }
    }

    pub fn connect(&mut self, from: (NodeId, &str), to: (NodeId, &str)) {
        self.send(Command::Connect {
            project: self.project,
            owner: self.owner,
            from: PortRef::new(from.0, from.1),
            to: PortRef::new(to.0, to.1),
        });
    }

    /// Sets a param, or without a `value` returns it to its default.
    pub fn set_param(&mut self, node: NodeId, name: &str, value: Option<ParamValue>) {
        self.send(Command::SetParam {
            project: self.project,
            owner: self.owner,
            node,
            name: name.to_owned(),
            value,
        });
    }

    pub fn pin(&mut self, node: NodeId, endpoint: &str) {
        self.send(Command::PinEndpoint {
            project: self.project,
            owner: self.owner,
            node,
            endpoint: Some(EndpointId(endpoint.to_owned())),
        });
    }

    pub fn unpin(&mut self, node: NodeId) {
        self.send(Command::PinEndpoint {
            project: self.project,
            owner: self.owner,
            node,
            endpoint: None,
        });
    }

    /// Makes `node` the one Output Node of the owner.
    pub fn set_only_output(&mut self, node: NodeId) {
        let project = self.snapshot().project;
        let nodes = project.owned(self.owner).unwrap().graph.nodes.iter();
        let others = Vec::from_iter(nodes.filter(|of| of.output).map(|of| of.id));
        for other in others {
            self.send(Command::SetOutputNode {
                project: self.project,
                owner: self.owner,
                node: other,
                output: false,
            });
        }
        self.set_output(node);
    }

    pub fn set_output(&mut self, node: NodeId) {
        self.send(Command::SetOutputNode {
            project: self.project,
            owner: self.owner,
            node,
            output: true,
        });
    }

    /// Starts a Run of the owner, which may be refused.
    pub fn start(&mut self, acceptance: Option<RunAcceptance>) -> Result<RunId, Error> {
        let started = self.studio.request(Request::new(Command::Run {
            project: self.project,
            owner: self.owner,
            targets: None,
            acceptance,
        }))?;
        match started {
            Reply::RunStarted { run } => Ok(run),
            other => panic!("expected RunStarted, got {other:?}"),
        }
    }

    /// Runs the owner, and returns how that ended.
    pub fn run(&mut self) -> RunOutcome {
        self.start(None).unwrap();
        self.finish().0
    }

    /// Runs the owner, which must fail, and returns every word about it.
    pub fn run_in_vain(&mut self) -> String {
        match self.run() {
            outcome @ RunOutcome::Failed { .. } => format!("{outcome:?}"),
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    /// Waits for the end of the Run, and returns how it ended and the phases
    /// each Node was in, one after another.
    pub fn finish(&mut self) -> (RunOutcome, Vec<(NodeId, JobPhase)>) {
        let mut phases = Vec::new();
        loop {
            match self.studio.next_event() {
                Event::RunFinished { outcome, .. } => return (outcome, phases),
                Event::NodeProgress {
                    node,
                    phase: Some(phase),
                    ..
                } if phases.last() != Some(&(node, phase)) => phases.push((node, phase)),
                _ => {}
            }
        }
    }

    /// The key of each Node, as the graph is now.
    pub fn keys(&mut self) -> BTreeMap<NodeId, CacheKey> {
        let (project, owner) = (self.project, self.owner);
        match self.send(Command::Compile { project, owner }) {
            Reply::Compiled { dag, .. } => dag.nodes.iter().map(|n| (n.id, n.key)).collect(),
            other => panic!("expected Compiled, got {other:?}"),
        }
    }

    pub fn jobs(&mut self) -> Vec<JobRecord> {
        let project = self.project;
        match self.send(Command::ListJobs { project }) {
            Reply::Jobs { jobs, .. } => jobs,
            other => panic!("expected Jobs, got {other:?}"),
        }
    }

    /// A new Cue at `index`, or after the last.
    pub fn create_cue(&mut self, name: &str, index: Option<u32>) -> CueId {
        let created = self.send(Command::CreateCue {
            project: self.project,
            name: name.to_owned(),
            index,
        });
        match created {
            Reply::CueCreated { cue, .. } => cue,
            other => panic!("expected CueCreated, got {other:?}"),
        }
    }

    /// Applies `command`, and checks that undoing it once brings back all there
    /// was, and that redoing it does it again. Returns what it replied.
    pub fn in_one_step(&mut self, command: Command) -> Reply {
        let project = self.project;
        let before = self.snapshot();
        let reply = self.send(command);
        let after = self.snapshot();
        assert_eq!(after.revision.0, before.revision.0 + 1);
        self.send(Command::Undo { project });
        assert_eq!(self.snapshot().project, before.project);
        self.send(Command::Redo { project });
        assert_eq!(self.snapshot().project, after.project);
        reply
    }

    /// The first Job that is as `wanted`, once one is.
    pub fn job_once(&mut self, wanted: impl Fn(&JobRecord) -> bool) -> JobRecord {
        let since = Instant::now();
        loop {
            let jobs = self.jobs();
            if let Some(job) = jobs.iter().find(|job| wanted(job)) {
                return job.clone();
            }
            let waited = since.elapsed();
            assert!(waited < Duration::from_secs(60), "none is: {jobs:#?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// What every Asset is, and its content.
    pub fn assets(&mut self) -> Vec<(MediaSpec, BlobHash)> {
        let assets = self.snapshot().project.assets.into_iter();
        assets.map(|asset| (asset.spec, asset.blob)).collect()
    }

    /// The kind and content of every Asset.
    pub fn media(&mut self) -> Vec<(MediaKind, BlobHash)> {
        let assets = self.assets().into_iter();
        assets.map(|(spec, blob)| (spec.kind(), blob)).collect()
    }

    pub fn takes(&mut self) -> usize {
        let (project, owner) = (self.project, self.owner);
        match self.send(Command::ListTakes { project, owner }) {
            Reply::Takes { takes, .. } => takes.len(),
            other => panic!("expected Takes, got {other:?}"),
        }
    }
}
