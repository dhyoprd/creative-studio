//! Bodies of `multipart/form-data`, as they are received and as recordings
//! hold them.

use serde::{Deserialize, Serialize};

use super::recording::Body;
use super::server::Received;

/// A field of a form that was received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub name: String,
    /// What it is called, if it is a file.
    pub file_name: Option<String>,
    pub bytes: Vec<u8>,
}

/// A field of a form in a recording.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    pub body: Body,
}

impl Field {
    pub(super) fn is(&self, sent: &Sent) -> bool {
        let named = (&self.name, &self.file_name) == (&sent.name, &sent.file_name);
        named && self.body.is(&sent.bytes)
    }

    /// `sent` as a recording holds it. A file isn't kept: it is the user's.
    pub(super) fn of(sent: Sent) -> Field {
        let body = match &sent.file_name {
            Some(_) => Body::Encoded(format!("a file of {} bytes", sent.bytes.len())),
            None => Body::of(&sent.bytes).unwrap_or_else(|| Body::Text(String::new())),
        };
        Field {
            name: sent.name,
            file_name: sent.file_name,
            body,
        }
    }
}

impl Received {
    /// The fields of its body, if that is a form.
    pub fn form(&self) -> Option<Vec<Sent>> {
        let kind = self.header("content-type")?;
        let boundary = kind.strip_prefix("multipart/form-data; boundary=")?;
        let separator = format!("--{boundary}");
        // The first is what comes before the form, and the last "--".
        let mut parts = split(&self.body, separator.as_bytes());
        parts.pop().filter(|end| *end == b"--\r\n")?;
        let (before, parts) = parts.split_first()?;
        if !before.is_empty() {
            return None;
        }
        parts.iter().map(|part| field(part)).collect()
    }
}

/// The field that `part` holds: its headers, an empty line and its content.
fn field(part: &[u8]) -> Option<Sent> {
    let part = part.strip_prefix(b"\r\n")?.strip_suffix(b"\r\n")?;
    let end = find(part, b"\r\n\r\n")?;
    let headers = std::str::from_utf8(&part[..end]).ok()?;
    let named = |what: &str| {
        let (_, rest) = headers.split_once(&format!("; {what}=\""))?;
        Some(rest.split_once('"')?.0.to_owned())
    };
    Some(Sent {
        name: named("name")?,
        file_name: named("filename"),
        bytes: part[end + 4..].to_vec(),
    })
}

fn split<'a>(mut bytes: &'a [u8], separator: &[u8]) -> Vec<&'a [u8]> {
    let mut parts = Vec::new();
    while let Some(at) = find(bytes, separator) {
        parts.push(&bytes[..at]);
        bytes = &bytes[at + separator.len()..];
    }
    parts.push(bytes);
    parts
}

fn find(bytes: &[u8], sought: &[u8]) -> Option<usize> {
    bytes.windows(sought.len()).position(|at| at == sought)
}
