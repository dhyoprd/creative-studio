//! Searches everything an engine in this process says, writes and logs for
//! the Provider Keys it is given (ADR-0034).
//!
//! The log is the whole process's, at every level. So this file holds one
//! test, whose client is in process too: a JSON-RPC client beside it would
//! log the frames it sends, keys included, which is no leak of the engine's.

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use common::TestRoot;
use common::secrecy::{assert_no_file_leaks, leaks, use_with_keys};
use common::studio::InProcess;

/// Everything logged at any level in this process.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn no_reply_event_log_line_or_project_file_in_process_holds_a_key() {
    let log = Log::default();
    let writer = log.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .init();
    tracing::trace!("the log is kept");
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);

    let heard = use_with_keys(&mut studio, root.bundles());

    assert!(heard.contains("ProviderUpdated"));
    assert_eq!(leaks(heard.as_bytes()), None);
    let logged = log.0.lock().unwrap().clone();
    assert!(!logged.is_empty(), "nothing was logged");
    assert_eq!(leaks(&logged), None);
    assert_no_file_leaks(root.bundles(), None);
}
