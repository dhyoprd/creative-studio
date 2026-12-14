//! Each open project's single writer (ADR-0008): one thread that owns the
//! project's bundle and state and applies its requests one at a time.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;

use crate::api::{Event, Mutation, Reply, Snapshot};
use crate::asset;
use crate::blobs::BlobStore;
use crate::bundle::Bundle;
use crate::cache::MemoryCache;
use crate::compile::compile;
use crate::edit::{Change, Edit, NewId};
use crate::error::Error;
use crate::events::EventBus;
use crate::export::{Export, ExportPlan, ExportRecord, ExportSettings};
use crate::media::MediaReader;
use crate::model::{ProjectId, Revision, State};
use crate::node_types::NodeRegistry;
use crate::providers::ProviderRegistry;
use crate::routing::RoutingPolicy;
use crate::run::TakeMedia;
use crate::storyboard::ShotId;
use crate::take::TakeId;

/// What a project's writer can be asked to do.
pub(crate) enum ProjectOp {
    Change(Change),
    /// Ingests the file at the path, then applies [`Change::ImportMedia`].
    /// The copy runs on the writer, so the project's other requests wait
    /// for it.
    ImportMedia(PathBuf),
    Undo,
    Redo,
    Snapshot,
    /// Compiles a Shot's Node Graph as of the current revision, against the
    /// registries current when the request was made.
    Compile {
        shot: ShotId,
        node_types: Arc<NodeRegistry>,
        providers: Arc<ProviderRegistry>,
    },
    /// Lists a Shot's Takes.
    ListTakes(ShotId),
    /// Lists the Export history.
    ListExports,
}

/// What a writer is asked: a client's request, or the engine's own.
enum Work {
    /// A client's request, answered with a [`Reply`].
    Client(ProjectOp),
    /// Keeps a Run's result as a Take: [`Change::AddTake`], or if the Shot
    /// already holds that result, [`Change::SelectTake`]. Unlike a client's
    /// change it is not recorded for undo, so undo keeps reverting the
    /// client's own edits.
    KeepTake {
        shot: ShotId,
        compiled_at: Revision,
        media: Vec<TakeMedia>,
    },
    /// Plans a client's Export of the Timeline as of the current revision.
    PlanExport(ExportSettings),
    /// Adds a finished Export to the history.
    RecordExport(ExportRecord),
}

/// What the writer hands back for one piece of [`Work`].
enum Done {
    Reply(Reply),
    /// The Take holding a Run's result.
    Take(TakeId),
    /// An Export, ready to render.
    Export(Box<Export>),
    Recorded,
}

struct Message {
    expect_revision: Option<Revision>,
    work: Work,
    reply: Sender<Result<Done, Error>>,
}

/// What a writer's inbox carries.
enum Inbox {
    Message(Message),
    /// Stop once every earlier message is applied.
    Close,
}

/// The engine's side of a running writer.
pub(crate) struct WriterHandle {
    name: String,
    sender: Sender<Inbox>,
    blobs: BlobStore,
    memory: Arc<MemoryCache>,
    thread: JoinHandle<()>,
}

/// A cheap, cloneable way to send requests to one writer.
#[derive(Clone)]
pub(crate) struct WriterClient {
    sender: Sender<Inbox>,
    blobs: BlobStore,
    memory: Arc<MemoryCache>,
}

impl WriterHandle {
    pub(crate) fn spawn(
        id: ProjectId,
        bundle: Bundle,
        state: State,
        revision: Revision,
        events: EventBus,
        media: Arc<dyn MediaReader>,
    ) -> std::io::Result<WriterHandle> {
        let name = state.project.name.clone();
        let blobs = bundle.blobs().clone();
        let (sender, inbox) = mpsc::channel();
        let writer = Writer {
            id,
            bundle,
            state,
            revision,
            history: History::default(),
            events,
            media,
        };
        let thread = std::thread::Builder::new()
            .name(format!("studio-writer-{id}"))
            .spawn(move || writer.run(inbox))?;
        Ok(WriterHandle {
            name,
            sender,
            blobs,
            memory: Arc::default(),
            thread,
        })
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn client(&self) -> WriterClient {
        WriterClient {
            sender: self.sender.clone(),
            blobs: self.blobs.clone(),
            memory: self.memory.clone(),
        }
    }

    /// Applies every request already sent, then stops the writer and closes
    /// the bundle. Returns once the bundle is closed on disk. Clients still
    /// held, such as a Run's, have their later requests refused.
    pub(crate) fn close(self) {
        // A writer that stopped already has dropped its inbox.
        let _ = self.sender.send(Inbox::Close);
        // A writer that panicked has already dropped its bundle; there is
        // nothing more to close.
        let _ = self.thread.join();
    }
}

impl WriterClient {
    pub(crate) fn request(
        &self,
        expect_revision: Option<Revision>,
        op: ProjectOp,
    ) -> Result<Reply, Error> {
        match self.send(expect_revision, Work::Client(op))? {
            Done::Reply(reply) => Ok(reply),
            _ => Err(unexpected()),
        }
    }

    /// Plans an Export as `settings` say and gives it its id.
    pub(crate) fn plan_export(
        &self,
        expect_revision: Option<Revision>,
        settings: ExportSettings,
    ) -> Result<Export, Error> {
        match self.send(expect_revision, Work::PlanExport(settings))? {
            Done::Export(export) => Ok(*export),
            _ => Err(unexpected()),
        }
    }

    /// Adds a finished Export to the project's history.
    pub(crate) fn record_export(&self, record: ExportRecord) -> Result<(), Error> {
        match self.send(None, Work::RecordExport(record))? {
            Done::Recorded => Ok(()),
            _ => Err(unexpected()),
        }
    }

    /// Keeps a Run's result as the selected Take of `shot`: the Take that
    /// already holds it, or a new one with an Asset for each of its media.
    pub(crate) fn keep_take(
        &self,
        shot: ShotId,
        compiled_at: Revision,
        media: Vec<TakeMedia>,
    ) -> Result<TakeId, Error> {
        let work = Work::KeepTake {
            shot,
            compiled_at,
            media,
        };
        match self.send(None, work)? {
            Done::Take(take) => Ok(take),
            _ => Err(unexpected()),
        }
    }

    /// The project's blobs, which Runs ingest Job outputs into.
    pub(crate) fn blobs(&self) -> &BlobStore {
        &self.blobs
    }

    /// The open project's memory cache tier, which its Runs share.
    pub(crate) fn memory(&self) -> &Arc<MemoryCache> {
        &self.memory
    }

    fn send(&self, expect_revision: Option<Revision>, work: Work) -> Result<Done, Error> {
        let (reply, response) = mpsc::channel();
        let gone = || Error::Internal {
            message: "the project's writer stopped".to_owned(),
        };
        self.sender
            .send(Inbox::Message(Message {
                expect_revision,
                work,
                reply,
            }))
            .map_err(|_| gone())?;
        response.recv().map_err(|_| gone())?
    }
}

struct Writer {
    id: ProjectId,
    bundle: Bundle,
    state: State,
    revision: Revision,
    history: History,
    events: EventBus,
    media: Arc<dyn MediaReader>,
}

impl Writer {
    /// Applies requests until told to stop, or until every client is gone.
    fn run(mut self, inbox: Receiver<Inbox>) {
        for inbox in inbox {
            let Inbox::Message(message) = inbox else {
                return;
            };
            let result = self.handle(message.expect_revision, message.work);
            // The requester may have given up waiting; the work is done either way.
            let _ = message.reply.send(result);
        }
    }

    fn handle(&mut self, expect_revision: Option<Revision>, work: Work) -> Result<Done, Error> {
        if let Some(expected) = expect_revision
            && expected != self.revision
        {
            return Err(Error::StaleRevision {
                expected,
                current: self.revision,
            });
        }
        match work {
            Work::Client(op) => self.reply(op).map(Done::Reply),
            Work::KeepTake {
                shot,
                compiled_at,
                media,
            } => self.keep_take(shot, compiled_at, media).map(Done::Take),
            Work::PlanExport(settings) => {
                self.plan_export(settings).map(Box::new).map(Done::Export)
            }
            Work::RecordExport(record) => {
                self.bundle.record_export(&record)?;
                Ok(Done::Recorded)
            }
        }
    }

    fn plan_export(&mut self, settings: ExportSettings) -> Result<Export, Error> {
        outside_the_bundle(&settings.path, self.bundle.path())?;
        let plan = ExportPlan::new(&self.state.project, self.bundle.blobs(), settings.clone())?;
        let record = ExportRecord {
            export: self.bundle.allocate_export()?,
            revision: self.revision,
            settings,
        };
        Ok(Export {
            project: self.id,
            record,
            plan,
        })
    }

    /// The Take of `shot` holding `media`, made the selected one: an existing
    /// Take if one holds it already, else a new one.
    fn keep_take(
        &mut self,
        shot: ShotId,
        compiled_at: Revision,
        media: Vec<TakeMedia>,
    ) -> Result<TakeId, Error> {
        let project = &self.state.project;
        let target = project
            .storyboard
            .shot(shot)
            .ok_or(Error::ShotNotFound { shot })?;
        if let Some(take) = target.take_holding(&media, &project.assets) {
            if target.selected_take != Some(take) {
                self.apply(Change::SelectTake { shot, take })?;
            }
            return Ok(take);
        }
        let added = self.apply(Change::AddTake {
            shot,
            compiled_at,
            media,
        })?;
        match added {
            (_, Some(NewId::Take(take))) => Ok(take),
            _ => Err(Error::Internal {
                message: "adding a Take handed out no Take id".to_owned(),
            }),
        }
    }

    fn reply(&mut self, op: ProjectOp) -> Result<Reply, Error> {
        match op {
            ProjectOp::Snapshot => Ok(Reply::Snapshot {
                snapshot: Snapshot {
                    revision: self.revision,
                    project: self.state.project.clone(),
                },
            }),
            ProjectOp::Compile {
                shot,
                node_types,
                providers,
            } => Ok(Reply::Compiled {
                dag: compile(
                    &self.state.project,
                    shot,
                    self.revision,
                    &node_types,
                    providers.endpoints(),
                    &RoutingPolicy::default(),
                )?,
            }),
            ProjectOp::Change(change) => self.change(change),
            ProjectOp::ImportMedia(path) => {
                let ingested = asset::ingest(self.bundle.blobs(), &*self.media, &path)?;
                self.change(Change::ImportMedia(ingested))
            }
            ProjectOp::Undo => self.step(Direction::Undo),
            ProjectOp::Redo => self.step(Direction::Redo),
            ProjectOp::ListExports => Ok(Reply::Exports {
                exports: self.bundle.exports()?,
            }),
            ProjectOp::ListTakes(shot) => {
                let shot = self
                    .state
                    .project
                    .storyboard
                    .shot(shot)
                    .ok_or(Error::ShotNotFound { shot })?;
                Ok(Reply::Takes {
                    takes: shot.takes.clone(),
                    selected: shot.selected_take,
                })
            }
        }
    }

    /// Applies a client's change and records its inverse for undo.
    fn change(&mut self, change: Change) -> Result<Reply, Error> {
        let (inverse, new_id) = self.apply(change)?;
        self.history.record(inverse);
        let revision = self.revision;
        Ok(match new_id {
            None => Reply::Applied { revision },
            Some(NewId::Scene(scene)) => Reply::SceneCreated { revision, scene },
            Some(NewId::Shot(shot)) => Reply::ShotCreated { revision, shot },
            Some(NewId::Node(node)) => Reply::NodeAdded { revision, node },
            Some(NewId::Asset(asset)) => Reply::AssetImported { revision, asset },
            Some(NewId::Track(track)) => Reply::TrackAdded { revision, track },
            Some(NewId::Clip(clip)) => Reply::ClipPlaced { revision, clip },
            Some(NewId::Take(_)) => Reply::Applied { revision },
        })
    }

    /// Applies `change`, returning the edit that reverts it and any id it
    /// handed out.
    fn apply(&mut self, change: Change) -> Result<(Edit, Option<NewId>), Error> {
        let what = change.mutation();
        let mut next = self.state.clone();
        let (edit, new_id) = change.into_edit(&mut next)?;
        Ok((self.commit(next, edit, what)?, new_id))
    }

    /// Undoes or redoes one mutation, moving it to the opposite stack. If it
    /// fails, the mutation stays where it was.
    fn step(&mut self, direction: Direction) -> Result<Reply, Error> {
        let edit = self.history.peek(direction)?.clone();
        let inverse = self.commit(self.state.clone(), edit, direction.mutation())?;
        self.history.pop(direction);
        self.history.push(direction.opposite(), inverse);
        Ok(Reply::Applied {
            revision: self.revision,
        })
    }

    /// Applies `edit` to `next`, persists `next` at the next revision, makes
    /// it the current state and announces it, returning the edit that
    /// reverts it. On error the current state and revision are unchanged.
    fn commit(&mut self, mut next: State, edit: Edit, what: Mutation) -> Result<Edit, Error> {
        let inverse = edit.apply(&mut next.project)?;
        let revision = self.revision.next();
        self.bundle.save(&next, revision)?;
        let selected_before = selected_takes(&self.state);
        self.state = next;
        self.revision = revision;
        self.events.publish(&Event::Changed {
            project: self.id,
            revision,
            what,
        });
        for (shot, take) in selected_takes(&self.state) {
            if selected_before.get(&shot).copied().flatten() != take {
                self.events.publish(&Event::TakeSelected {
                    project: self.id,
                    shot,
                    take,
                });
            }
        }
        Ok(inverse)
    }
}

/// The writer answered one kind of work with the result of another.
fn unexpected() -> Error {
    Error::Internal {
        message: "the writer replied with something else".to_owned(),
    }
}

/// Refuses an Export to a path that names no file, or one in the bundle: a
/// deliverable lives outside the project, and must never overwrite it. A path
/// whose folder doesn't exist is left for the Export to fail on.
fn outside_the_bundle(path: &Path, bundle: &Path) -> Result<(), Error> {
    let refuse = |why: &str| {
        Err(Error::InvalidArgument {
            reason: format!("cannot Export to {}: {why}", path.display()),
        })
    };
    if path.file_name().is_none() || path.is_dir() {
        return refuse("it doesn't name a file");
    }
    if path.to_str().is_none() {
        return refuse("its path isn't valid UTF-8");
    }
    let folder = match path.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    };
    let bundle = std::fs::canonicalize(bundle).map_err(Error::storage)?;
    let inside = |path: &Path| {
        std::fs::canonicalize(path).is_ok_and(|resolved| resolved.starts_with(&bundle))
    };
    if inside(folder) || inside(path) {
        return refuse("it is inside the project");
    }
    Ok(())
}

/// Each Shot's selected Take.
fn selected_takes(state: &State) -> BTreeMap<ShotId, Option<TakeId>> {
    state
        .project
        .storyboard
        .shots()
        .map(|shot| (shot.id, shot.selected_take))
        .collect()
}

/// The session's undo and redo stacks. Undo history lasts only as long as
/// the project stays open (ADR-0008).
#[derive(Default)]
struct History {
    undo: Vec<Edit>,
    redo: Vec<Edit>,
}

impl History {
    /// Records a new mutation's inverse. A new mutation abandons anything undone.
    fn record(&mut self, inverse: Edit) {
        self.undo.push(inverse);
        self.redo.clear();
    }

    fn stack(&mut self, direction: Direction) -> &mut Vec<Edit> {
        match direction {
            Direction::Undo => &mut self.undo,
            Direction::Redo => &mut self.redo,
        }
    }

    /// The edit an undo or redo would apply next.
    fn peek(&mut self, direction: Direction) -> Result<&Edit, Error> {
        self.stack(direction).last().ok_or(match direction {
            Direction::Undo => Error::NothingToUndo,
            Direction::Redo => Error::NothingToRedo,
        })
    }

    /// Drops the edit [`History::peek`] returned, once it has been applied.
    fn pop(&mut self, direction: Direction) {
        self.stack(direction).pop();
    }

    fn push(&mut self, direction: Direction, edit: Edit) {
        self.stack(direction).push(edit);
    }
}

#[derive(Clone, Copy)]
enum Direction {
    Undo,
    Redo,
}

impl Direction {
    fn opposite(self) -> Direction {
        match self {
            Direction::Undo => Direction::Redo,
            Direction::Redo => Direction::Undo,
        }
    }

    fn mutation(self) -> Mutation {
        match self {
            Direction::Undo => Mutation::Undo,
            Direction::Redo => Mutation::Redo,
        }
    }
}
