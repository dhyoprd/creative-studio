//! The scripted M1 demo client (ticket #55). It starts a fresh headless
//! engine in this process, composed by `studio_app::compose` and served by
//! `studio_app::headless::Server` as `studio-app --headless` does, with the
//! deterministic test Provider, on a free loopback port. (`cargo run
//! --example` doesn't build the binary, so it isn't spawned; the acceptance
//! test drives the binary itself.) Then it drives the engine over JSON-RPC
//! 2.0 on WebSocket along the M1 acceptance scenario and writes the Export
//! to a WebM:
//!
//! ```text
//! cargo run -p studio-app --example m1_demo -- [output.webm]
//! ```
//!
//! It needs no Provider Keys, no network and no hardware GPU. The output
//! defaults to `m1-demo.webm` in the current directory. The project bundle
//! and the cache live in a temporary folder that is removed afterwards.

// The scenario and its client are the acceptance tests' own, so the demo
// walks exactly the path they check. Each is only partly used here.
#[allow(dead_code)]
#[path = "../tests/common/scenario.rs"]
mod scenario;
#[allow(dead_code)]
#[path = "../tests/common/studio.rs"]
mod studio;
#[allow(dead_code)]
#[path = "../tests/common/wire.rs"]
mod wire;

use std::path::PathBuf;
use std::process::ExitCode;

use studio_app::headless::Server;
use studio_app::{AppConfig, ServerConfig};

fn main() -> ExitCode {
    match demo() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("m1_demo: {error}");
            ExitCode::FAILURE
        }
    }
}

fn demo() -> std::io::Result<()> {
    let output = match std::env::args_os().nth(1) {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from("m1-demo.webm"),
    };
    let output = std::path::absolute(output)?;
    let work = tempfile::tempdir()?;

    let mut config = AppConfig::new(work.path().join("cache"));
    config.providers.test_provider.latency = scenario::JOB_LATENCY;
    let engine = studio_app::compose(&config)?;
    let token_file = work.path().join("engine.token");
    let server = Server::bind(
        engine.clone(),
        &ServerConfig {
            port: 0,
            token_file: token_file.clone(),
        },
    )?;
    let addr = server.local_addr()?;
    let runtime = tokio::runtime::Runtime::new()?;
    // Serves until the process exits.
    std::thread::spawn(move || runtime.block_on(server.serve()));
    println!("m1_demo: a fresh headless engine is listening on ws://{addr}");

    let token = std::fs::read_to_string(&token_file)?;
    let mut client = wire::connect(addr, token.trim());
    let bundles = work.path().join("bundles");
    std::fs::create_dir_all(&bundles)?;
    let outcome = scenario::run(&mut client, &bundles, &output);

    engine.shutdown();
    println!(
        "m1_demo: wrote {} frames to {}",
        outcome.frames,
        outcome.export.display()
    );
    Ok(())
}
