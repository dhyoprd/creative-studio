//! Prints the workspace crate graph with each forbidden edge marked, and exits
//! non-zero if ADR-0003 is broken. Pass a manifest path to check another workspace.

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let manifest = std::env::args_os().nth(1).map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml"),
        PathBuf::from,
    );
    let graph = match tier_gate::read_workspace(&manifest) {
        Ok(graph) => graph,
        Err(error) => {
            eprintln!("tier gate: cannot read {}: {error}", manifest.display());
            return ExitCode::from(2);
        }
    };
    let report = tier_gate::check(&graph);
    println!("{report}");
    if report.is_clean() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
