//! The local Provider on fixture weights, downloaded from a server on this
//! machine as from their real source.

use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::Arc;

use studio_core::{EndpointDescriptor, EndpointId, Provider, WeightManifest, WeightStore};
use studio_ml::ProvidersConfig;
use studio_ml::local::LocalProvider;
use studio_ml::loopback::Loopback;
use studio_ml::weights::fixtures::{self, DEPTH};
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

    /// Without any weights yet, which a Job may download from `host`.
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
        let weights = Arc::new(Store::new(config, catalog(), &providers));
        Local { dir, weights }
    }

    /// With the weights of [`DEPTH`], downloaded and checked.
    pub fn with_depth() -> Local {
        let host = Loopback::replay([fixtures::host()]);
        let local = Local::from_host(Some(host.port()));
        // The store blocks, which a test's async runtime doesn't allow.
        let downloaded = std::thread::scope(|scope| {
            let download = || {
                let go_on = &mut |_| ControlFlow::Continue(());
                local.weights.download(&depth_manifest(), go_on)
            };
            scope.spawn(download).join().expect("no panic")
        });
        downloaded.expect("download the fixture weights");
        local
    }

    pub fn provider(&self) -> Arc<LocalProvider> {
        Arc::new(LocalProvider::new(self.weights.clone()))
    }
}

pub fn depth_manifest() -> WeightManifest {
    let mut all = fixtures::manifests().into_iter();
    all.find(|manifest| manifest.endpoint.0 == DEPTH)
        .expect("the depth fixture")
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
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-ml/tests/fixtures/depth")
        .join(name)
}
