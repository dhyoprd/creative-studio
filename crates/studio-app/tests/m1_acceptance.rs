//! Tickets #55 and #86: the M1 and M2 acceptance scenario, written once in
//! `common::scenario` against a transport-agnostic client, run twice: in
//! process through the test composition root, and over JSON-RPC 2.0 on
//! WebSocket against the real `studio-app --headless` binary.

mod common;

use common::TestRoot;
use common::headless::Headless;
use common::scenario::{self, JOB_LATENCY};
use common::studio::InProcess;

#[test]
fn the_acceptance_scenario_passes_in_process() {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.latency = JOB_LATENCY;
    });
    let out = tempfile::tempdir().unwrap();
    let mut studio = InProcess::new(&root.engine);

    let outcome = scenario::run(&mut studio, root.bundles(), &out.path().join("m1.webm"));

    assert!(outcome.bundle.starts_with(root.bundles()));
}

#[test]
fn the_acceptance_scenario_passes_over_json_rpc_against_the_headless_binary() {
    let latency = JOB_LATENCY.as_millis().to_string();
    let engine = Headless::start_with(
        tempfile::tempdir().unwrap(),
        &["--test-provider-latency-ms", &latency],
    );
    let out = tempfile::tempdir().unwrap();
    let mut client = engine.client();

    let outcome = scenario::run(&mut client, &engine.bundles(), &out.path().join("m1.webm"));

    assert!(outcome.bundle.starts_with(engine.bundles()));
}
