//! Recorded exchanges with a Provider, as the files in `recordings/` hold
//! them. `recordings/README.md` describes the format for people.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::form::Field;
use super::server::Received;

/// The exchanges of one scenario, in the order they happened.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recording {
    pub source: Source,
    pub exchanges: Vec<Exchange>,
}

/// Where a recording comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Source {
    /// The recorder made it from exchanges with the Provider itself.
    Recorded,
    /// Written by hand from what the Provider's documentation says it
    /// answers. No real key was used.
    Documentation {
        pages: Vec<String>,
        /// The day they were read, such as `2026-12-23`.
        read_on: String,
    },
}

/// One request and its answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exchange {
    pub request: Asked,
    pub response: Reply,
}

/// What a request must be for its answer to be given.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asked {
    pub method: String,
    pub url: String,
    /// The header that carries the Provider Key, without its value. With
    /// none here, a request that brings a key doesn't match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_header: Option<String>,
    /// The headers that change the answer. Other ones are not compared.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Body>,
}

/// An answer, recorded or scripted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub status: u16,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Body>,
}

/// A body, in the most readable form that keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Body {
    Json(Value),
    Text(String),
    /// Anything else, in Base64.
    Bytes(String),
    /// Media that this machine's encoder made to be sent, which another one's
    /// may make a little differently. These are words for what it is, and any
    /// bytes match them.
    Encoded(String),
    /// A form that is sent, whose boundary is another one each time.
    Form(Vec<Field>),
}

impl Body {
    /// `bytes` in the form that suits them, or none if there are none.
    pub fn of(bytes: &[u8]) -> Option<Body> {
        if bytes.is_empty() {
            return None;
        }
        Some(match std::str::from_utf8(bytes) {
            Ok(text) => match serde_json::from_str(text) {
                Ok(json) => Body::Json(json),
                Err(_) => Body::Text(text.to_owned()),
            },
            Err(_) => Body::Bytes(BASE64.encode(bytes)),
        })
    }

    pub fn bytes(&self) -> Vec<u8> {
        match self {
            Body::Json(json) => json.to_string().into_bytes(),
            Body::Text(text) => text.clone().into_bytes(),
            Body::Bytes(encoded) => BASE64
                .decode(encoded)
                .expect("a recording's bytes are Base64"),
            Body::Encoded(what) => panic!("the recording doesn't hold {what}"),
            Body::Form(_) => panic!("only requests are forms"),
        }
    }

    /// Whether it stands for `bytes`, which aren't a form.
    pub(super) fn is(&self, bytes: &[u8]) -> bool {
        match self {
            Body::Encoded(_) => !bytes.is_empty(),
            _ => Body::of(bytes).as_ref() == Some(self),
        }
    }
}

impl Recording {
    /// The folder the recordings are checked in to.
    pub fn folder() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("recordings")
    }

    /// The checked-in recording `name`, such as `fal/key_works`. Panics if
    /// there is none that can be read.
    pub fn load(name: &str) -> Recording {
        let file = Recording::folder().join(format!("{name}.json"));
        let text = std::fs::read_to_string(&file)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", file.display()));
        serde_json::from_str(&text)
            .unwrap_or_else(|error| panic!("{} is no recording: {error}", file.display()))
    }

    /// Writes this as the recording `name` in `folder`.
    pub fn save(&self, folder: &Path, name: &str) -> std::io::Result<()> {
        let file = folder.join(format!("{name}.json"));
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)? + "\n";
        std::fs::write(file, json)
    }
}

impl Asked {
    /// Whether `received` is this request.
    pub(super) fn matches(&self, received: &Received) -> bool {
        self.method == received.method
            && Url::parse(&self.url).is_ok_and(|url| same_url(&url, &received.url))
            && self.key_header.as_deref() == received.key_header()
            && self
                .headers
                .iter()
                .all(|(name, value)| received.header(name) == Some(value))
            && match &self.body {
                None => received.body.is_empty(),
                Some(Body::Form(fields)) => received.form().is_some_and(|sent| {
                    sent.len() == fields.len()
                        && fields.iter().zip(&sent).all(|(field, sent)| field.is(sent))
                }),
                Some(body) => body.is(&received.body),
            }
    }
}

/// Whether the two are one URL, however their queries are ordered.
fn same_url(one: &Url, other: &Url) -> bool {
    let query = |url: &Url| {
        let mut pairs: Vec<_> = url.query_pairs().into_owned().collect();
        pairs.sort();
        pairs
    };
    one.origin() == other.origin() && one.path() == other.path() && query(one) == query(other)
}
