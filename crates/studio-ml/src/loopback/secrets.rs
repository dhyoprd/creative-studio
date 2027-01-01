//! Keeps secrets out of recordings, twice over: the [`Scrubber`] takes them
//! out before a recording is written, and [`scan_recordings`] fails CI if
//! one is checked in all the same.
//!
//! The scrubber replaces what it knows (the keys that were used), what a
//! field's name gives away (an account id, an email address), signed URLs,
//! and every opaque id. The same id gets the same stand-in everywhere, so a
//! Job's id in one answer still matches the URL of the next request.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use regex::{Captures, Regex};
use reqwest::Url;
use serde_json::Value;
use studio_core::ProviderKey;

use super::form::Field;
use super::recording::{Asked, Body, Exchange, Recording, Reply};
use super::server::KEY_HEADERS;

/// What stands in for a secret. Every stand-in starts with it, except those
/// of UUIDs.
const STAND_IN: &str = "scrubbed";
/// The start of what stands in for a UUID, before a number.
const UUID_STAND_IN: &str = "00000000-0000-4000-8000-";

/// The request headers a recording keeps. All others are the client's own
/// business or, like the key, nobody's.
const REQUEST_HEADERS: [&str; 2] = ["content-type", "range"];
/// The answer headers a recording keeps, beside those of the `x-fal-` kind.
const REPLY_HEADERS: [&str; 7] = [
    "accept-ranges",
    "character-cost",
    "content-range",
    "content-type",
    "etag",
    "location",
    "retry-after",
];

/// Query parameters that sign a URL or carry a credential.
const SIGNING: &str = r"(?i)[?&](x-amz-[a-z-]+|x-goog-[a-z-]+|signature|sig|policy|expires|key-pair-id|awsaccesskeyid|googleaccessid|token|access_token|auth|api[_-]?key|key|secret|password)=";

static URLS: LazyLock<Regex> = LazyLock::new(|| regex(r#"https?://[^\s"'<>\\]+"#));
static SIGNED: LazyLock<Regex> = LazyLock::new(|| regex(SIGNING));
static EMAILS: LazyLock<Regex> =
    LazyLock::new(|| regex(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+"));
static UUIDS: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}"));
static RUNS: LazyLock<Regex> = LazyLock::new(|| regex(r"[A-Za-z0-9]{10,}"));

/// Shapes that are secrets wherever they are, each with its name.
static SHAPES: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| {
    vec![
        (
            "a fal key",
            regex(r"(?i)[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}:[0-9a-f]{16,}"),
        ),
        ("a secret key", regex(r"\b[sprx]k[_-][A-Za-z0-9_-]{16,}")),
        (
            "a credential in a header's form",
            regex(
                r"(?i)\b(bearer|basic|key)(\s|%20|\+)+([a-z._~+/:=-]{6,}[0-9]|[a-z._~+/:=-]*[0-9][a-z0-9._~+/:=-]{5,})",
            ),
        ),
        (
            "a JSON Web Token",
            regex(r"eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}"),
        ),
        ("an AWS key id", regex(r"\b(AKIA|ASIA)[0-9A-Z]{16}\b")),
        (
            "a private key",
            regex(r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
        ),
        ("a signed URL", regex(SIGNING)),
    ]
});

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a pattern of our own")
}

/// Whether the field `name` holds something of the user's account.
fn is_personal(name: &str) -> bool {
    const PARTS: [&str; 15] = [
        "account",
        "apikey",
        "customer",
        "email",
        "firstname",
        "keyid",
        "keypreview",
        "lastname",
        "partner",
        "password",
        "phone",
        "referral",
        "secret",
        "username",
        "workspaceid",
    ];
    const WHOLE: [&str; 6] = [
        "nickname",
        "orgid",
        "organizationid",
        "ownerid",
        "picture",
        "teamid",
    ];
    let name: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    PARTS.iter().any(|part| name.contains(part))
        || WHOLE.contains(&name.as_str())
        || name.ends_with("userid")
        || name.ends_with("token")
}

/// Whether `run`, of letters and digits alone, looks like an id or a secret
/// rather than a word.
fn is_opaque(run: &str) -> bool {
    let has = |kind: fn(&u8) -> bool| run.as_bytes().iter().any(kind);
    let (digit, upper, lower) = (
        has(u8::is_ascii_digit),
        has(u8::is_ascii_uppercase),
        has(u8::is_ascii_lowercase),
    );
    digit && ((upper && lower) || ((upper || lower) && run.len() >= 16))
}

/// Takes secrets out of exchanges. It remembers the stand-in of each id, so
/// one scrubber does all the exchanges of a recording.
#[derive(Default)]
pub struct Scrubber {
    /// Text to replace wherever it is, the longest first.
    known: Vec<String>,
    /// Each opaque id's stand-in.
    ids: BTreeMap<String, String>,
}

impl Scrubber {
    /// Knows `keys`, in every form a Provider might repeat one in.
    pub fn new(keys: &[ProviderKey]) -> Scrubber {
        let mut scrubber = Scrubber::default();
        for key in keys {
            let key = key.expose();
            let mut form = Url::parse("https://form.invalid").expect("a URL");
            form.query_pairs_mut().append_pair("", key);
            scrubber.know(form.query().unwrap_or_default().trim_start_matches('='));
            scrubber.know(&BASE64.encode(key));
            scrubber.know(key);
            // fal's keys are an id and a secret.
            for part in key.split(':') {
                scrubber.know(part);
            }
        }
        scrubber
    }

    /// Replaces `text` from now on, unless it is too short to be telling.
    fn know(&mut self, text: &str) {
        if text.len() >= 6 && !self.known.iter().any(|known| known == text) {
            self.known.push(text.to_owned());
            self.known.sort_by_key(|text| std::cmp::Reverse(text.len()));
        }
    }

    /// `exchanges` without their secrets.
    pub fn scrub(&mut self, exchanges: Vec<Exchange>) -> Vec<Exchange> {
        // An account's id may be in a URL as well as in the field that names
        // it, so all the fields come first.
        for exchange in &exchanges {
            for body in [&exchange.request.body, &exchange.response.body] {
                if let Some(Body::Json(json)) = body {
                    self.learn(json);
                }
            }
        }
        exchanges
            .into_iter()
            .map(|exchange| self.exchange(exchange))
            .collect()
    }

    /// Learns the text in the personal fields of `json`.
    fn learn(&mut self, json: &Value) {
        match json {
            Value::Object(fields) => {
                for (name, value) in fields {
                    match value {
                        Value::String(text) if is_personal(name) => self.know(text),
                        Value::Number(number) if is_personal(name) => {
                            self.know(&number.to_string());
                        }
                        _ => self.learn(value),
                    }
                }
            }
            Value::Array(values) => values.iter().for_each(|value| self.learn(value)),
            _ => {}
        }
    }

    fn exchange(&mut self, exchange: Exchange) -> Exchange {
        let Exchange { request, response } = exchange;
        Exchange {
            request: Asked {
                method: request.method,
                url: self.text(&request.url),
                key_header: request.key_header,
                headers: self.headers(request.headers, |name| REQUEST_HEADERS.contains(&name)),
                body: request.body.map(|body| self.body(body)),
            },
            response: Reply {
                status: response.status,
                headers: self.headers(response.headers, |name| {
                    REPLY_HEADERS.contains(&name) || name.starts_with("x-fal-")
                }),
                body: response.body.map(|body| self.body(body)),
            },
        }
    }

    fn headers(
        &mut self,
        headers: BTreeMap<String, String>,
        kept: impl Fn(&str) -> bool,
    ) -> BTreeMap<String, String> {
        headers
            .into_iter()
            .filter(|(name, _)| kept(name) && !KEY_HEADERS.contains(&name.as_str()))
            .map(|(name, value)| (name, self.text(&value)))
            .collect()
    }

    fn body(&mut self, body: Body) -> Body {
        match body {
            Body::Json(json) => Body::Json(self.json(json)),
            Body::Text(text) => Body::Text(self.text(&text)),
            Body::Encoded(what) => Body::Encoded(self.text(&what)),
            Body::Form(fields) => {
                let scrubbed = fields.into_iter().map(|field| Field {
                    name: self.text(&field.name),
                    file_name: field.file_name.map(|name| self.text(&name)),
                    body: self.body(field.body),
                });
                Body::Form(scrubbed.collect())
            }
            // Media, most likely, which can't be changed without breaking it.
            // `find_secrets` still looks into it before it is written.
            Body::Bytes(encoded) => Body::Bytes(encoded),
        }
    }

    fn json(&mut self, json: Value) -> Value {
        match json {
            Value::String(text) => Value::String(self.text(&text)),
            Value::Array(values) => values.into_iter().map(|value| self.json(value)).collect(),
            Value::Object(fields) => fields
                .into_iter()
                .map(|(name, value)| {
                    let value = match value {
                        Value::String(_) if is_personal(&name) => STAND_IN.into(),
                        Value::Number(_) if is_personal(&name) => 0.into(),
                        // Base64 audio payloads (e.g. ElevenLabs speech) can't
                        // be scrubbed as text without corrupting the audio;
                        // `find_secrets` still scans their decoded bytes.
                        Value::String(encoded) if name == "audio_base64" => Value::String(encoded),
                        value => self.json(value),
                    };
                    (self.text(&name), value)
                })
                .collect(),
            other => other,
        }
    }

    fn text(&mut self, text: &str) -> String {
        let mut text = text.to_owned();
        for known in &self.known {
            text = text.replace(known, STAND_IN);
        }
        let text = URLS.replace_all(&text, |url: &Captures| {
            // A signed URL's whole query goes: it is the signature.
            match url[0].split_once('?') {
                Some((path, _)) if SIGNED.is_match(&url[0]) => format!("{path}?{STAND_IN}"),
                _ => url[0].to_owned(),
            }
        });
        let text = EMAILS.replace_all(&text, "scrubbed@example.com");
        let text = UUIDS.replace_all(&text, |id: &Captures| {
            self.stand_in(&id[0], |number| format!("{UUID_STAND_IN}{number:012}"))
        });
        RUNS.replace_all(&text, |run: &Captures| {
            if is_opaque(&run[0]) {
                self.stand_in(&run[0], |number| format!("{STAND_IN}{number:04}"))
            } else {
                run[0].to_owned()
            }
        })
        .into_owned()
    }

    /// The stand-in for `id`, the same each time.
    fn stand_in(&mut self, id: &str, new: impl Fn(usize) -> String) -> String {
        if id.starts_with(UUID_STAND_IN) {
            return id.to_owned();
        }
        let number = self.ids.len() + 1;
        self.ids
            .entry(id.to_owned())
            .or_insert_with(|| new(number))
            .clone()
    }
}

/// What in `recording` looks like a secret, and where. It never quotes what
/// it found, as it ends up in a log.
pub fn find_secrets(recording: &Recording) -> Vec<String> {
    let mut found = Findings::default();
    for (at, exchange) in recording.exchanges.iter().enumerate() {
        let Exchange { request, response } = exchange;
        found.text(&format!("exchange {at}, the URL"), &request.url);
        for (side, headers, body) in [
            ("the request", &request.headers, &request.body),
            ("the answer", &response.headers, &response.body),
        ] {
            let place = format!("exchange {at}, {side}");
            for (name, value) in headers {
                let name = name.to_ascii_lowercase();
                if KEY_HEADERS.contains(&name.as_str()) || name.contains("cookie") {
                    found.add(&place, "a header that holds a credential");
                }
                found.text(&format!("{place}'s header {name}"), value);
            }
            if let Some(body) = body {
                found.body(&place, body);
            }
        }
    }
    found.0
}

/// What was found, each with its place.
#[derive(Default)]
struct Findings(Vec<String>);

impl Findings {
    fn add(&mut self, place: &str, what: &str) {
        self.0.push(format!("{place}: {what}"));
    }

    fn body(&mut self, place: &str, body: &Body) {
        match body {
            Body::Text(text) | Body::Encoded(text) => self.text(place, text),
            Body::Json(json) => self.json(place, json),
            Body::Bytes(encoded) => match BASE64.decode(encoded) {
                // Ids can't be told from the noise of compressed media.
                Ok(bytes) => self.shapes(place, &String::from_utf8_lossy(&bytes)),
                Err(_) => self.add(place, "bytes no one can read"),
            },
            Body::Form(fields) => {
                for (at, field) in fields.iter().enumerate() {
                    let place = format!("{place}'s field {at}");
                    self.text(&place, &field.name);
                    if let Some(name) = &field.file_name {
                        self.text(&place, name);
                    }
                    self.body(&place, &field.body);
                }
            }
        }
    }

    /// Looks for the shapes that are secrets anywhere.
    fn shapes(&mut self, place: &str, text: &str) {
        for (what, shape) in SHAPES.iter() {
            if shape.is_match(text) {
                self.add(place, what);
            }
        }
    }

    /// Looks for those shapes, and for ids that may be somebody's.
    fn text(&mut self, place: &str, text: &str) {
        self.shapes(place, text);
        let mut emails = EMAILS.find_iter(text);
        if emails.any(|email| !email.as_str().ends_with("@example.com")) {
            self.add(place, "an email address");
        }
        let mut uuids = UUIDS.find_iter(text);
        if uuids.any(|id| !id.as_str().starts_with(UUID_STAND_IN)) {
            self.add(place, "a UUID that wasn't scrubbed");
        }
        if RUNS.find_iter(text).any(|run| is_opaque(run.as_str())) {
            self.add(place, "an opaque id or token");
        }
    }

    /// Looks at every name and value in `json`.
    fn json(&mut self, place: &str, json: &Value) {
        match json {
            Value::String(text) => self.text(place, text),
            Value::Array(values) => values.iter().for_each(|value| self.json(place, value)),
            Value::Object(fields) => {
                for (name, value) in fields {
                    self.text(place, name);
                    let bare = match value {
                        Value::String(text) => !text.is_empty() && !text.starts_with(STAND_IN),
                        Value::Number(number) => number.as_i64() != Some(0),
                        _ => false,
                    };
                    let place = format!("{place}, {name}");
                    if is_personal(name) && bare {
                        self.add(&place, "something of an account's");
                    }
                    if name == "audio_base64"
                        && let Value::String(encoded) = value
                    {
                        match BASE64.decode(encoded.trim()) {
                            Ok(bytes) => self.shapes(&place, &String::from_utf8_lossy(&bytes)),
                            Err(_) => self.add(&place, "bytes no one can read"),
                        }
                    } else {
                        self.json(&place, value);
                    }
                }
            }
            _ => {}
        }
    }
}

/// What looks like a secret in the recordings under `folder`, each with its
/// file. A file that isn't a recording counts, as nothing vouches for it;
/// only `README.md` may be there too. Panics if the folder can't be read.
pub fn scan_recordings(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let entries = std::fs::read_dir(folder)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", folder.display()));
    for entry in entries {
        let path = entry.expect("an entry of the folder").path();
        if path.is_dir() {
            found.extend(scan_recordings(&path));
            continue;
        }
        if path.file_name().is_some_and(|name| name == "README.md") {
            continue;
        }
        let recording = std::fs::read(&path)
            .ok()
            .and_then(|json| serde_json::from_slice::<Recording>(&json).ok());
        let secrets = match recording {
            Some(recording) => find_secrets(&recording),
            None => vec!["it is no recording, so nobody can tell".to_owned()],
        };
        let name = path.display();
        found.extend(secrets.into_iter().map(|what| format!("{name}: {what}")));
    }
    found
}
