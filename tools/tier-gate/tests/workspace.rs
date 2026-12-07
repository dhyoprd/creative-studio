//! The real workspace, read through `cargo metadata`, obeys ADR-0003.

use std::path::Path;

use tier_gate::{check, read_workspace};

#[test]
fn the_workspace_obeys_the_tier_table() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");

    let report = check(&read_workspace(&manifest).expect("cargo metadata"));

    assert!(report.is_clean(), "\n{report}");
}
