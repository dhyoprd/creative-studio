//! The engine logs the licence libavutil reports when it starts, and never
//! enforces it (ADR-0013).

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

#[test]
fn logs_the_libav_licence_at_startup() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let mut engine = Command::new(env!("CARGO_BIN_EXE_studio-app"))
        .args(["--headless", "--cpu-only", "--no-price-refresh"])
        .args(["--port", "0"])
        .arg("--token-file")
        .arg(dir.path().join("engine.token"))
        .arg("--cache-dir")
        .arg(dir.path().join("cache"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start studio-app --headless");

    // The engine serves until killed, so read its log on another thread and
    // stop waiting after a while instead of hanging the test.
    let stderr = engine.stderr.take().expect("piped stderr");
    let (lines, log) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    let license = studio_media::libav::build_info().license;
    let expected = format!("license=\"{license}\"");
    let mut seen = Vec::new();
    let found = loop {
        match log.recv_timeout(Duration::from_secs(20)) {
            Ok(line) if line.contains("libav loaded") => break Some(line),
            Ok(line) => seen.push(line),
            Err(_) => break None,
        }
    };
    let _ = engine.kill();
    let _ = engine.wait();

    let line = found.unwrap_or_else(|| panic!("no libav line in the startup log: {seen:?}"));
    assert!(
        line.contains(&expected),
        "expected {expected} in the startup log, got: {line}"
    );
}
