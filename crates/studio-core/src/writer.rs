//! Each open project's single writer (ADR-0008): one thread that owns the
//! project's bundle and state and applies its requests one at a time.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;

use crate::api::{Event, Mutation, Reply, Snapshot};
use crate::asset;
use crate::bundle::Bundle;
use crate::compile::compile;
use crate::edit::{Change, Edit, NewId};
use crate::error::Error;
use crate::events::EventBus;
use crate::media::MediaReader;
use crate::model::{ProjectId, Revision, State};
use crate::node_types::NodeRegistry;
use crate::providers::ProviderRegistry;
use crate::routing::RoutingPolicy;
use crate::storyboard::ShotId;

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
}

struct Message {
    expect_revision: Option<Revision>,
    op: ProjectOp,
    reply: Sender<Result<Reply, Error>>,
}

/// The engine's side of a running writer.
pub(crate) struct WriterHandle {
    name: String,
    sender: Sender<Message>,
    thread: JoinHandle<()>,
}

/// A cheap, cloneable way to send requests to one writer.
#[derive(Clone)]
pub(crate) struct WriterClient {
    sender: Sender<Message>,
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
            thread,
        })
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn client(&self) -> WriterClient {
        WriterClient {
            sender: self.sender.clone(),
        }
    }

    /// Applies every request already sent, then stops the writer and closes
    /// the bundle. Returns once the bundle is closed on disk.
    pub(crate) fn close(self) {
        drop(self.sender);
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
        let (reply, response) = mpsc::channel();
        let gone = || Error::Internal {
            message: "the project's writer stopped".to_owned(),
        };
        self.sender
            .send(Message {
                expect_revision,
                op,
                reply,
            })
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
    fn run(mut self, inbox: Receiver<Message>) {
        for message in inbox {
            let result = self.handle(message.expect_revision, message.op);
            // The requester may have given up waiting; the work is done either way.
            let _ = message.reply.send(result);
        }
    }

    fn handle(&mut self, expect_revision: Option<Revision>, op: ProjectOp) -> Result<Reply, Error> {
        if let Some(expected) = expect_revision
            && expected != self.revision
        {
            return Err(Error::StaleRevision {
                expected,
                current: self.revision,
            });
        }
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
        }
    }

    /// Applies a client's change and records its inverse for undo.
    fn change(&mut self, change: Change) -> Result<Reply, Error> {
        let what = change.mutation();
        let mut next = self.state.clone();
        let (edit, new_id) = change.into_edit(&mut next)?;
        let inverse = self.commit(next, edit, what)?;
        self.history.record(inverse);
        let revision = self.revision;
        Ok(match new_id {
            None => Reply::Applied { revision },
            Some(NewId::Scene(scene)) => Reply::SceneCreated { revision, scene },
            Some(NewId::Shot(shot)) => Reply::ShotCreated { revision, shot },
            Some(NewId::Node(node)) => Reply::NodeAdded { revision, node },
            Some(NewId::Asset(asset)) => Reply::AssetImported { revision, asset },
        })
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
        self.state = next;
        self.revision = revision;
        self.events.publish(&Event::Changed {
            project: self.id,
            revision,
            what,
        });
        Ok(inverse)
    }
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
