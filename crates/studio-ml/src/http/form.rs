//! A body of `multipart/form-data` (RFC 7578), whose files are read as they
//! are sent.
//!
//! It isn't `reqwest`'s own, as that is used up by sending it once, and a
//! [`Call`](super::Call) may be sent again.

use std::hash::{BuildHasher, RandomState};
use std::path::PathBuf;

use reqwest::header::HeaderValue;

use super::Part;

/// Fields and files to send together, in order.
pub struct Form {
    /// What separates them, which is in none of them: it has 128 random bits.
    boundary: String,
    parts: Vec<Part>,
}

impl Default for Form {
    fn default() -> Form {
        // A new `RandomState` has new random keys.
        let random = || RandomState::new().hash_one(());
        Form {
            boundary: format!("studio-{:016x}{:016x}", random(), random()),
            parts: Vec::new(),
        }
    }
}

impl Form {
    /// With `text` in the field `name`, which has to be plain ASCII.
    pub fn text(mut self, name: &str, text: &str) -> Form {
        let field = format!(
            "--{}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{text}\r\n",
            self.boundary
        );
        self.parts.push(Part::Bytes(field.into_bytes()));
        self
    }

    /// With the first `length` bytes of `file` in the field `name`, as a file
    /// that is called `called`. Both names have to be plain ASCII.
    pub fn file(mut self, name: &str, called: &str, file: PathBuf, length: u64) -> Form {
        let head = format!(
            "--{}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{called}\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n",
            self.boundary
        );
        self.parts.extend([
            Part::Bytes(head.into_bytes()),
            Part::File { file, length },
            Part::Bytes(b"\r\n".to_vec()),
        ]);
        self
    }

    /// The media type of the whole, and what it is made of.
    pub(super) fn into_parts(mut self) -> (HeaderValue, Vec<Part>) {
        let end = format!("--{}--\r\n", self.boundary);
        self.parts.push(Part::Bytes(end.into_bytes()));
        let media_type = format!("multipart/form-data; boundary={}", self.boundary);
        let media_type = HeaderValue::from_str(&media_type).expect("a boundary is plain ASCII");
        (media_type, self.parts)
    }
}
