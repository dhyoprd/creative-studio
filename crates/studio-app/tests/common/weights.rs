//! The fixture weights, and what else on this machine may do to them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use studio_core::api::{Command, Reply};
use studio_core::{
    CancelSignal, EndpointId, NodeTypeId, ParamValue, PortRef, ProjectId, ShotId, WeightManifest,
};
use studio_ml::ProvidersConfig;
use studio_ml::loopback::Loopback;
use studio_ml::weights::fixtures::{self, DEPTH, OPEN};
use studio_ml::weights::{Lease, Store, StoreConfig, catalog};

use super::TestRoot;
use super::local::depth_fixture;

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

/// A Shot with a depth map of an image, made by the Model of the fixture
/// weights.
pub fn depth_shot(root: &TestRoot) -> ((ProjectId, ShotId), PathBuf) {
    let (project, bundle, _) = root.create("Pilot", "");
    let shot = root.create_shot(project, None, "Lighthouse").unwrap();
    let asset = root.import(project, depth_fixture("image.png"));
    let add = |node_type: &str, params: BTreeMap<String, ParamValue>| {
        let added = root.send(Command::AddNode {
            project,
            owner: shot.into(),
            node_type: NodeTypeId::new(node_type),
            params,
        });
        match added {
            Ok(Reply::NodeAdded { node, .. }) => node,
            other => panic!("expected NodeAdded, got {other:?}"),
        }
    };
    let asset = [("asset".to_owned(), ParamValue::Asset(asset))];
    let image = add("asset_source", asset.into());
    let depth = add("depth_map", BTreeMap::new());
    for command in [
        Command::Connect {
            project,
            owner: shot.into(),
            from: PortRef::new(image, "media"),
            to: PortRef::new(depth, "media"),
        },
        Command::SetOutputNode {
            project,
            owner: shot.into(),
            node: depth,
            output: true,
        },
        Command::PinEndpoint {
            project,
            owner: shot.into(),
            node: depth,
            endpoint: Some(id(DEPTH)),
        },
    ] {
        root.send(command).unwrap();
    }
    ((project, shot), bundle)
}
