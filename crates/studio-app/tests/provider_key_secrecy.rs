//! Searches everything an engine in this process says, writes and logs for
//! the Provider Keys it is given (ADR-0034).
//!
//! The log is the whole process's, at every level. So this file holds one
//! test, whose client is in process too: what a test beside it logs would be
//! searched as if the engine had. The server that stands in for the Providers
//! logs nothing.

mod common;

use common::TestRoot;
use common::secrecy::{Log, assert_no_file_leaks, leaks, use_with_keys, vendors};
use common::studio::InProcess;

#[test]
fn no_reply_event_log_line_or_project_file_in_process_holds_a_key() {
    let log = Log::keep();
    tracing::trace!("the log is kept");
    let vendors = vendors();
    let root =
        TestRoot::with_config(|config| config.providers.loopback_port = Some(vendors.port()));
    let mut studio = InProcess::new(&root.engine);

    let heard = use_with_keys(&mut studio, &vendors, root.bundles());

    assert!(heard.contains("ProviderUpdated"));
    assert_eq!(leaks(heard.as_bytes()), None);
    let logged = log.bytes();
    let heard_http = String::from_utf8_lossy(&logged).contains("hyper");
    assert!(heard_http, "the HTTP client's own records are searched too");
    assert_eq!(leaks(&logged), None);
    assert_no_file_leaks(root.bundles(), None);
}
