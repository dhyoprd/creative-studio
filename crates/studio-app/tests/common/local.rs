//! The local Provider on fixture weights, downloaded from a server on this
//! machine as from their real source.

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use studio_core::{
    EndpointDescriptor, EndpointId, FaceLandmarks, Point, Provider, WeightManifest, WeightStore,
};
use studio_ml::ProvidersConfig;
use studio_ml::local::{Devices, LocalProvider, YUNET};
use studio_ml::loopback::{Loopback, Recording};
use studio_ml::weights::fixtures;
use studio_ml::weights::{Store, StoreConfig, catalog};
use tempfile::TempDir;

/// A folder for weights, and the store that keeps them there.
pub struct Local {
    pub dir: TempDir,
    pub weights: Arc<Store>,
}

impl Local {
    /// Without any weights yet, and with no way to get them.
    pub fn new() -> Local {
        Local::from_host(None)
    }

    /// Without any weights yet; a Job may download the depth Model's from
    /// `host`.
    pub fn agreed(host: &Loopback) -> Local {
        let local = Local::from_host(Some(host.port()));
        let agreed = local.weights.agree_to_download(&depth_manifest());
        agreed.expect("remember the consent");
        local
    }

    fn from_host(loopback_port: Option<u16>) -> Local {
        let dir = tempfile::tempdir().expect("a folder for weights");
        let config = StoreConfig {
            dir: dir.path().join("models"),
            licences_file: dir.path().join("accepted-licences.json"),
            jobs_download: true,
        };
        let providers = ProvidersConfig {
            loopback_port,
            ..ProvidersConfig::default()
        };
        let manifests = [catalog(), fixtures::z_image_manifests().into()].concat();
        let weights = Arc::new(Store::new(config, manifests, &providers));
        Local { dir, weights }
    }

    /// With the weights of the depth Model, downloaded and checked.
    pub fn with_depth() -> Local {
        Local::with(&depth_manifest())
    }

    /// With the weights of [`FACE`].
    pub fn with_face_embedding() -> Local {
        Local::with(&fixtures::face_manifest())
    }

    /// With the weights of [`fixtures::POSE`].
    pub fn with_pose_estimation() -> Local {
        Local::with(&fixtures::pose_manifest())
    }

    /// With YuNet's real weights.
    pub fn with_face_detection() -> Local {
        let file = ml_fixture("yunet/face_detection_yunet_2026may.onnx");
        Local::with_files(YUNET, &[&file])
    }

    /// With the weights users get for the Endpoint `id`, which are in `files`,
    /// in the order of its manifest.
    pub fn with_files(id: &str, files: &[&Path]) -> Local {
        let mut manifests = catalog().into_iter();
        let manifest = manifests.find(|manifest| manifest.endpoint.0 == id);
        let manifest = manifest.expect("a Model users get");
        assert_eq!(manifest.files.len(), files.len());
        let files = manifest.files.iter().zip(files).map(|(weights, file)| {
            let bytes = std::fs::read(file).expect("read the weights");
            (weights.source.clone(), bytes)
        });
        Local::with_from(&manifest, fixtures::serving(files))
    }

    /// With the weights in `manifest`, downloaded and checked.
    pub fn with(manifest: &WeightManifest) -> Local {
        Local::with_from(manifest, fixtures::host())
    }

    /// [`Local::with`], downloaded from `host`.
    fn with_from(manifest: &WeightManifest, host: Recording) -> Local {
        Local::served(&Loopback::replay([host]), [manifest])
    }

    /// With the weights in each of `manifests`, downloaded from `host` and
    /// checked. A Job may download others from it once the user agrees.
    pub fn served<'a>(
        host: &Loopback,
        manifests: impl IntoIterator<Item = &'a WeightManifest>,
    ) -> Local {
        let local = Local::from_host(Some(host.port()));
        for manifest in manifests {
            // The store blocks, which a test's async runtime doesn't allow.
            let downloaded = std::thread::scope(|scope| {
                let download = || {
                    let go_on = &mut |_| ControlFlow::Continue(());
                    local.weights.download(manifest, go_on)
                };
                scope.spawn(download).join().expect("no panic")
            });
            downloaded.expect("download the fixture weights");
        }
        local
    }

    pub fn provider(&self) -> Arc<LocalProvider> {
        self.provider_on(Devices::cpu_only())
    }

    pub fn provider_on(&self, devices: Devices) -> Arc<LocalProvider> {
        Arc::new(LocalProvider::new(self.weights.clone(), devices))
    }
}

pub fn depth_manifest() -> WeightManifest {
    fixtures::depth_manifest()
}

/// That of the picture Model's build `id`, one of `Z_IMAGES`.
pub fn picture_manifest(id: &str) -> WeightManifest {
    let mut manifests = fixtures::z_image_manifests().into_iter();
    let found = manifests.find(|manifest| manifest.endpoint.0 == id);
    found.unwrap_or_else(|| panic!("no build {id}"))
}

/// The Endpoint of `provider` called `id`.
pub fn endpoint(provider: &dyn Provider, id: &str) -> EndpointDescriptor {
    let mut endpoints = provider.endpoints().into_iter();
    endpoints
        .find(|e| e.id == EndpointId(id.to_owned()))
        .unwrap_or_else(|| panic!("no Endpoint {id}"))
}

/// `studio-ml`'s fixture `depth/<name>`.
pub fn depth_fixture(name: &str) -> PathBuf {
    ml_fixture("depth").join(name)
}

/// `studio-ml`'s fixture `path`.
pub fn ml_fixture(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-ml/tests/fixtures")
        .join(path)
}

/// `studio-ml`'s fixture `<folder>/<name>`.
pub fn fixture(folder: &str, name: &str) -> PathBuf {
    ml_fixture(folder).join(name)
}

/// Where the face in the photo `rembrandt.png` has its landmarks, as OpenCV's
/// own `FaceDetectorYN` finds them with the same weights.
pub fn rembrandts_landmarks() -> FaceLandmarks {
    let points = [
        [113.725_41, 110.935_196],
        [138.937_16, 110.486_48],
        [128.923_93, 126.296_43],
        [115.097_046, 139.220_29],
        [137.825_8, 138.562_36],
    ];
    let relative = points.map(|[x, y]| Point::new(x / 256.0, y / 288.0).expect("numbers"));
    relative.into()
}
