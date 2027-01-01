//! The real `studio-app --headless` binary, started by a test. The plain
//! JSON-RPC 2.0 client that talks to it lives in `wire`.

use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, Stdio};

use tempfile::TempDir;

pub use super::wire::Client;

/// A running headless engine, killed when dropped.
pub struct Headless {
    child: Child,
    pub addr: SocketAddr,
    dir: TempDir,
}

impl Headless {
    pub fn start() -> Self {
        Self::start_in(tempfile::tempdir().expect("temporary directory"))
    }

    /// Starts an engine whose token file, cache and bundles live in `dir`.
    pub fn start_in(dir: TempDir) -> Self {
        Self::start_with(dir, &[])
    }

    /// [`Headless::start_in`], with `flags` added to its command line, such
    /// as the test Provider's.
    pub fn start_with(dir: TempDir, flags: &[&str]) -> Self {
        Self::start_as(dir, |process| {
            process.args(flags);
        })
    }

    /// [`Headless::start_in`], with its process as `adjust` changes it, such
    /// as its environment. It sees no Provider Key this machine's user has in
    /// theirs, and keeps its own keys in `dir`, beside the token.
    pub fn start_as(dir: TempDir, adjust: impl FnOnce(&mut Process)) -> Self {
        let mut process = Process::new(env!("CARGO_BIN_EXE_studio-app"));
        for provider in studio_ml::keyed_providers(&Default::default()) {
            process.env_remove(provider.key_variable);
        }
        process
            .args(["--headless", "--cpu-only"])
            // As `common::config` has it.
            .arg("--no-price-refresh")
            .args(["--test-loopback-port", &super::NOBODY.to_string()])
            .args(["--port", "0"])
            .arg("--token-file")
            .arg(dir.path().join("engine.token"))
            .arg("--cache-dir")
            .arg(dir.path().join("cache"))
            .arg("--models-dir")
            .arg(dir.path().join("models"))
            .arg("--licenses-file")
            .arg(dir.path().join("accepted-licences.json"))
            .arg("--consents-file")
            .arg(dir.path().join("consents.json"))
            .arg("--job-limits-file")
            .arg(dir.path().join("job-limits.json"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        adjust(&mut process);
        let mut child = process.spawn().expect("start studio-app --headless");
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .expect("read the engine's first line");
        let addr = line
            .split("ws://")
            .nth(1)
            .and_then(|rest| rest.trim().parse().ok())
            .unwrap_or_else(|| panic!("expected a ws:// address, got {line:?}"));
        Self { child, addr, dir }
    }

    /// Stops the engine and hands back its directory, to start another on it.
    pub fn stop(mut self) -> TempDir {
        self.kill();
        let dir = tempfile::tempdir().unwrap();
        std::mem::replace(&mut self.dir, dir)
    }

    pub fn token_file(&self) -> PathBuf {
        self.dir.path().join("engine.token")
    }

    /// Where the engine keeps Provider Keys.
    pub fn keys_file(&self) -> PathBuf {
        self.dir.path().join("provider-keys.json")
    }

    /// The folder everything of this engine's is in.
    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    pub fn token(&self) -> String {
        std::fs::read_to_string(self.token_file())
            .expect("read the token file")
            .trim()
            .to_owned()
    }

    /// Where tests create bundles.
    pub fn bundles(&self) -> PathBuf {
        let bundles = self.dir.path().join("bundles");
        std::fs::create_dir_all(&bundles).unwrap();
        bundles
    }

    /// Attempts a WebSocket upgrade with exactly these extra headers, which
    /// replace any default of the same name.
    pub fn upgrade(&self, headers: &[(&str, &str)]) -> Result<Client, tungstenite::Error> {
        super::wire::upgrade(self.addr, headers)
    }

    /// A connection that presents the token but hasn't shaken hands yet.
    pub fn connect(&self) -> Client {
        let bearer = format!("Bearer {}", self.token());
        self.upgrade(&[("Authorization", &bearer)])
            .expect("upgrade with the token")
    }

    /// A connection that has shaken hands at the current protocol version.
    pub fn client(&self) -> Client {
        super::wire::connect(self.addr, &self.token())
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Headless {
    fn drop(&mut self) {
        self.kill();
    }
}
