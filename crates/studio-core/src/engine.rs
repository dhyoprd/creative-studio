//! The studio engine's in-process entry to the Command/Event API (ADR-0002).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::api::{Command, Event, OpenProject, Reply, Request};
use crate::bundle::Bundle;
use crate::error::Error;
use crate::events::EventBus;
use crate::model::{Project, ProjectId, Revision};
use crate::services::Services;
use crate::writer::{ProjectOp, WriterHandle};

/// The studio engine: the open projects of one session and their writers.
/// The in-process client of the Command/Event API; clones share one engine.
#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

struct Inner {
    services: Services,
    events: EventBus,
    projects: Mutex<BTreeMap<ProjectId, OpenBundle>>,
    next_project: AtomicU64,
}

struct OpenBundle {
    bundle: std::path::PathBuf,
    /// The bundle's canonical path, which identifies it however it was named.
    identity: std::path::PathBuf,
    writer: WriterHandle,
}

impl Engine {
    pub fn new(services: Services) -> Engine {
        Engine {
            inner: Arc::new(Inner {
                services,
                events: EventBus::default(),
                projects: Mutex::new(BTreeMap::new()),
                next_project: AtomicU64::new(1),
            }),
        }
    }

    pub fn services(&self) -> &Services {
        &self.inner.services
    }

    /// Every event from now on, for every project, in the order each
    /// project's writer applied them. A reply is sent only after its events.
    pub fn subscribe(&self) -> Receiver<Event> {
        self.inner.events.subscribe()
    }

    /// Applies one request and returns its reply.
    pub fn request(&self, request: Request) -> Result<Reply, Error> {
        let Request {
            expect_revision,
            command,
        } = request;
        let op = match command {
            Command::SetScript { project, script } => (project, ProjectOp::SetScript(script)),
            Command::Undo { project } => (project, ProjectOp::Undo),
            Command::Redo { project } => (project, ProjectOp::Redo),
            Command::Snapshot { project } => (project, ProjectOp::Snapshot),
            session => {
                if expect_revision.is_some() {
                    return Err(Error::InvalidRequest {
                        reason: "session commands bump no revision, so they can't expect one"
                            .to_owned(),
                    });
                }
                return self.inner.session(session);
            }
        };
        let (project, op) = op;
        let writer = self
            .inner
            .projects()
            .get(&project)
            .map(|open| open.writer.client())
            .ok_or(Error::ProjectNotOpen { project })?;
        writer.request(expect_revision, op)
    }

    /// Closes every open project, applying the requests already sent to each.
    pub fn shutdown(&self) {
        self.inner.close_all();
    }
}

impl Inner {
    fn projects(&self) -> MutexGuard<'_, BTreeMap<ProjectId, OpenBundle>> {
        // Every update to the map is a single insert or remove, so a panic
        // elsewhere can't leave it half-changed.
        self.projects.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn session(&self, command: Command) -> Result<Reply, Error> {
        match command {
            Command::CreateProject {
                path,
                name,
                script,
                edit_rate,
                primary_format,
            } => {
                let project = Project {
                    name,
                    script,
                    edit_rate,
                    primary_format,
                };
                let bundle = Bundle::create(&path, &project)?;
                let mut projects = self.projects();
                Ok(self.register(&mut projects, bundle, project, Revision::INITIAL))
            }
            Command::OpenProject { path } => {
                let identity = identity(&path)?;
                // Held across the open so two requests can't open one bundle twice.
                let mut projects = self.projects();
                if let Some((id, _)) = projects.iter().find(|(_, open)| open.identity == identity) {
                    return Err(Error::ProjectAlreadyOpen { path, project: *id });
                }
                let (bundle, project, revision) = Bundle::open(&path)?;
                Ok(self.register(&mut projects, bundle, project, revision))
            }
            Command::CloseProject { project } => {
                let open = self
                    .projects()
                    .remove(&project)
                    .ok_or(Error::ProjectNotOpen { project })?;
                open.writer.close();
                Ok(Reply::Closed { project })
            }
            Command::ListOpenProjects => Ok(Reply::OpenProjects {
                projects: self
                    .projects()
                    .iter()
                    .map(|(id, open)| OpenProject {
                        project: *id,
                        name: open.writer.name().to_owned(),
                        bundle: open.bundle.clone(),
                    })
                    .collect(),
            }),
            project_command => Err(Error::Internal {
                message: format!("{project_command:?} is not a session command"),
            }),
        }
    }

    fn register(
        &self,
        projects: &mut BTreeMap<ProjectId, OpenBundle>,
        bundle: Bundle,
        project: Project,
        revision: Revision,
    ) -> Reply {
        let id = ProjectId(self.next_project.fetch_add(1, Ordering::Relaxed));
        let path = bundle.path().to_owned();
        let identity = identity(&path).unwrap_or_else(|_| path.clone());
        let writer = WriterHandle::spawn(id, bundle, project, revision, self.events.clone());
        projects.insert(
            id,
            OpenBundle {
                bundle: path.clone(),
                identity,
                writer,
            },
        );
        Reply::Opened {
            project: id,
            bundle: path,
            revision,
        }
    }

    fn close_all(&self) {
        let open = std::mem::take(&mut *self.projects());
        for open in open.into_values() {
            open.writer.close();
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.close_all();
    }
}

/// The canonical form of a bundle path, or why it can't be a bundle.
fn identity(path: &Path) -> Result<std::path::PathBuf, Error> {
    std::fs::canonicalize(path).map_err(|error| Error::NotAProject {
        path: path.to_owned(),
        reason: error.to_string(),
    })
}
