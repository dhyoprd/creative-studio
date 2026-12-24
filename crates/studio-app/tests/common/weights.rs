//! The fixture weights, and what else on this machine may do to them.

use std::path::Path;

use studio_core::{CancelSignal, EndpointId, WeightManifest};
use studio_ml::ProvidersConfig;
use studio_ml::loopback::Loopback;
use studio_ml::weights::fixtures::{self, OPEN};
use studio_ml::weights::{Lease, Store, StoreConfig, catalog};

pub fn id(endpoint: &str) -> EndpointId {
    EndpointId(endpoint.to_owned())
}

pub fn manifest(endpoint: &str) -> WeightManifest {
    let mut all = fixtures::manifests().into_iter();
    all.find(|manifest| manifest.endpoint == id(endpoint))
        .expect("a fixture")
}

pub fn host() -> Loopback {
    Loopback::replay([fixtures::host()])
}

/// Another engine's store on the weights in `dir`.
pub fn store_in(dir: &Path, host: &Loopback) -> Store {
    let config = StoreConfig {
        dir: dir.join("models"),
        licences_file: dir.join("accepted-licences.json"),
        jobs_download: false,
    };
    let providers = ProvidersConfig {
        loopback_port: Some(host.port()),
        ..ProvidersConfig::default()
    };
    Store::new(config, catalog(), &providers)
}

/// Holds the weights of [`OPEN`] in `dir` as a Job does.
pub fn lease(dir: &Path, host: &Loopback) -> Lease {
    let store = store_in(dir, host);
    store
        .open(&manifest(OPEN), &CancelSignal::default())
        .unwrap()
}

/// Changes a byte of the read-only file at `path`.
pub fn damage(path: &Path) {
    let mut bytes = std::fs::read(path).unwrap();
    bytes[100_000] ^= 1;
    // Its folder can still be written, so it is replaced.
    let copy = path.with_extension("copy");
    std::fs::write(&copy, &bytes).unwrap();
    #[cfg(windows)]
    {
        let mut permissions = path.metadata().unwrap().permissions();
        #[expect(
            clippy::permissions_set_readonly_false,
            reason = "it is about Unix, where this makes a file writable for all"
        )]
        permissions.set_readonly(false);
        std::fs::set_permissions(path, permissions).unwrap();
    }
    std::fs::rename(copy, path).unwrap();
}
