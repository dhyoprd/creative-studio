//! Searches everything an engine in this process says, writes and logs for
//! the signed URL its weights came from (#124). A source redirects to one that
//! lets whoever has it download for a while, so it is a secret.
//!
//! The log is the whole process's, at every level, so this file holds one
//! test. The server that stands in for the source logs nothing.

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use common::studio::{InProcess, Studio};
use common::{TestRoot, files_under};
use studio_core::api::{Command, EngineEvent, Request};
use studio_core::{EndpointId, ModelState};
use studio_ml::loopback::{Body, Fault, Loopback, Reply};
use studio_ml::weights::fixtures;

const SIGNATURE: &str = "not-a-real-signature-c80a17";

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

fn leaks(bytes: &[u8]) -> bool {
    let signature = SIGNATURE.as_bytes();
    bytes
        .windows(signature.len())
        .any(|window| window == signature)
}

#[test]
fn no_reply_event_log_line_or_file_holds_a_signed_url() {
    let log = Log::default();
    let writer = log.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .init();
    let signed = format!("https://cdn.example/blob?signature={SIGNATURE}");
    let cdn = fixtures::serving([(signed.clone(), fixtures::bytes("noise.safetensors"))]);
    let host = Loopback::replay([fixtures::host(), cdn]);
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(host.port()));
    let mut studio = InProcess::new(&root.engine);
    studio.watch_engine();
    let refusal = Fault::Answer(Reply {
        status: 403,
        headers: [("x-requested".to_owned(), signed.clone())].into(),
        body: Some(Body::Text(format!("{signed} has expired"))),
    });
    let mut heard = String::new();

    // It breaks off, is refused in words that quote the URL, sends the wrong
    // bytes, goes on to somewhere insecure, and works.
    let insecure = signed.replace("https", "http");
    for (faults, target, requests, works) in [
        (vec![Fault::Truncate(1000), refusal], &signed, 2, false),
        (vec![Fault::Corrupt], &signed, 1, false),
        (vec![], &insecure, 1, false),
        (vec![], &signed, 1, true),
    ] {
        host.script("cdn.example", faults);
        host.script("weights.example", vec![Fault::redirect(target); requests]);
        let endpoint = EndpointId(fixtures::OPEN.to_owned());
        let reply = studio.request(Request::new(Command::DownloadModel {
            endpoint,
            accept_licences: false,
        }));
        let reply = reply.expect("the download begins");
        heard += &format!("{reply:?} {}", serde_json::to_string(&reply).unwrap());
        loop {
            let event = studio.next_engine_event();
            heard += &format!("{event:?} {}", serde_json::to_string(&event).unwrap());
            let EngineEvent::ModelUpdated { status } = event else {
                panic!("expected ModelUpdated, got {event:?}");
            };
            match status.state {
                ModelState::Downloading { .. } => continue,
                state => assert_eq!(state == ModelState::Downloaded, works, "{status:?}"),
            }
            assert_eq!(status.last_failure.is_none(), works, "{status:?}");
            if let Some(failure) = status.last_failure {
                heard += &failure.to_string();
            }
            break;
        }
    }

    let requests = host.requests();
    let asked = requests
        .iter()
        .any(|request| request.url.as_str() == signed);
    assert!(asked, "the signed URL was used");
    assert!(heard.contains("cdn.example"), "{heard}");
    assert!(!leaks(heard.as_bytes()), "{heard}");
    let logged = log.0.lock().unwrap().clone();
    let heard_http = String::from_utf8_lossy(&logged).contains("hyper");
    assert!(heard_http, "the HTTP client's own records are searched too");
    assert!(!leaks(&logged), "{}", String::from_utf8_lossy(&logged));
    for file in files_under(root.dir()) {
        assert!(!leaks(&std::fs::read(&file).unwrap()), "{}", file.display());
    }
}
