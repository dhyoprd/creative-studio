//! What keeps secrets out of the recordings: the recorder's scrubbing, tried
//! on made-up exchanges full of made-up secrets, and the search CI runs over
//! what is checked in, tried on planted ones.
#![cfg(feature = "test-provider")]

use std::collections::BTreeMap;

use reqwest::Method;
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use serde_json::{Value, json};
use studio_core::ProviderKey;
use studio_ml::ProvidersConfig;
use studio_ml::http::{Call, Form, Http, KeyHeader};
use studio_ml::loopback::{
    Asked, Body, Exchange, Fault, Field, Loopback, RecordError, Recorder, Recording, Reply, Source,
    find_secrets, scan_recordings,
};

/// This is the check CI makes. It fails if anything checked in under
/// `recordings/` is shaped like a key, an account id or a signed URL.
#[test]
fn nothing_checked_in_looks_like_a_secret() {
    let found = scan_recordings(&Recording::folder());

    assert!(found.is_empty(), "{found:#?}");
}

/// Secrets of every kind the Providers use, none of them real. They are put
/// together here, so that no secret scanner takes this file for a leak.
fn secrets() -> Vec<(&'static str, String)> {
    let hex = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
    let uuid = "3f2b8c1d-9e4a-4b7c-8d6e-5f0a1b2c3d4e";
    vec![
        ("a fal key", format!("{uuid}:{hex}")),
        ("an ElevenLabs key", format!("{}_{hex}{}", "sk", &hex[..16])),
        ("an old ElevenLabs key", hex.to_owned()),
        ("a header's value", format!("{} abcdef0123-xyz", "Bearer")),
        ("an account id", uuid.to_owned()),
        ("an email address", ["ana", "studio.example.org"].join("@")),
        (
            "a signed URL",
            format!("https://files.example/a.png?X-Amz-{}=0f1e2d", "Signature"),
        ),
        (
            "a signed URL of another kind",
            "https://files.example/a.png?Expires=1&sig=abc".to_owned(),
        ),
        (
            "a JSON Web Token",
            format!("{}.{}.c2ln", "eyJhbGciOiJIUzI1NiJ9", "eyJzdWIiOiJhbmEifQ"),
        ),
        ("an AWS key id", format!("{}IOSFODNN7EXAMPLE", "AKIA")),
    ]
}

fn form(name: &str, file_name: Option<&str>, text: &str) -> Body {
    Body::Form(vec![Field {
        name: name.to_owned(),
        file_name: file_name.map(str::to_owned),
        body: Body::Text(text.to_owned()),
    }])
}

fn planted_in(place: &str, secret: &str) -> Recording {
    let mut recording = Recording::load("fal/key_works");
    let exchange = &mut recording.exchanges[0];
    match place {
        "the URL" => exchange.request.url = format!("https://api.fal.ai/v1/{secret}"),
        "a request header" => {
            let header = ("range".to_owned(), secret.to_owned());
            exchange.request.headers.extend([header]);
        }
        "an answer header" => {
            let header = ("x-fal-request-id".to_owned(), secret.to_owned());
            exchange.response.headers.extend([header]);
        }
        "JSON" => {
            exchange.response.body = Some(Body::Json(json!({ "a": [{ "b": secret }] })));
        }
        "a JSON name" => {
            exchange.response.body = Some(Body::Json(json!({ secret: true })));
        }
        "text" => exchange.response.body = Some(Body::Text(format!("so: {secret}."))),
        "a form's text" => exchange.request.body = Some(form("name", None, secret)),
        "a form's field" => exchange.request.body = Some(form(secret, None, "Ada")),
        "a form's file" => exchange.request.body = Some(form("files", Some(secret), "a sound")),
        other => panic!("no such place: {other}"),
    }
    recording
}

#[test]
fn a_secret_checked_in_anywhere_in_a_recording_is_found_and_not_quoted() {
    for (what, secret) in secrets() {
        for place in [
            "the URL",
            "a request header",
            "an answer header",
            "JSON",
            "a JSON name",
            "text",
            "a form's text",
            "a form's field",
            "a form's file",
        ] {
            let folder = tempfile::tempdir().unwrap();
            let recording = planted_in(place, &secret);
            recording.save(folder.path(), "fal/planted").unwrap();

            let found = scan_recordings(folder.path());

            assert!(!found.is_empty(), "{what} in {place}");
            assert!(!found.concat().contains(&secret), "{found:?}");
        }
    }
}

#[test]
fn what_gives_itself_away_by_its_name_alone_is_found() {
    for field in [
        "user_id",
        "workspace_id",
        "first_name",
        "xi_api_key_preview",
    ] {
        for value in [json!("Ana"), json!(1234)] {
            let mut recording = Recording::load("fal/key_works");
            let mut body = json!({});
            body[field] = value;
            recording.exchanges[0].response.body = Some(Body::Json(body));

            assert!(!find_secrets(&recording).is_empty(), "{field}");
        }
    }
    let mut recording = Recording::load("fal/key_works");
    let header = ("Authorization".to_owned(), "x".to_owned());
    recording.exchanges[0].request.headers.extend([header]);
    assert!(!find_secrets(&recording).is_empty(), "a key's header");
}

#[test]
fn a_file_nobody_can_read_as_a_recording_is_not_vouched_for() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("notes.txt"), "nothing here").unwrap();

    assert_eq!(scan_recordings(folder.path()).len(), 1);
}

const FAL_KEY: &str = "6d1c2b3a-7e8f-4a5b-9c0d-1e2f3a4b5c6d:a1b2c3d4e5f60718293a4b5c6d7e8f90";
const JOB: &str = "764cabcf-b745-4b3e-ae38-1200304cf45b";
const ACCOUNT: &str = "acct-ana-7";

/// A made-up Provider that puts secrets everywhere one could.
fn careless_vendor() -> Loopback {
    let submit = Exchange {
        request: Asked {
            method: "POST".to_owned(),
            url: format!("https://queue.vendor.example/{ACCOUNT}/jobs?api_key={FAL_KEY}"),
            key_header: Some("authorization".to_owned()),
            headers: BTreeMap::new(),
            body: Some(Body::Json(json!({ "prompt": "a cat", "owner": FAL_KEY }))),
        },
        response: Reply {
            status: 200,
            headers: BTreeMap::from([
                ("content-type".to_owned(), "application/json".to_owned()),
                ("set-cookie".to_owned(), "session=0123".to_owned()),
                ("x-account".to_owned(), ACCOUNT.to_owned()),
                ("x-fal-request-id".to_owned(), JOB.to_owned()),
            ]),
            body: Some(Body::Json(json!({
                "request_id": JOB,
                "status_url": format!("https://queue.vendor.example/jobs/{JOB}"),
                "account": { "user_id": ACCOUNT, "email": "ana@studio.example.org", "seat": 7 },
                "you_sent": format!("Key {FAL_KEY}"),
            }))),
        },
    };
    let poll = Exchange {
        request: Asked {
            method: "GET".to_owned(),
            url: format!("https://queue.vendor.example/jobs/{JOB}"),
            key_header: Some("authorization".to_owned()),
            headers: BTreeMap::new(),
            body: None,
        },
        response: Reply {
            status: 200,
            headers: BTreeMap::new(),
            body: Some(Body::Json(json!({
                "url": "https://files.example/Zx81kPq02LmN/out.png?X-Amz-Credential=AKIAIOSFODNN7EXAMPLE&X-Amz-Signature=0f1e2d3c",
                "by": ACCOUNT,
                "tier": "starter",
            }))),
        },
    };
    let upload = Exchange {
        request: Asked {
            method: "POST".to_owned(),
            url: "https://queue.vendor.example/files".to_owned(),
            key_header: Some("authorization".to_owned()),
            headers: BTreeMap::new(),
            body: Some(Body::Form(vec![
                Field {
                    name: "name".to_owned(),
                    file_name: None,
                    body: Body::Text(format!("Ada for {FAL_KEY}")),
                },
                Field {
                    name: "files".to_owned(),
                    file_name: Some(format!("{JOB}.wav")),
                    body: Body::Encoded("a sound".to_owned()),
                },
            ])),
        },
        response: Reply {
            status: 200,
            headers: BTreeMap::new(),
            body: Some(Body::Json(json!({ "stored": true }))),
        },
    };
    Loopback::replay([Recording {
        source: Source::Recorded,
        exchanges: vec![submit, poll, upload],
    }])
}

/// Sends a submission and a poll through `recorder`, as an adapter would.
fn talk_through(recorder: &Recorder) {
    let config = looped_to(recorder.port());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let header = KeyHeader {
        name: "authorization",
        scheme: "Key ",
    };
    let key = || ProviderKey::parse(FAL_KEY).unwrap();
    let submit = Call::new(
        Method::POST,
        &format!("https://queue.vendor.example/{ACCOUNT}/jobs?api_key={FAL_KEY}"),
    )
    .unwrap()
    .key(header, key())
    .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
    .header(
        HeaderName::from_static("x-session"),
        HeaderValue::from_static("0123"),
    )
    .body(
        json!({ "prompt": "a cat", "owner": FAL_KEY })
            .to_string()
            .into_bytes(),
    );
    let poll = Call::get(&format!("https://queue.vendor.example/jobs/{JOB}"))
        .unwrap()
        .key(header, key());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sound");
    std::fs::write(&file, ACCOUNT).unwrap();
    let form = Form::default().text("name", &format!("Ada for {FAL_KEY}"));
    let form = form.file("files", &format!("{JOB}.wav"), file, ACCOUNT.len() as u64);
    let upload = Call::new(Method::POST, "https://queue.vendor.example/files");
    let upload = upload.unwrap().key(header, key()).form(form);
    runtime.block_on(async {
        let http = Http::new(&config);
        let _ = http.send(&submit).await;
        let _ = http.send(&poll).await;
        let _ = http.send(&upload).await;
    });
}

fn looped_to(port: u16) -> ProvidersConfig {
    ProvidersConfig {
        loopback_port: Some(port),
        ..ProvidersConfig::default()
    }
}

#[test]
fn the_recorder_leaves_out_every_secret_and_keeps_what_a_replay_needs() {
    let vendor = careless_vendor();
    let recorder = Recorder::start(&looped_to(vendor.port())).unwrap();
    talk_through(&recorder);

    let recording = recorder
        .take(&[ProviderKey::parse(FAL_KEY).unwrap()])
        .unwrap();

    let written = serde_json::to_string_pretty(&recording).unwrap();
    let (id, secret) = FAL_KEY.split_once(':').unwrap();
    for gone in [
        id,
        secret,
        ACCOUNT,
        "ana@",
        JOB,
        "session",
        "cookie",
        "x-account",
        "X-Amz",
        "AKIA",
        "Zx81kPq02LmN",
    ] {
        assert!(!written.contains(gone), "{gone} in {written}");
    }
    assert_eq!(recording.source, Source::Recorded);
    let [submit, poll, upload] = &recording.exchanges[..] else {
        panic!("three exchanges: {written}");
    };
    let Some(Body::Form(fields)) = &upload.request.body else {
        panic!("a form: {written}");
    };
    let names = fields.iter().map(|field| &*field.name);
    assert_eq!(Vec::from_iter(names), ["name", "files"]);
    assert_eq!(submit.request.key_header.as_deref(), Some("authorization"));
    let Some(Body::Json(answer)) = &submit.response.body else {
        panic!("a JSON answer: {written}");
    };
    assert_eq!(answer["status_url"], poll.request.url, "still the same Job");
    let Some(Body::Json(status)) = &poll.response.body else {
        panic!("a JSON answer: {written}");
    };
    assert_eq!(status["tier"], "starter", "what is nobody's stays");
    let Some(Body::Json(sent)) = &submit.request.body else {
        panic!("a JSON request: {written}");
    };
    assert_eq!(sent["prompt"], "a cat");
}

/// A key of no known shape is known all the same, being the one that was
/// used. One the recorder wasn't told of is caught by its shape.
#[test]
fn a_secret_that_scrubbing_missed_stops_the_recording() {
    let vendor = careless_vendor();
    let recorder = Recorder::start(&looped_to(vendor.port())).unwrap();
    let pem = format!("-----BEGIN {} KEY-----", "PRIVATE");
    vendor.script(
        "/jobs/",
        [Fault::Answer(Reply {
            status: 200,
            headers: BTreeMap::new(),
            body: Some(Body::Text(pem)),
        })],
    );
    talk_through(&recorder);

    let refused = recorder.take(&[ProviderKey::parse(FAL_KEY).unwrap()]);

    let Err(RecordError::Secrets(found)) = refused else {
        panic!("expected Secrets, got {refused:?}");
    };
    assert_eq!(found, ["exchange 1, the answer: a private key"]);
}

#[test]
fn an_exchange_that_failed_is_never_part_of_a_recording() {
    let recorder = Recorder::start(&looped_to(Loopback::nobody())).unwrap();
    talk_through(&recorder);

    let refused = recorder.take(&[]);

    assert!(matches!(refused, Err(RecordError::Host(_))), "{refused:?}");
}

#[test]
fn media_in_an_answer_is_kept_byte_for_byte() {
    let png = [0x89, b'P', b'N', b'G', 0, 0xff, 0xfe];

    let body = Body::of(&png).unwrap();

    assert!(matches!(body, Body::Bytes(_)));
    assert_eq!(body.bytes(), png);
    assert_eq!(Body::of(b""), None);
    assert_eq!(
        Body::of(br#"{"a":1}"#),
        Some(Body::Json(json!({ "a": 1 }) as Value))
    );
}
