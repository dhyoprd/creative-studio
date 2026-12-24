//! What the user agreed to for good, outside any project: for now, which
//! Endpoints may be sent their media. It is kept in one small file per user.
//!
//! Losing a consent only means asking again, so nothing here fails: a file
//! that is missing, damaged or unreadable holds no consents, and one that
//! can't be written leaves the user to be asked the next time.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::providers::EndpointId;

/// The user's consents, in a file that other engines of theirs share.
pub(crate) struct Consents {
    file: PathBuf,
    /// Held while the file is read and written back.
    writing: Mutex<()>,
}

/// What the file holds, as JSON.
#[derive(Default, Serialize, Deserialize)]
struct Given {
    /// The Endpoints that may be sent the user's media.
    #[serde(default)]
    media: BTreeSet<EndpointId>,
}

impl Consents {
    pub(crate) fn new(file: PathBuf) -> Consents {
        Consents {
            file,
            writing: Mutex::new(()),
        }
    }

    /// The Endpoints that may be sent the user's media.
    pub(crate) fn media(&self) -> BTreeSet<EndpointId> {
        self.given().media
    }

    /// Remembers that `endpoints` may be sent the user's media.
    pub(crate) fn add_media(&self, endpoints: &[EndpointId]) {
        if endpoints.is_empty() {
            return;
        }
        let _writing = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        // Read again: another engine may have added to it. Should both write
        // at once, the one that is lost is asked for again.
        let mut given = self.given();
        if endpoints
            .iter()
            .all(|endpoint| given.media.contains(endpoint))
        {
            return;
        }
        given.media.extend(endpoints.iter().cloned());
        if let Err(error) = self.write(&given) {
            tracing::warn!(
                file = %self.file.display(),
                %error,
                "cannot remember the user's consent; they will be asked again"
            );
        }
    }

    fn given(&self) -> Given {
        let read = std::fs::read(&self.file)
            .and_then(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::from));
        read.unwrap_or_else(|error| {
            if error.kind() != io::ErrorKind::NotFound {
                tracing::warn!(
                    file = %self.file.display(),
                    %error,
                    "cannot read the user's consents; they will be asked again"
                );
            }
            Given::default()
        })
    }

    /// Replaces the file whole, so that nobody reads half of it.
    fn write(&self, given: &Given) -> io::Result<()> {
        let dir = self.file.parent().ok_or(io::ErrorKind::InvalidInput)?;
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(&serde_json::to_vec_pretty(given)?)?;
        file.as_file().sync_all()?;
        file.persist(&self.file).map_err(|error| error.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(id: &str) -> EndpointId {
        EndpointId(id.to_owned())
    }

    #[test]
    fn a_consent_outlives_its_engine_and_is_shared_with_others() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not yet there").join("consents.json");
        let (one, other) = (Consents::new(file.clone()), Consents::new(file.clone()));
        assert_eq!(one.media(), BTreeSet::new());

        one.add_media(&[endpoint("fal/kling")]);
        other.add_media(&[endpoint("fal/flux")]);

        let both = BTreeSet::from([endpoint("fal/flux"), endpoint("fal/kling")]);
        assert_eq!(one.media(), both);
        assert_eq!(Consents::new(file).media(), both);
    }

    #[test]
    fn a_damaged_file_holds_no_consent_and_takes_new_ones() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("consents.json");
        for damaged in ["", "{", "[]", r#"{"media": "all"}"#, "\u{1}\u{2}"] {
            std::fs::write(&file, damaged).unwrap();
            let consents = Consents::new(file.clone());

            assert_eq!(consents.media(), BTreeSet::new(), "{damaged:?}");
            consents.add_media(&[endpoint("fal/kling")]);
            assert_eq!(consents.media(), BTreeSet::from([endpoint("fal/kling")]));
        }
    }

    #[test]
    fn what_cannot_be_written_is_not_consented_to() {
        let dir = tempfile::tempdir().unwrap();
        // A folder is where the file should be.
        let consents = Consents::new(dir.path().to_owned());

        consents.add_media(&[endpoint("fal/kling")]);

        assert_eq!(consents.media(), BTreeSet::new());
    }
}
