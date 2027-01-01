//! The engine with a loopback server in place of every Provider's own.

use std::path::Path;

use studio_ml::loopback::{Loopback, Received};

use super::TestRoot;
use super::headless::Headless;
use super::studio::{InProcess, Studio};

/// What is checked of a client whose projects are in this folder.
pub type Check = fn(&mut dyn Studio, &Path, &Loopback);

/// Runs `check` on an engine in this process.
pub fn in_process(server: Loopback, check: Check) {
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(server.port()));
    check(&mut InProcess::new(&root.engine), root.bundles(), &server);
}

/// The same with the real headless engine.
pub fn over_json_rpc(server: Loopback, check: Check) {
    let port = server.port().to_string();
    let flags = ["--test-loopback-port", &port];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles(), &server);
}

/// The requests by this method to URLs with `part` in them, in order.
pub fn sent(server: &Loopback, method: &str, part: &str) -> Vec<Received> {
    let asked =
        |request: &Received| request.method == method && request.url.as_str().contains(part);
    server.requests().into_iter().filter(asked).collect()
}
