//! Command/event API (ADR-0002, ADR-0008): the same Rust enums travel unserialized
//! in process and as JSON-RPC 2.0 over WebSocket. One writer per project.
use crate::dag::{compile, CompileEnv, ExecutionDag};
use crate::graph::{Edge, GraphNode, NodeGraph, ParamValue};
use crate::ids::*;
use crate::media::{BlobStore, MediaKind, MediaRef};
use crate::provider::RoutingPolicy;
use crate::registry::{NodeRegistry, Services};
use crate::run::{run, OutputCache};
use crate::time::{EditRate, Rational};
use crate::{err, Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub expect_revision: Option<Revision>,
    pub command: Command,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Command {
    /// Local clients import by path; remote clients upload chunks first.
    /// (Spike: bytes inline.)
    ImportMedia { name: String, kind: MediaKind, #[serde(skip)] bytes: Vec<u8> },
    CreateShot { shot: ShotId },
    AddNode { shot: ShotId, node: GraphNode },
    Connect { shot: ShotId, edge: Edge },
    SetParam { shot: ShotId, node: NodeId, name: String, value: ParamValue },
    /// Explicit re-roll: new seed, new key, new paid result (ADR-0006).
    Reroll { shot: ShotId, node: NodeId },
    PinPlugin { shot: ShotId, plugin: PluginId, package: BlobHash },
    Run { shot: ShotId, targets: Option<Vec<NodeId>> },
    SelectTake { shot: ShotId, take: TakeId },
    PlaceClip { shot: ShotId },
    StartPlayback { from: Rational },
    Undo,
    /// Query: compile without running (cost estimate, routing preview).
    Compile { shot: ShotId },
    SetPolicy { policy: RoutingPolicy },
    /// Spike-only: simulate an app restart (session cache gone, disk cache kept).
    DropSessionCache,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum NodeOutcome {
    Executed,
    CacheHit(&'static str),
    Failed(String),
    Skipped,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Changed { revision: Revision, what: String },
    CompileFailed { shot: ShotId, errors: Vec<String> },
    Compiled { shot: ShotId, nodes: Vec<(NodeId, Option<EndpointId>, String)>, est_cost_usd: f32 },
    RunStarted { run: RunId, shot: ShotId, est_cost_usd: f32 },
    JobSubmitted { node: NodeId, endpoint: EndpointId, job: JobId },
    NodeProgress { run: RunId, node: NodeId, progress: f32 },
    /// No pixels: an opaque stream handle (ADR-0011).
    Preview { node: NodeId, stream: FrameStreamId, pts: Rational },
    NodeFinished { run: RunId, node: NodeId, outcome: NodeOutcome },
    TakeCreated { shot: ShotId, take: TakeId, assets: Vec<AssetId> },
    RunFinished { run: RunId, yielded_take: bool },
    PlaybackStarted { stream: FrameStreamId },
}

pub trait EventSink: Send + Sync {
    fn emit(&self, e: Event);
}

// ---- project model (relational spine, ADR-0007; in memory here) ----

#[derive(Clone, Debug, Serialize)]
pub struct Asset {
    pub id: AssetId,
    pub name: String,
    pub media: MediaRef,
}

#[derive(Clone, Debug, Serialize)]
pub struct Take {
    pub id: TakeId,
    pub run: RunId,
    pub assets: Vec<AssetId>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Shot {
    pub graph: NodeGraph,
    pub takes: Vec<Take>,
    pub selected: Option<TakeId>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Clip {
    pub shot: ShotId,
    /// None: follows the Shot's selected Take.
    pub pinned_take: Option<TakeId>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Project {
    pub revision: Revision,
    pub assets: BTreeMap<AssetId, Asset>,
    pub shots: BTreeMap<ShotId, Shot>,
    pub edit_rate: EditRate,
    pub timeline: Vec<Clip>,
    pub policy: RoutingPolicy,
}

/// Commands whose work needs more than one engine (playback = media + render,
/// Export likewise). Core cannot call engines, so studio-app implements this.
pub trait SessionHost: Send + Sync {
    fn start_playback(&self, clips: Vec<MediaRef>, rate: EditRate, from: Rational) -> Result<FrameStreamId>;
}

pub struct Engine {
    pub project: Project,
    registry: Arc<NodeRegistry>,
    services: Arc<Services>,
    pub cache: OutputCache,
    events: Arc<dyn EventSink>,
    session: Arc<dyn SessionHost>,
    undo: Vec<BTreeMap<ShotId, NodeGraph>>,
    next_id: u64,
}

impl Engine {
    pub fn new(
        policy: RoutingPolicy,
        registry: Arc<NodeRegistry>,
        services: Arc<Services>,
        events: Arc<dyn EventSink>,
        session: Arc<dyn SessionHost>,
    ) -> Self {
        Engine {
            project: Project {
                revision: Revision(0),
                assets: BTreeMap::new(),
                shots: BTreeMap::new(),
                edit_rate: EditRate(Rational::new(24, 1)),
                timeline: vec![],
                policy,
            },
            registry,
            services,
            cache: OutputCache::default(),
            events,
            session,
            undo: vec![],
            next_id: 1,
        }
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn graph(&mut self, shot: &ShotId) -> Result<&mut NodeGraph> {
        let graphs: BTreeMap<_, _> =
            self.project.shots.iter().map(|(k, s)| (k.clone(), s.graph.clone())).collect();
        self.undo.push(graphs);
        self.project
            .shots
            .get_mut(shot)
            .map(|s| &mut s.graph)
            .ok_or_else(|| Error(format!("no shot {shot}")))
    }

    pub fn compile(&self, shot: &ShotId) -> Result<ExecutionDag, Vec<String>> {
        let s = self.project.shots.get(shot).ok_or(vec!["no shot".to_string()])?;
        let assets: BTreeMap<_, _> =
            self.project.assets.iter().map(|(k, a)| (*k, a.media.clone())).collect();
        let endpoints = self.services.providers.endpoints();
        compile(
            &s.graph,
            self.project.revision,
            &CompileEnv { registry: &self.registry, endpoints: &endpoints, policy: &self.project.policy, assets: &assets },
        )
    }

    /// The single writer: apply one command, bump the revision, emit events.
    pub fn apply(&mut self, req: Request) -> Result<Revision> {
        if let Some(r) = req.expect_revision {
            if r != self.project.revision {
                return err(format!("revision mismatch: expected {r:?}, at {:?}", self.project.revision));
            }
        }
        let what = format!("{:?}", req.command).chars().take(60).collect::<String>();
        match req.command {
            Command::ImportMedia { name, kind, bytes } => {
                let blob = self.services.blobs.put(bytes);
                let id = AssetId(self.id());
                let media = MediaRef { blob, kind, range: None };
                self.project.assets.insert(id, Asset { id, name, media });
            }
            Command::CreateShot { shot } => {
                let graph = NodeGraph::new(&shot.0);
                self.project.shots.insert(shot, Shot { graph, takes: vec![], selected: None });
            }
            Command::AddNode { shot, node } => self.graph(&shot)?.nodes.push(node),
            Command::Connect { shot, edge } => self.graph(&shot)?.edges.push(edge),
            Command::SetParam { shot, node, name, value } => {
                let g = self.graph(&shot)?;
                g.node_mut(&node).ok_or(Error("no node".into()))?.params.insert(name, value);
            }
            Command::Reroll { shot, node } => {
                let g = self.graph(&shot)?;
                g.node_mut(&node).ok_or(Error("no node".into()))?.seed += 1;
            }
            Command::PinPlugin { shot, plugin, package } => {
                self.graph(&shot)?.plugins.insert(plugin, package);
            }
            Command::Run { shot, targets } => {
                // Spike: runs inline on the writer. Real engine: run off-thread, and
                // the Take is applied back through the writer as its own change.
                let dag = match self.compile(&shot) {
                    Ok(d) => d,
                    Err(errors) => {
                        self.events.emit(Event::CompileFailed { shot, errors });
                        return Ok(self.project.revision);
                    }
                };
                let run_id = RunId(self.id());
                self.events.emit(Event::RunStarted { run: run_id, shot: shot.clone(), est_cost_usd: dag.est_cost_usd });
                let report = run(run_id, &dag, targets.as_deref(), &self.registry, &self.services, &self.cache, &*self.events);
                if let Some(outs) = &report.take_outputs {
                    let mut assets = vec![];
                    for (node, media) in outs {
                        // Output results become Assets by adding a manifest entry over the blob.
                        let id = AssetId(self.id());
                        self.project.assets.insert(id, Asset { id, name: format!("{shot}/{node}"), media: media.clone() });
                        assets.push(id);
                    }
                    let take = TakeId(self.id());
                    let s = self.project.shots.get_mut(&shot).unwrap();
                    s.takes.push(Take { id: take, run: run_id, assets: assets.clone() });
                    s.selected = Some(take);
                    self.events.emit(Event::TakeCreated { shot, take, assets });
                }
                self.events.emit(Event::RunFinished { run: run_id, yielded_take: report.take_outputs.is_some() });
            }
            Command::SelectTake { shot, take } => {
                self.project.shots.get_mut(&shot).ok_or(Error("no shot".into()))?.selected = Some(take);
            }
            Command::PlaceClip { shot } => self.project.timeline.push(Clip { shot, pinned_take: None }),
            Command::StartPlayback { from } => {
                let clips = self.resolve_timeline()?;
                let stream = self.session.start_playback(clips, self.project.edit_rate, from)?;
                self.events.emit(Event::PlaybackStarted { stream });
                return Ok(self.project.revision); // playback is not a project mutation
            }
            Command::Compile { shot } => {
                match self.compile(&shot) {
                    Ok(d) => self.events.emit(Event::Compiled {
                        shot,
                        nodes: d.nodes.iter().map(|n| (n.id.clone(), n.endpoint.as_ref().map(|e| e.id.clone()), n.key.short())).collect(),
                        est_cost_usd: d.est_cost_usd,
                    }),
                    Err(errors) => self.events.emit(Event::CompileFailed { shot, errors }),
                }
                return Ok(self.project.revision);
            }
            Command::SetPolicy { policy } => self.project.policy = policy,
            Command::DropSessionCache => {
                self.cache.drop_session();
                return Ok(self.project.revision);
            }
            Command::Undo => {
                let prev = self.undo.pop().ok_or(Error("nothing to undo".into()))?;
                for (k, g) in prev {
                    if let Some(s) = self.project.shots.get_mut(&k) {
                        s.graph = g;
                    }
                }
            }
        }
        self.project.revision = Revision(self.project.revision.0 + 1);
        self.events.emit(Event::Changed { revision: self.project.revision, what });
        Ok(self.project.revision)
    }

    /// Clips follow the selected Take unless pinned.
    fn resolve_timeline(&self) -> Result<Vec<MediaRef>> {
        let mut out = vec![];
        for c in &self.project.timeline {
            let s = &self.project.shots[&c.shot];
            let take_id = c.pinned_take.or(s.selected).ok_or(Error(format!("{} has no Take", c.shot)))?;
            let take = s.takes.iter().find(|t| t.id == take_id).unwrap();
            for a in &take.assets {
                let m = &self.project.assets[a].media;
                if m.kind == MediaKind::Video {
                    out.push(m.clone());
                }
            }
        }
        Ok(out)
    }
}

// ---- in-process transport: the same enums, unserialized, over channels ----

pub type Reply = Sender<Result<Revision>>;

pub struct EngineClient {
    tx: Sender<(Request, Reply)>,
}

impl EngineClient {
    pub fn call(&self, command: Command) -> Result<Revision> {
        let (rtx, rrx) = channel();
        self.tx.send((Request { expect_revision: None, command }, rtx)).unwrap();
        rrx.recv().unwrap()
    }
}

pub struct ChannelSink(pub Mutex<Sender<Event>>);
impl EventSink for ChannelSink {
    fn emit(&self, e: Event) {
        let _ = self.0.lock().unwrap().send(e);
    }
}

/// Spawns the project's single writer thread. Returns the client and the event stream.
pub fn spawn_engine(
    make: impl FnOnce(Arc<dyn EventSink>) -> Engine + Send + 'static,
) -> (EngineClient, Receiver<Event>, std::thread::JoinHandle<Engine>) {
    let (etx, erx) = channel();
    let (ctx, crx) = channel::<(Request, Reply)>();
    let h = std::thread::spawn(move || {
        let mut engine = make(Arc::new(ChannelSink(Mutex::new(etx))));
        while let Ok((req, reply)) = crx.recv() {
            let _ = reply.send(engine.apply(req));
        }
        engine
    });
    (EngineClient { tx: ctx }, erx, h)
}

/// Helper used by stores: hash a blob in.
pub fn ingest(blobs: &dyn BlobStore, bytes: Vec<u8>, kind: MediaKind) -> MediaRef {
    MediaRef { blob: blobs.put(bytes), kind, range: None }
}
