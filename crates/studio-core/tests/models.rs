//! The weights of local Models through the engine's public API, with a small
//! fake store injected as the composition root injects `studio-ml`'s
//! (ADR-0023).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use studio_core::api::{Command, EngineEvent, Reply, Request};
use studio_core::{
    CancelOutcome, Capability, ConsentGap, CostClass, EditRate, EndpointDescriptor, EndpointId,
    Engine, Error, ExecCtx, Format, JobHandle, JobNode, JobRequest, JobStatus, JobWorkspace,
    Licence, ModelId, ModelState, ModelStatus, NodeRegistry, NodeTypeDescriptor, NodeTypeId,
    NodeVersion, OutputRights, PortDecl, PortType, Provider, ProviderError, ProviderFuture,
    ProviderId, ProviderRegistry, Rational, Revision, RunAcceptance, RunNeed, Services, Values,
    WeightError, WeightFailure, WeightFile, WeightFormat, WeightHash, WeightManifest,
    WeightProgress, WeightStore, WeightWatch,
};

const SIZE: u64 = 100;

fn endpoint(id: &str) -> EndpointId {
    EndpointId(id.to_owned())
}

/// A Model of one file, named by its `hash`. Two with one hash share it.
fn manifest(id: &str, hash: u8, permissive: bool) -> WeightManifest {
    WeightManifest {
        endpoint: endpoint(id),
        model: ModelId(id.to_owned()),
        files: vec![WeightFile {
            name: "model.gguf".to_owned(),
            source: "https://weights.example/model.gguf".to_owned(),
            size: SIZE,
            sha256: WeightHash::new([hash; 32]),
            format: WeightFormat::Gguf,
            licence: Licence {
                id: "some".to_owned(),
                name: "Some Licence".to_owned(),
                url: "https://licences.example/some".to_owned(),
                permissive,
            },
            output_rights: OutputRights::Commercial,
            converted_from: None,
        }],
        note: None,
    }
}

/// Keeps nothing but which files it has. A download is half done until
/// `released`, and then ends as `ends` says.
struct FakeStore {
    manifests: Vec<WeightManifest>,
    has: Mutex<Vec<WeightHash>>,
    accepted: AtomicBool,
    /// Whether Jobs may download, by what the user agreed to.
    agreed: AtomicBool,
    released: AtomicBool,
    ends: Mutex<Result<(), WeightError>>,
}

impl FakeStore {
    fn work(&self, watch: &mut WeightWatch<'_>) -> Result<(), WeightError> {
        let mut released = false;
        while !released {
            released = self.released.load(Ordering::SeqCst);
            let done = if released { SIZE } else { SIZE / 2 };
            if watch(WeightProgress { done, total: SIZE }).is_break() {
                return Err(WeightError::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.ends.lock().unwrap().clone()
    }

    fn licences_to_accept(&self, manifest: &WeightManifest) -> Vec<Licence> {
        let licence = &manifest.files[0].licence;
        let accepted = licence.permissive || self.accepted.load(Ordering::SeqCst);
        (!accepted).then(|| licence.clone()).into_iter().collect()
    }
}

impl WeightStore for FakeStore {
    fn manifests(&self) -> &[WeightManifest] {
        &self.manifests
    }

    fn status(&self, manifest: &WeightManifest) -> ModelStatus {
        let has = self.has.lock().unwrap().contains(&manifest.files[0].sha256);
        ModelStatus {
            manifest: manifest.clone(),
            state: if has {
                ModelState::Downloaded
            } else {
                ModelState::NotDownloaded
            },
            disk_use: if has { SIZE } else { 0 },
            in_use: false,
            licences_to_accept: self.licences_to_accept(manifest),
            last_failure: None,
        }
    }

    fn is_downloaded(&self, manifest: &WeightManifest) -> bool {
        self.has.lock().unwrap().contains(&manifest.files[0].sha256)
    }

    fn lets_jobs_download(&self) -> bool {
        true
    }

    fn consent_gap(&self, manifest: &WeightManifest) -> ConsentGap {
        ConsentGap {
            download: !self.agreed.load(Ordering::SeqCst),
            licences: self.licences_to_accept(manifest),
        }
    }

    fn agree_to_download(&self, _: &WeightManifest) -> Result<(), WeightError> {
        self.agreed.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn accept_licences(&self, _: &WeightManifest) -> Result<(), WeightError> {
        self.accepted.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn download(
        &self,
        manifest: &WeightManifest,
        watch: &mut WeightWatch<'_>,
    ) -> Result<(), WeightError> {
        let licences = self.licences_to_accept(manifest);
        if !licences.is_empty() {
            return Err(WeightError::LicenceNotAccepted { licences });
        }
        let hash = manifest.files[0].sha256;
        if self.has.lock().unwrap().contains(&hash) {
            return Ok(());
        }
        self.work(watch)?;
        self.has.lock().unwrap().push(hash);
        Ok(())
    }

    fn verify(&self, _: &WeightManifest, watch: &mut WeightWatch<'_>) -> Result<(), WeightError> {
        self.work(watch)
    }

    fn delete(&self, manifest: &WeightManifest) -> Result<(), WeightError> {
        let mut has = self.has.lock().unwrap();
        has.retain(|hash| *hash != manifest.files[0].sha256);
        Ok(())
    }
}

/// Offers the Model `restricted`, and takes no Job.
struct Refusing;

impl Provider for Refusing {
    fn id(&self) -> ProviderId {
        ProviderId("refusing".to_owned())
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        vec![EndpointDescriptor {
            local: true,
            ..EndpointDescriptor::new(
                "restricted",
                "refusing",
                "restricted",
                "2",
                &[Capability::TextToVideo],
            )
        }]
    }

    fn can_resume(&self) -> bool {
        false
    }

    fn submit<'a>(
        &'a self,
        _: &'a EndpointDescriptor,
        _: &'a JobRequest,
        _: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobHandle, ProviderError>> {
        Box::pin(async {
            Err(ProviderError::Unsupported {
                reason: "it takes no Jobs".to_owned(),
            })
        })
    }

    fn poll<'a>(
        &'a self,
        _: &'a JobHandle,
        _: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobStatus, ProviderError>> {
        unreachable!("it took no Job")
    }

    fn cancel<'a>(
        &'a self,
        _: &'a JobHandle,
    ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>> {
        unreachable!("it took no Job")
    }
}

/// The `clip` Node type, which asks for a video and takes nothing.
fn clip() -> NodeRegistry {
    let descriptor = NodeTypeDescriptor {
        ordered_params: Vec::new(),
        ranges: Default::default(),
        id: NodeTypeId::new("clip"),
        version: NodeVersion::Native(1),
        inputs: Vec::new(),
        outputs: vec![PortDecl::new("video", PortType::Video)],
        params: Default::default(),
        added_params: Default::default(),
        reads_set: false,
        cost: CostClass::Expensive,
        capability: Some(Capability::TextToVideo),
    };
    let executor = JobNode::new(
        |ctx: &ExecCtx<'_>, _: &Values| {
            Ok(JobRequest::TextToVideo {
                audio: None,
                controls: Vec::new(),
                characters: Vec::new(),
                prompt: "A lighthouse".to_owned(),
                duration: Rational::whole(1),
                frame_size: Format::new(2, 2).unwrap(),
                resolution: None,
                rate: EditRate::new(24, 1).unwrap(),
                camera: None,
                seed: ctx.node.seed,
            })
        },
        &["video"],
    );
    let mut node_types = NodeRegistry::default();
    node_types.register(descriptor, Arc::new(executor)).unwrap();
    node_types
}

struct Root {
    engine: Engine,
    store: Arc<FakeStore>,
    events: Receiver<EngineEvent>,
    _cache: tempfile::TempDir,
}

/// An engine with the Models `free`, `twin`, which shares its file, and
/// `restricted`, whose licence needs accepting.
fn root() -> Root {
    let cache = tempfile::tempdir().unwrap();
    let store = Arc::new(FakeStore {
        manifests: vec![
            manifest("free", 1, true),
            manifest("twin", 1, true),
            manifest("restricted", 2, false),
        ],
        has: Mutex::default(),
        accepted: AtomicBool::new(false),
        agreed: AtomicBool::new(false),
        released: AtomicBool::new(false),
        ends: Mutex::new(Ok(())),
    });
    let engine = Engine::new(Services {
        weights: store.clone(),
        node_types: Arc::new(clip()),
        providers: Arc::new(ProviderRegistry::new(vec![Arc::new(Refusing)])),
        ..Services::bare(cache.path().to_owned())
    });
    Root {
        events: engine.subscribe_engine(),
        engine,
        store,
        _cache: cache,
    }
}

fn download(id: &str) -> Command {
    Command::DownloadModel {
        endpoint: endpoint(id),
        accept_licences: false,
    }
}

fn verify(id: &str) -> Command {
    Command::VerifyModel {
        endpoint: endpoint(id),
    }
}

fn delete(id: &str) -> Command {
    Command::DeleteModel {
        endpoint: endpoint(id),
    }
}

fn cancel(id: &str) -> Command {
    Command::CancelModelDownload {
        endpoint: endpoint(id),
    }
}

impl Root {
    fn send(&self, command: Command) -> Result<Reply, Error> {
        self.engine.request(Request::new(command))
    }

    fn updated(&self, command: Command) -> ModelStatus {
        match self.send(command) {
            Ok(Reply::ModelUpdated { status }) => status,
            other => panic!("expected ModelUpdated, got {other:?}"),
        }
    }

    fn listed(&self, id: &str) -> ModelStatus {
        match self.send(Command::ListModels) {
            Ok(Reply::Models { models }) => models
                .into_iter()
                .find(|status| status.manifest.endpoint.0 == id)
                .unwrap(),
            other => panic!("expected Models, got {other:?}"),
        }
    }

    /// The next event about `id` for which `wanted` holds.
    fn wait_for(&self, id: &str, wanted: impl Fn(&ModelStatus) -> bool) -> ModelStatus {
        loop {
            let event = self.events.recv_timeout(Duration::from_secs(20)).unwrap();
            let EngineEvent::ModelUpdated { status } = event else {
                panic!("expected ModelUpdated, got {event:?}");
            };
            if status.manifest.endpoint.0 == id && wanted(&status) {
                return status;
            }
        }
    }

    fn release(&self) {
        self.store.released.store(true, Ordering::SeqCst);
    }
}

const HALF: ModelState = ModelState::Downloading {
    received: SIZE / 2,
    total: SIZE,
};

#[test]
fn a_download_is_replied_once_under_way_and_ends_with_an_event() {
    let root = root();

    let status = root.updated(download("free"));

    assert_eq!(status.state, HALF);
    let Ok(EngineEvent::ModelUpdated { status: first }) = root.events.try_recv() else {
        panic!("its event came before the reply");
    };
    assert_eq!(first, status);
    assert_eq!(root.listed("free"), status);
    assert_eq!(root.updated(download("free")).state, HALF, "it goes on");

    root.release();
    let done = root.wait_for("free", |status| status.state == ModelState::Downloaded);
    assert_eq!(done.last_failure, None);
    assert_eq!(root.listed("free"), done);
    root.wait_for("twin", |status| status.state == ModelState::Downloaded);
    let again = root.updated(download("free"));
    assert_eq!(again, done, "there is nothing to do");
}

#[test]
fn what_speaks_against_a_download_is_the_reply_and_no_event() {
    let root = root();
    let refused = root.send(download("restricted"));

    let licences = root.listed("restricted").licences_to_accept;
    assert_eq!(licences.len(), 1);
    let error = Error::LicenceNotAccepted {
        endpoint: endpoint("restricted"),
        licences,
    };
    assert_eq!(refused, Err(error));
    assert!(root.events.try_recv().is_err());

    let status = root.updated(Command::DownloadModel {
        endpoint: endpoint("restricted"),
        accept_licences: true,
    });
    assert_eq!(status.state, HALF);
    assert_eq!(status.licences_to_accept, []);
}

#[test]
fn a_cancelled_download_stops_and_is_no_failure() {
    let root = root();
    let not_running = Error::ModelDownloadNotRunning {
        endpoint: endpoint("free"),
    };
    assert_eq!(root.send(cancel("free")), Err(not_running.clone()));
    root.updated(download("free"));

    let reply = Reply::ModelDownloadCancelRequested {
        endpoint: endpoint("free"),
    };
    assert_eq!(root.send(cancel("free")), Ok(reply));

    let stopped = root.wait_for("free", |status| status.state == ModelState::NotDownloaded);
    assert_eq!(stopped.last_failure, None);
    assert_eq!(root.send(cancel("free")), Err(not_running));
}

#[test]
fn a_failure_stays_with_the_model_until_the_next_attempt() {
    let root = root();
    let failure = WeightFailure::HashMismatch {
        file: "model.gguf".to_owned(),
        expected: WeightHash::new([1; 32]),
        actual: WeightHash::new([7; 32]),
    };
    *root.store.ends.lock().unwrap() = Err(failure.clone().into());
    root.updated(download("free"));
    root.release();

    let failed = root.wait_for("free", |status| status.last_failure.is_some());

    assert_eq!(failed.last_failure, Some(failure));
    assert_eq!(failed.state, ModelState::NotDownloaded);
    assert_eq!(root.listed("free"), failed);

    *root.store.ends.lock().unwrap() = Ok(());
    root.updated(download("free"));
    root.wait_for("free", |status| status.state == ModelState::Downloaded);
    assert_eq!(root.listed("free").last_failure, None);
}

#[test]
fn a_model_is_verified_with_progress_and_deleted_for_all_who_share_it() {
    let root = root();
    root.release();
    root.updated(download("free"));
    root.wait_for("free", |status| status.state == ModelState::Downloaded);

    root.store.released.store(false, Ordering::SeqCst);
    let status = root.updated(verify("free"));
    let verifying = ModelState::Verifying {
        checked: SIZE / 2,
        total: SIZE,
    };
    assert_eq!(status.state, verifying);
    let busy = Err(Error::ModelBusy {
        endpoint: endpoint("free"),
    });
    for command in [download("free"), verify("free"), delete("free")] {
        assert_eq!(root.send(command), busy);
    }
    root.release();
    root.wait_for("free", |status| status.state == ModelState::Downloaded);

    let deleted = root.updated(delete("free"));
    assert_eq!(
        (deleted.state, deleted.disk_use),
        (ModelState::NotDownloaded, 0)
    );
    root.wait_for("twin", |status| status.state == ModelState::NotDownloaded);
}

#[test]
fn an_engine_that_shuts_down_stops_its_downloads() {
    let root = root();
    root.updated(download("free"));

    root.engine.shutdown();

    assert_eq!(root.listed("free").state, ModelState::NotDownloaded);
}

#[test]
fn only_models_of_the_catalog_are_known_and_no_command_expects_a_revision() {
    let root = root();
    let unknown = Err(Error::ModelNotFound {
        endpoint: endpoint("nobody"),
    });
    for command in [download, verify, delete, cancel] {
        assert_eq!(root.send(command("nobody")), unknown);
        let expecting = Request::new(command("free")).expecting(Revision(1));
        let refused = root.engine.request(expecting);
        assert!(
            matches!(refused, Err(Error::InvalidRequest { .. })),
            "{refused:?}"
        );
    }
}

#[test]
fn a_run_that_agrees_to_a_download_accepts_its_licence_for_good() {
    let root = root();
    let bundles = tempfile::tempdir().unwrap();
    let created = root.send(Command::CreateProject {
        path: bundles.path().to_owned(),
        name: "Pilot".to_owned(),
        script: String::new(),
        edit_rate: EditRate::new(24, 1).unwrap(),
        primary_format: Format::new(1080, 1920).unwrap(),
    });
    let Ok(Reply::Opened { project, .. }) = created else {
        panic!("expected Opened, got {created:?}");
    };
    let created = root.send(Command::CreateShot {
        project,
        name: "Lighthouse".to_owned(),
        scene: None,
        index: None,
    });
    let Ok(Reply::ShotCreated { shot, .. }) = created else {
        panic!("expected ShotCreated, got {created:?}");
    };
    let node = Command::AddNode {
        project,
        owner: shot.into(),
        node_type: NodeTypeId::new("clip"),
        params: Default::default(),
    };
    root.send(node).unwrap();
    let run = |items: &[RunNeed]| {
        root.send(Command::Run {
            project,
            owner: shot.into(),
            targets: None,
            acceptance: Some(RunAcceptance {
                items: items.to_vec(),
                ..RunAcceptance::default()
            }),
        })
    };
    let manifest = manifest("restricted", 2, false);
    let licence = manifest.files[0].licence.clone();
    let both = [
        RunNeed::Download {
            manifest,
            size: SIZE,
        },
        RunNeed::AcceptLicence {
            endpoint: endpoint("restricted"),
            licence,
        },
    ];

    for some in [&both[..0], &both[..1], &both[1..]] {
        let Err(Error::AcceptanceRequired { needs, .. }) = run(some) else {
            panic!("it started with {some:?}");
        };
        assert_eq!(needs, both);
        assert_eq!(root.listed("restricted").licences_to_accept.len(), 1);
    }
    assert!(matches!(run(&both), Ok(Reply::RunStarted { .. })));

    assert_eq!(root.listed("restricted").licences_to_accept, []);
    assert!(
        matches!(run(&[]), Ok(Reply::RunStarted { .. })),
        "asked once"
    );
}
