//! Listing, downloading, verifying and deleting the weights of local Models
//! (ADR-0023). They are per user, so no project is involved, and how each
//! Model stands is published to the engine-level subscribers as it changes.

use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::panic::AssertUnwindSafe;
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::api::EngineEvent;
use crate::error::Error;
use crate::events::EventBus;
use crate::jobs::CancelSignal;
use crate::providers::EndpointId;
use crate::services::Services;
use crate::weights::EndpointWeights;
use crate::weights::{
    ModelState, ModelStatus, WeightError, WeightFailure, WeightManifest, WeightProgress,
    WeightStore, WeightWatch,
};

/// How often progress is published at most.
const PROGRESS_EVERY: Duration = Duration::from_millis(200);

/// The local Models of this engine. Its downloads and verifications each run
/// on a thread of their own, and stop when it is dropped.
pub(crate) struct Models {
    desk: Arc<Desk>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

/// Publishes how Models stand after a Job downloaded weights itself. How far
/// it is meanwhile is the Job's progress.
#[derive(Clone)]
pub(crate) struct WeightNews(Arc<Desk>);

impl WeightNews {
    /// For Jobs outside any engine, whose Models nobody watches.
    pub(crate) fn to_nobody(services: &Services) -> WeightNews {
        Models::new(services.weights.clone(), EventBus::default()).news()
    }

    /// A Job stopped downloading the weights of `endpoint`, with or without
    /// having them all.
    pub(crate) fn download_over(&self, endpoint: &EndpointId) {
        let mut manifests = self.0.store.manifests().iter();
        if let Some(manifest) = manifests.find(|m| m.endpoint == *endpoint) {
            let _publishing = self.0.publishing();
            self.0.publish_sharers(manifest);
        }
    }
}

/// What the threads share.
struct Desk {
    store: Arc<dyn WeightStore>,
    events: EventBus<EngineEvent>,
    ledger: Mutex<Ledger>,
    /// Held over a change and its event, so the last event a subscriber sees
    /// is how the Model stands.
    publishing: Mutex<()>,
}

#[derive(Default)]
struct Ledger {
    /// What this engine is doing, by Endpoint: one thing at a time each.
    work: BTreeMap<EndpointId, Work>,
    failures: BTreeMap<EndpointId, WeightFailure>,
}

#[derive(Clone)]
struct Work {
    task: Task,
    progress: WeightProgress,
    cancel: CancelSignal,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Task {
    Download,
    Verify,
}

impl Models {
    pub(crate) fn new(store: Arc<dyn WeightStore>, events: EventBus<EngineEvent>) -> Models {
        Models {
            desk: Arc::new(Desk {
                store,
                events,
                ledger: Mutex::default(),
                publishing: Mutex::new(()),
            }),
            threads: Mutex::default(),
        }
    }

    /// Every local Model in the catalog.
    pub(crate) fn list(&self) -> Vec<ModelStatus> {
        let manifests = self.desk.store.manifests().iter();
        manifests
            .map(|manifest| self.desk.status(manifest))
            .collect()
    }

    /// Starts downloading the weights of `endpoint`, or carries on. Whatever
    /// can be refused at once is; a later failure is in the Model's status.
    pub(crate) fn download(
        &self,
        endpoint: &EndpointId,
        accept_licences: bool,
    ) -> Result<ModelStatus, Error> {
        let manifest = self.manifest(endpoint)?;
        if accept_licences {
            let accepted = self.desk.store.accept_licences(manifest);
            accepted.map_err(|error| refused(endpoint, error))?;
        }
        self.start(manifest, Task::Download)?;
        Ok(self.desk.status(manifest))
    }

    /// Whether the weights of each local Endpoint are there. It is quick.
    pub(crate) fn presence(&self) -> Vec<EndpointWeights> {
        let store = &self.desk.store;
        let manifests = store.manifests().iter();
        manifests
            .map(|manifest| EndpointWeights {
                endpoint: manifest.endpoint.clone(),
                size: manifest.size(),
                downloaded: store.is_downloaded(manifest),
            })
            .collect()
    }

    /// Remembers that the user agrees to Jobs downloading `manifest`, and
    /// accepts its licences.
    pub(crate) fn agree_to(&self, manifest: &WeightManifest) -> Result<(), Error> {
        let store = &self.desk.store;
        store
            .agree_to_download(manifest)
            .and_then(|()| store.accept_licences(manifest))
            .map_err(|error| refused(&manifest.endpoint, error))
    }

    /// Where to say that a Job's own download is over.
    pub(crate) fn news(&self) -> WeightNews {
        WeightNews(self.desk.clone())
    }

    /// Asks this engine's download of `endpoint` to stop.
    pub(crate) fn cancel_download(&self, endpoint: &EndpointId) -> Result<(), Error> {
        self.manifest(endpoint)?;
        match self.desk.ledger().work.get(endpoint) {
            Some(work) if work.task == Task::Download => {
                work.cancel.cancel();
                Ok(())
            }
            _ => Err(Error::ModelDownloadNotRunning {
                endpoint: endpoint.clone(),
            }),
        }
    }

    /// Starts comparing the files of `endpoint` with their hashes. What comes
    /// of it is in the Model's status.
    pub(crate) fn verify(&self, endpoint: &EndpointId) -> Result<ModelStatus, Error> {
        let manifest = self.manifest(endpoint)?;
        self.start(manifest, Task::Verify)?;
        Ok(self.desk.status(manifest))
    }

    /// Deletes the weights of `endpoint`.
    pub(crate) fn delete(&self, endpoint: &EndpointId) -> Result<ModelStatus, Error> {
        let manifest = self.manifest(endpoint)?;
        let desk = &self.desk;
        let _publishing = desk.publishing();
        if desk.ledger().work.contains_key(endpoint) {
            return Err(refused(endpoint, WeightError::Busy));
        }
        let deleted = desk.store.delete(manifest);
        deleted.map_err(|error| refused(endpoint, error))?;
        desk.ledger().failures.remove(endpoint);
        desk.publish_sharers(manifest);
        Ok(desk.status(manifest))
    }

    /// Stops everything under way, keeping what the downloads have, and
    /// returns once it has stopped.
    pub(crate) fn stop(&self) {
        self.cancel_all();
        let threads = std::mem::take(&mut *lock(&self.threads));
        for thread in threads {
            // Its panics are caught.
            let _ = thread.join();
        }
    }

    fn cancel_all(&self) {
        for work in self.desk.ledger().work.values() {
            work.cancel.cancel();
        }
    }

    /// Does `task` for `manifest` on a thread of its own. Returns once it is
    /// under way, or why it can't be. Asked again for what it is already
    /// doing, a download just goes on.
    fn start(&self, manifest: &WeightManifest, task: Task) -> Result<(), Error> {
        let endpoint = &manifest.endpoint;
        let work = Work {
            task,
            progress: WeightProgress {
                done: 0,
                total: manifest.size(),
            },
            cancel: CancelSignal::default(),
        };
        {
            let mut ledger = self.desk.ledger();
            match ledger.work.get(endpoint) {
                Some(running) if running.task == task && task == Task::Download => return Ok(()),
                Some(_) => return Err(refused(endpoint, WeightError::Busy)),
                None => ledger.work.insert(endpoint.clone(), work.clone()),
            };
        }
        let (began, beginning) = mpsc::sync_channel(1);
        let desk = self.desk.clone();
        let subject = manifest.clone();
        let spawned = std::thread::Builder::new()
            .name("studio-weights".into())
            .spawn(move || desk.carry_out(&subject, task, &work.cancel, &began));
        match spawned {
            Ok(thread) => {
                let mut threads = lock(&self.threads);
                threads.retain(|thread| !thread.is_finished());
                threads.push(thread);
            }
            Err(error) => {
                self.desk.ledger().work.remove(endpoint);
                return Err(Error::Internal {
                    message: format!("cannot start a thread for the weights: {error}"),
                });
            }
        }
        match beginning.recv() {
            Ok(begun) => begun.map_err(|error| refused(endpoint, error)),
            Err(_) => Err(Error::Internal {
                message: "the work on the weights stopped without a result".to_owned(),
            }),
        }
    }

    fn manifest(&self, endpoint: &EndpointId) -> Result<&WeightManifest, Error> {
        let mut manifests = self.desk.store.manifests().iter();
        manifests
            .find(|manifest| manifest.endpoint == *endpoint)
            .ok_or_else(|| Error::ModelNotFound {
                endpoint: endpoint.clone(),
            })
    }
}

impl Drop for Models {
    fn drop(&mut self) {
        self.cancel_all();
    }
}

impl Desk {
    /// Does `task` to its end, publishing as it goes, and tells `began` once
    /// it is under way or can't be.
    fn carry_out(
        &self,
        manifest: &WeightManifest,
        task: Task,
        cancel: &CancelSignal,
        began: &SyncSender<Result<(), WeightError>>,
    ) {
        let mut published: Option<Instant> = None;
        let mut watch = |progress: WeightProgress| {
            if let Some(work) = self.ledger().work.get_mut(&manifest.endpoint) {
                work.progress = progress;
            }
            if published.is_none() {
                self.ledger().failures.remove(&manifest.endpoint);
            }
            if published.is_none_or(|at| at.elapsed() >= PROGRESS_EVERY) {
                let first = published.replace(Instant::now()).is_none();
                {
                    let _publishing = self.publishing();
                    self.publish(manifest);
                }
                if first {
                    let _ = began.send(Ok(()));
                }
            }
            if cancel.is_cancelled() {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        };
        let watch: &mut WeightWatch<'_> = &mut watch;
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| match task {
            Task::Download => self.store.download(manifest, watch),
            Task::Verify => self.store.verify(manifest, watch),
        }))
        .unwrap_or_else(|_| {
            Err(WeightError::Failed(WeightFailure::Store {
                reason: "the work on it stopped unexpectedly".to_owned(),
            }))
        });

        let _publishing = self.publishing();
        self.ledger().work.remove(&manifest.endpoint);
        if published.is_none() {
            // It was refused, or there was nothing to do.
            let _ = began.send(outcome);
            return;
        }
        let failure = match outcome {
            Ok(()) | Err(WeightError::Cancelled) => None,
            Err(WeightError::Failed(failure)) => Some(failure),
            Err(other) => Some(WeightFailure::Store {
                reason: other.to_string(),
            }),
        };
        if let Some(failure) = failure {
            let mut ledger = self.ledger();
            ledger.failures.insert(manifest.endpoint.clone(), failure);
        }
        self.publish_sharers(manifest);
    }

    /// Publishes how `manifest`, and every Model that shares a file with it,
    /// stands now. The caller holds `publishing`.
    fn publish_sharers(&self, manifest: &WeightManifest) {
        for other in self.store.manifests() {
            if other.shares_a_file_with(manifest) {
                self.publish(other);
            }
        }
    }

    fn publish(&self, manifest: &WeightManifest) {
        self.events.publish(&EngineEvent::ModelUpdated {
            status: self.status(manifest),
        });
    }

    fn status(&self, manifest: &WeightManifest) -> ModelStatus {
        let mut status = self.store.status(manifest);
        let ledger = self.ledger();
        if let Some(Work { task, progress, .. }) = ledger.work.get(&manifest.endpoint) {
            let WeightProgress { done, total } = *progress;
            status.state = match task {
                Task::Download => ModelState::Downloading {
                    received: done,
                    total,
                },
                Task::Verify => ModelState::Verifying {
                    checked: done,
                    total,
                },
            };
        }
        if let Some(failure) = ledger.failures.get(&manifest.endpoint) {
            status.last_failure = Some(failure.clone());
        }
        status
    }

    fn publishing(&self) -> MutexGuard<'_, ()> {
        lock(&self.publishing)
    }

    fn ledger(&self) -> MutexGuard<'_, Ledger> {
        lock(&self.ledger)
    }
}

/// Why the store did not do as asked for `endpoint`, as clients are told.
fn refused(endpoint: &EndpointId, error: WeightError) -> Error {
    let endpoint = endpoint.clone();
    match error {
        WeightError::LicenceNotAccepted { licences } => {
            Error::LicenceNotAccepted { endpoint, licences }
        }
        WeightError::NotDownloaded { endpoint } => Error::ModelNotDownloaded { endpoint },
        WeightError::InUse => Error::ModelInUse { endpoint },
        WeightError::Busy => Error::ModelBusy { endpoint },
        // Only an engine that is shutting down cancels what hasn't begun.
        WeightError::Cancelled => Error::Internal {
            message: "it was cancelled before it began".to_owned(),
        },
        WeightError::Failed(failure) => Error::WeightsFailed { endpoint, failure },
    }
}

/// Locks a mutex whose data no panic can leave half-changed: every update is
/// a single insert, remove or assignment.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}
