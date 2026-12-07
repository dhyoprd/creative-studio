//! Each open project's single writer (ADR-0008): one thread that owns the
//! project's bundle and state and applies its requests one at a time.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;

use crate::api::{Event, Mutation, Reply, Snapshot};
use crate::bundle::Bundle;
use crate::error::Error;
use crate::events::EventBus;
use crate::model::{Project, ProjectId, Revision};

/// What a project's writer can be asked to do.
pub(crate) enum ProjectOp {
    SetScript(String),
    Undo,
    Redo,
    Snapshot,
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
        project: Project,
        revision: Revision,
        events: EventBus,
    ) -> std::io::Result<WriterHandle> {
        let name = project.name.clone();
        let (sender, inbox) = mpsc::channel();
        let writer = Writer {
            id,
            bundle,
            project,
            revision,
            history: History::default(),
            events,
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
    project: Project,
    revision: Revision,
    history: History,
    events: EventBus,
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
                    project: self.project.clone(),
                },
            }),
            ProjectOp::SetScript(script) => {
                let inverse = self
                    .commit(Edit::SetScript(script), Mutation::SetScript)
                    .map_err(|(error, _)| error)?;
                self.history.record(inverse);
                Ok(self.applied())
            }
            ProjectOp::Undo => self.step(Direction::Undo),
            ProjectOp::Redo => self.step(Direction::Redo),
        }
    }

    /// Undoes or redoes one mutation, moving it to the opposite stack.
    fn step(&mut self, direction: Direction) -> Result<Reply, Error> {
        let edit = self.history.pop(direction)?;
        match self.commit(edit, direction.mutation()) {
            Ok(inverse) => self.history.push(direction.opposite(), inverse),
            Err((error, edit)) => {
                self.history.push(direction, edit);
                return Err(error);
            }
        }
        Ok(self.applied())
    }

    fn applied(&self) -> Reply {
        Reply::Applied {
            revision: self.revision,
        }
    }

    /// Applies `edit`, persists it at the next revision and announces it,
    /// returning the edit that reverts it. If persisting fails, the state is
    /// left as it was and the error comes back with `edit` itself.
    fn commit(&mut self, edit: Edit, what: Mutation) -> Result<Edit, (Error, Edit)> {
        let inverse = edit.apply(&mut self.project);
        let next = self.revision.next();
        if let Err(error) = self.bundle.save(&self.project, next) {
            let edit = inverse.apply(&mut self.project);
            return Err((error, edit));
        }
        self.revision = next;
        self.events.publish(&Event::Changed {
            project: self.id,
            revision: next,
            what,
        });
        Ok(inverse)
    }
}

/// A reversible change to a project. Applying one returns the edit that
/// reverts it, which is how undo and redo work for every mutation alike.
enum Edit {
    SetScript(String),
}

impl Edit {
    fn apply(self, project: &mut Project) -> Edit {
        match self {
            Edit::SetScript(script) => {
                Edit::SetScript(std::mem::replace(&mut project.script, script))
            }
        }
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

    fn pop(&mut self, direction: Direction) -> Result<Edit, Error> {
        self.stack(direction).pop().ok_or(match direction {
            Direction::Undo => Error::NothingToUndo,
            Direction::Redo => Error::NothingToRedo,
        })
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
