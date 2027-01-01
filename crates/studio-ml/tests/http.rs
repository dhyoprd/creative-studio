//! The shared HTTP client against the loopback server: what it sends again
//! and what it doesn't, how each failure is reported, and where a Provider
//! Key may go. Only a build with the test feature can be pointed at the
//! server, so these tests need it, as a workspace test run has.
#![cfg(feature = "test-provider")]

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use reqwest::Method;
use serde_json::json;
use studio_core::ProviderKey;
use studio_ml::ProvidersConfig;
use studio_ml::http::{Answer, Call, Form, Http, HttpError, KeyHeader};
use studio_ml::loopback::{
    Asked, Body, Exchange, Fault, Field, Loopback, Recording, Reply, Sent, Source,
};

const KEY: &str = "not-a-real-key-4f1c9b";
const HEADER: KeyHeader = KeyHeader {
    name: "xi-api-key",
    scheme: "",
};

/// The server's answer to `method` at `url`, with a key if `keyed`.
fn exchange(method: &str, url: &str, keyed: bool) -> Exchange {
    Exchange {
        request: Asked {
            method: method.to_owned(),
            url: url.to_owned(),
            key_header: keyed.then(|| HEADER.name.to_owned()),
            headers: BTreeMap::new(),
            body: None,
        },
        response: Reply {
            status: 200,
            headers: BTreeMap::new(),
            body: Some(Body::Json(json!({ "from": url }))),
        },
    }
}

const PLACE: &str = "https://vendor.example/v1/things?page=2";

/// A server with the thing at [`PLACE`], to read or to submit with a key.
fn vendor() -> Loopback {
    serving(vec![
        exchange("GET", PLACE, true),
        exchange("POST", PLACE, true),
    ])
}

fn serving(exchanges: Vec<Exchange>) -> Loopback {
    Loopback::replay([Recording {
        source: Source::Recorded,
        exchanges,
    }])
}

fn send_to(port: u16, call: &Call) -> Result<Answer, HttpError> {
    let config = ProvidersConfig {
        loopback_port: Some(port),
        ..ProvidersConfig::default()
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(Http::new(&config).send(call))
}

fn send(vendor: &Loopback, call: &Call) -> Result<Answer, HttpError> {
    send_to(vendor.port(), call)
}

fn keyed(method: Method) -> Call {
    Call::new(method, PLACE)
        .unwrap()
        .key(HEADER, ProviderKey::parse(KEY).unwrap())
}

fn read() -> Call {
    keyed(Method::GET)
}

fn submit() -> Call {
    keyed(Method::POST)
}

fn refused_with(status: u16) -> Fault {
    Fault::status(status, [])
}

#[test]
fn an_answer_comes_whole_and_the_key_goes_in_its_header() {
    let vendor = vendor();

    let answer = send(&vendor, &read()).unwrap();

    assert_eq!(answer.status, 200);
    let body: serde_json::Value = serde_json::from_slice(&answer.body).unwrap();
    assert_eq!(body, json!({ "from": PLACE }));
    let [request] = &vendor.requests()[..] else {
        panic!("one request")
    };
    assert_eq!(request.header(HEADER.name), Some(KEY));
    assert_eq!(request.url.as_str(), PLACE);
}

#[test]
fn a_read_is_sent_again_after_a_failure_that_may_pass() {
    for fault in [
        Fault::busy(0),
        refused_with(502),
        refused_with(503),
        refused_with(504),
        Fault::Drop,
        Fault::Truncate(3),
    ] {
        let vendor = vendor();
        vendor.script("", [fault.clone(), fault.clone()]);

        let answer = send(&vendor, &read());

        assert!(answer.is_ok(), "{fault:?}: {answer:?}");
        assert_eq!(vendor.requests().len(), 3, "{fault:?}");
    }
}

#[test]
fn a_read_is_given_up_after_three_attempts() {
    let vendor = vendor();
    vendor.script("", vec![refused_with(503); 5]);

    let error = send(&vendor, &read()).unwrap_err();

    assert!(
        matches!(&error, HttpError::Refused(refusal) if refusal.status == 503),
        "{error:?}"
    );
    assert_eq!(vendor.requests().len(), 3);
}

#[test]
fn a_refusal_that_would_be_the_same_again_is_not_repeated() {
    for status in [400, 401, 402, 403, 404, 422, 500] {
        let vendor = vendor();
        vendor.script("", [refused_with(status)]);

        let error = send(&vendor, &read()).unwrap_err();

        assert!(
            matches!(&error, HttpError::Refused(refusal) if refusal.status == status),
            "{error:?}"
        );
        assert_eq!(vendor.requests().len(), 1, "{status}");
    }
}

/// Another submission could be another Job, and another bill.
#[test]
fn a_submission_whose_answer_is_lost_is_never_sent_again() {
    for fault in [
        Fault::Drop,
        Fault::Truncate(3),
        refused_with(503),
        refused_with(504),
    ] {
        let vendor = vendor();
        vendor.script("", [fault.clone()]);

        let answer = send(&vendor, &submit());

        let expected = match fault {
            Fault::Answer(_) => matches!(answer, Err(HttpError::Refused(_))),
            _ => matches!(answer, Err(HttpError::Unanswered { .. })),
        };
        assert!(expected, "{fault:?}: {answer:?}");
        assert_eq!(vendor.requests().len(), 1, "{fault:?}");
    }
}

#[test]
fn a_submission_the_vendor_was_too_busy_for_is_sent_again() {
    let vendor = vendor();
    vendor.script("", [Fault::busy(0)]);

    assert!(send(&vendor, &submit()).is_ok());

    assert_eq!(vendor.requests().len(), 2);
}

#[test]
fn a_vendor_nobody_can_connect_to_certainly_got_nothing() {
    let error = send_to(Loopback::nobody(), &submit()).unwrap_err();

    let expected = HttpError::Unreachable {
        host: "vendor.example".to_owned(),
        reason: "it refused the connection",
    };
    assert_eq!(error, expected);
}

#[test]
fn a_short_retry_after_is_waited_out_and_a_long_one_is_the_callers() {
    let vendor = vendor();
    vendor.script("", [Fault::busy(1)]);
    let began = Instant::now();

    assert!(send(&vendor, &read()).is_ok());

    assert!(began.elapsed() >= Duration::from_secs(1));

    vendor.script("", [Fault::busy(3600)]);
    let error = send(&vendor, &read()).unwrap_err();
    let HttpError::Refused(refusal) = error else {
        panic!("expected Refused, got {error:?}");
    };
    assert_eq!(refusal.retry_after, Some(Duration::from_secs(3600)));
    assert_eq!(vendor.requests().len(), 3, "it wasn't sent again");
}

#[test]
fn a_call_gives_up_in_time_whatever_the_vendor_does() {
    let vendor = vendor();
    vendor.script("", [Fault::Delay(Duration::from_secs(3))]);
    let began = Instant::now();

    let error = send(&vendor, &read().timeout(Duration::from_millis(300))).unwrap_err();

    assert!(began.elapsed() < Duration::from_secs(3));
    let expected = HttpError::Unanswered {
        host: "vendor.example".to_owned(),
        reason: "it took too long",
    };
    assert_eq!(error, expected);
}

/// The deadline passes while it waits to try again, so what is reported is
/// the answer it did get.
#[test]
fn a_call_with_no_time_to_try_again_reports_the_last_failure() {
    let vendor = vendor();
    vendor.script("", [Fault::busy(4)]);

    let error = send(&vendor, &submit().timeout(Duration::from_secs(2))).unwrap_err();

    assert!(matches!(error, HttpError::Refused(_)), "{error:?}");
}

#[test]
fn an_answer_longer_than_the_call_takes_is_refused() {
    let vendor = vendor();

    let error = send(&vendor, &read().limit(4)).unwrap_err();

    let expected = HttpError::TooLong {
        host: "vendor.example".to_owned(),
        limit: 4,
    };
    assert_eq!(error, expected);
}

/// The client can't tell, so whoever knows what the body should be has to.
/// More than is read of it at a time, and again after a failure that may
/// pass.
#[test]
fn a_file_is_sent_whole_with_its_length_and_again_if_need_be() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("large");
    let bytes: Vec<u8> = (0..300_001_u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&file, &bytes).unwrap();
    let mut wanted = exchange("PUT", PLACE, false);
    wanted.request.body = Body::of(&bytes);
    let vendor = serving(vec![wanted]);
    vendor.script(PLACE, [refused_with(503)]);

    let call = Call::new(Method::PUT, PLACE).unwrap();
    let answer = send(&vendor, &call.file(file, bytes.len() as u64));

    assert_eq!(answer.unwrap().status, 200);
    let sent = vendor.requests();
    assert_eq!(sent.len(), 2);
    for request in sent {
        assert_eq!(request.header("content-length"), Some("300001"));
        assert!(request.body == bytes);
    }
}

#[test]
fn a_form_arrives_as_its_fields_and_files_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sound");
    // What looks like the end of a field is none.
    let bytes = b"\r\n--studio\r\n\r\n\0\xff--".repeat(40_000);
    std::fs::write(&file, &bytes).unwrap();
    let text = "Zoë says:\r\n\r\n\"no\"; name=\"other\"";
    let mut wanted = exchange("POST", PLACE, true);
    wanted.request.body = Some(Body::Form(vec![
        Field {
            name: "name".to_owned(),
            file_name: None,
            body: Body::Text(text.to_owned()),
        },
        Field {
            name: "files".to_owned(),
            file_name: Some("sound.wav".to_owned()),
            body: Body::Encoded("a sound".to_owned()),
        },
    ]));
    let vendor = serving(vec![wanted]);
    vendor.script(PLACE, [Fault::busy(0)]);

    let form = Form::default().text("name", text);
    let form = form.file("files", "sound.wav", file, bytes.len() as u64);
    let answer = send(&vendor, &submit().form(form));

    assert_eq!(answer.unwrap().status, 200);
    let sent = vendor.requests();
    assert_eq!(sent.len(), 2);
    let expected = [
        Sent {
            name: "name".to_owned(),
            file_name: None,
            bytes: text.as_bytes().to_vec(),
        },
        Sent {
            name: "files".to_owned(),
            file_name: Some("sound.wav".to_owned()),
            bytes,
        },
    ];
    for request in sent {
        assert_eq!(
            request.header("content-length"),
            Some(&*request.body.len().to_string())
        );
        assert!(request.form().unwrap() == expected);
    }
}

#[test]
fn a_file_that_is_gone_or_shorter_by_now_is_never_taken_for_sent() {
    let vendor = serving(vec![exchange("PUT", PLACE, false)]);
    let dir = tempfile::tempdir().unwrap();
    let short = dir.path().join("short");
    std::fs::write(&short, b"less").unwrap();

    for file in [short, dir.path().join("gone")] {
        let call = Call::new(Method::PUT, PLACE).unwrap().file(file, 100);

        let failed = send(&vendor, &call.timeout(Duration::from_secs(3)));

        assert!(
            matches!(failed, Err(HttpError::Unanswered { .. })),
            "{failed:?}"
        );
    }
    assert!(vendor.requests().is_empty(), "none arrived whole");
}

#[test]
fn a_corrupted_body_arrives_as_it_was_sent() {
    let vendor = vendor();
    let sound = send(&vendor, &read()).unwrap().body;
    vendor.script("", [Fault::Corrupt]);

    let corrupted = send(&vendor, &read()).unwrap().body;

    assert_eq!(corrupted.len(), sound.len());
    assert_ne!(corrupted, sound);
}

#[test]
fn a_key_follows_a_redirect_only_on_its_own_host() {
    let moved = "https://vendor.example/v2/things";
    let vendor = serving(vec![
        exchange("GET", PLACE, true),
        exchange("GET", moved, true),
    ]);
    vendor.script("/v1/", [Fault::redirect(moved)]);
    assert!(send(&vendor, &read()).is_ok());

    for elsewhere in [
        "https://elsewhere.example/v2/things",
        "https://vendor.example:8443/v2/things",
        "https://vendor.example.evil.example/v2/things",
        "http://vendor.example/v2/things",
        "//elsewhere.example/v2/things",
    ] {
        let before = vendor.requests().len();
        vendor.script("/v1/", [Fault::redirect(elsewhere)]);

        let error = send(&vendor, &read()).unwrap_err();

        let expected = HttpError::Redirected {
            host: "vendor.example".to_owned(),
        };
        assert_eq!(error, expected, "{elsewhere}");
        assert_eq!(vendor.requests().len(), before + 1, "nothing went there");
    }
}

#[test]
fn a_submission_follows_no_redirect() {
    let vendor = vendor();
    vendor.script("", [Fault::redirect(PLACE)]);

    let error = send(&vendor, &submit()).unwrap_err();

    assert!(matches!(error, HttpError::Redirected { .. }), "{error:?}");
    assert_eq!(vendor.requests().len(), 1);
}

#[test]
fn a_download_without_a_key_follows_a_few_redirects_over_https() {
    let file = "https://files.example/thing.png";
    let vendor = serving(vec![
        exchange("GET", PLACE, false),
        exchange("GET", file, false),
    ]);
    let download = Call::get(PLACE).unwrap();
    vendor.script("", [Fault::redirect(file)]);
    assert!(send(&vendor, &download).is_ok());

    vendor.script("", [Fault::redirect("http://files.example/thing.png")]);
    let error = send(&vendor, &download).unwrap_err();
    assert!(matches!(error, HttpError::Redirected { .. }), "{error:?}");

    let before = vendor.requests().len();
    vendor.script("", vec![Fault::redirect(PLACE); 20]);
    let error = send(&vendor, &download).unwrap_err();
    assert!(matches!(error, HttpError::Redirected { .. }), "{error:?}");
    assert_eq!(vendor.requests().len(), before + 6);
}

/// Opens `call` and reads its body, as much as comes of it.
fn open(vendor: &Loopback, call: &Call) -> (Vec<u8>, Result<u16, HttpError>) {
    let config = ProvidersConfig {
        loopback_port: Some(vendor.port()),
        ..ProvidersConfig::default()
    };
    let mut body = Vec::new();
    let read = async {
        let mut opened = Http::new(&config).open(call).await?;
        while let Some(chunk) = opened.chunk().await? {
            body.extend_from_slice(&chunk);
        }
        Ok(opened.status)
    };
    let read = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(read);
    (body, read)
}

const FILE: &str = "https://files.example/large";

/// A server with a file larger than an answer may be, which serves parts.
fn file_host() -> (Loopback, Vec<u8>) {
    let file: Vec<u8> = (0..5_u32 << 20).map(|at| (at >> 7) as u8).collect();
    let mut whole = exchange("GET", FILE, false);
    whole.response.headers = [("accept-ranges", "bytes"), ("etag", "\"one\"")]
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .into();
    whole.response.body = Body::of(&file);
    (serving(vec![whole]), file)
}

#[test]
fn an_opened_answer_may_be_longer_than_one_held_in_memory() {
    let (host, file) = file_host();
    let call = Call::get(FILE).unwrap();
    assert!(matches!(send(&host, &call), Err(HttpError::TooLong { .. })));

    let (body, read) = open(&host, &call);

    assert_eq!(read, Ok(200));
    assert!(body == file, "the whole file came");
}

#[test]
fn an_answer_is_opened_again_until_it_begins_and_then_it_is_the_callers() {
    let (host, _) = file_host();
    let call = Call::get(FILE).unwrap();
    host.script("", [Fault::busy(0), Fault::Drop, Fault::Truncate(1000)]);

    let (body, read) = open(&host, &call);

    assert_eq!(body.len(), 1000);
    assert!(
        matches!(read, Err(HttpError::Unanswered { .. })),
        "{read:?}"
    );
    assert_eq!(host.requests().len(), 3);

    host.script("", [refused_with(404)]);
    let (_, read) = open(&host, &call);
    assert!(matches!(read, Err(HttpError::Refused(_))), "{read:?}");
}

/// What the stand-in for a file host does, which downloads rely on.
#[test]
fn a_part_of_a_file_is_served_unless_the_file_is_another_by_now() {
    let (host, file) = file_host();
    let part = |range: &str, etag: &str| {
        Call::get(FILE)
            .unwrap()
            .header(reqwest::header::RANGE, range.parse().unwrap())
            .header(reqwest::header::IF_RANGE, etag.parse().unwrap())
    };

    let (body, read) = open(&host, &part("bytes=5000000-", "\"one\""));
    assert_eq!(read, Ok(206));
    assert!(body == file[5_000_000..]);

    let (body, read) = open(&host, &part("bytes=5000000-", "\"another\""));
    assert_eq!(read, Ok(200));
    assert_eq!(body.len(), file.len());

    let (_, read) = open(&host, &part("bytes=9000000-", "\"one\""));
    let Err(HttpError::Refused(refusal)) = read else {
        panic!("expected Refused, got {read:?}");
    };
    assert_eq!(refusal.status, 416);
}

#[test]
fn no_error_repeats_the_key_or_a_signed_url() {
    let signed = format!("https://vendor.example/v1/things?sig={KEY}");
    let quoting = Reply {
        status: 401,
        headers: BTreeMap::new(),
        body: Some(Body::Text(format!("bad key {KEY}"))),
    };
    let redirect = Fault::redirect(&format!("https://elsewhere.example/?key={KEY}"));
    let unreachable = Fault::redirect(&format!("http://{KEY}.example/"));
    for fault in [Fault::Answer(quoting), redirect, unreachable, Fault::Drop] {
        let vendor = serving(vec![exchange("POST", &signed, true)]);
        vendor.script("", [fault.clone()]);
        let call = Call::new(Method::POST, &signed)
            .unwrap()
            .key(HEADER, ProviderKey::parse(KEY).unwrap());

        let error = send(&vendor, &call).unwrap_err();

        let said = format!("{error} {error:?} {call:?}");
        assert!(!said.contains(KEY), "{fault:?}: {said}");
        if let HttpError::Refused(refusal) = error {
            assert_eq!(refusal.body, "bad key [Provider Key]");
        }
    }
}

#[test]
#[should_panic(expected = "no recording matches these requests")]
fn a_request_no_recording_matches_fails_the_test() {
    let vendor = vendor();
    let _ = send(
        &vendor,
        &Call::get("https://vendor.example/v1/other").unwrap(),
    );
}

#[test]
#[should_panic(expected = "no recording matches these requests")]
fn a_key_where_the_recording_has_none_fails_the_test() {
    let vendor = serving(vec![exchange("GET", PLACE, false)]);
    let _ = send(&vendor, &read());
}

#[test]
fn exchanges_for_one_request_are_replayed_in_order_and_the_last_one_again() {
    let status = |status: &str| Exchange {
        response: Reply {
            status: 200,
            headers: BTreeMap::new(),
            body: Some(Body::Text(status.to_owned())),
        },
        ..exchange("GET", PLACE, true)
    };
    let vendor = serving(vec![status("queued"), status("done")]);

    let answers: Vec<_> = (0..3)
        .map(|_| send(&vendor, &read()).unwrap().body)
        .collect();

    assert_eq!(answers, [&b"queued"[..], b"done", b"done"]);
}
