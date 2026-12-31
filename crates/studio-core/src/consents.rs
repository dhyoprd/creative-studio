//! What the user agreed to for good, outside any project: which Endpoints may
//! be sent their media, and of which recordings they may use the voice. It is
//! kept in one small file per user.
//!
//! Losing a consent only means asking again, so nothing here fails: a file
//! that is missing, damaged or unreadable holds no consents, and one that
//! can't be written leaves the user to be asked the next time.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::blobs::BlobHash;
use crate::compile::DagNode;
use crate::providers::EndpointId;
use crate::speech::DagVoice;

/// The user's consents, in a file that other engines of theirs share.
pub(crate) struct Consents {
    file: PathBuf,
    /// Held while the file is read and written back.
    writing: Mutex<()>,
}

/// What the user agreed to. The file holds it as JSON.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Given {
    /// The Endpoints that may be sent the user's media.
    #[serde(default)]
    pub(crate) media: BTreeSet<EndpointId>,
    /// The recordings of people whose voice the user may use.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) voices: BTreeSet<BlobHash>,
}

impl Given {
    /// What the user has to agree to before a Job of `node` is submitted.
    pub(crate) fn for_job_of(node: &DagNode) -> Given {
        let endpoint = node.endpoint.as_ref();
        let Some(endpoint) = endpoint.filter(|e| node.takes_user_media && !e.local) else {
            return Given::default();
        };
        let voice = node.voice.as_ref();
        Given {
            media: BTreeSet::from([endpoint.id.clone()]),
            voices: voice
                .map(DagVoice::recordings)
                .unwrap_or_default()
                .into_iter()
                .collect(),
        }
    }

    fn covers(&self, other: &Given) -> bool {
        self.media.is_superset(&other.media) && self.voices.is_superset(&other.voices)
    }

    pub(crate) fn extend(&mut self, other: &Given) {
        self.media.extend(other.media.iter().cloned());
        self.voices.extend(&other.voices);
    }
}

impl Consents {
    pub(crate) fn new(file: PathBuf) -> Consents {
        Consents {
            file,
            writing: Mutex::new(()),
        }
    }

    /// Remembers that the user agreed to what is in `new`.
    pub(crate) fn add(&self, new: &Given) {
        if *new == Given::default() {
            return;
        }
        let _writing = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        // Read again: another engine may have added to it. Should both write
        // at once, the one that is lost is asked for again.
        let mut given = self.given();
        if given.covers(new) {
            return;
        }
        given.extend(new);
        if let Err(error) = self.write(&given) {
            tracing::warn!(
                file = %self.file.display(),
                %error,
                "cannot remember the user's consent; they will be asked again"
            );
        }
    }

    pub(crate) fn given(&self) -> Given {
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

    /// Leave to send media to `endpoints`.
    fn media<const N: usize>(endpoints: [EndpointId; N]) -> Given {
        Given {
            media: BTreeSet::from(endpoints),
            ..Given::default()
        }
    }

    /// Leave to use the voice heard in the recording `content`.
    fn voice(content: &str) -> Given {
        Given {
            voices: BTreeSet::from([BlobHash::of(content.as_bytes())]),
            ..Given::default()
        }
    }

    #[test]
    fn a_consent_outlives_its_engine_and_is_shared_with_others() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not yet there").join("consents.json");
        let (one, other) = (Consents::new(file.clone()), Consents::new(file.clone()));
        assert_eq!(one.given(), Given::default());

        one.add(&media([endpoint("fal/kling")]));
        other.add(&media([endpoint("fal/flux")]));

        let both = media([endpoint("fal/flux"), endpoint("fal/kling")]);
        assert_eq!(one.given(), both);
        assert_eq!(Consents::new(file).given(), both);
    }

    #[test]
    fn a_consent_to_a_voice_is_kept_beside_the_ones_to_media() {
        let dir = tempfile::tempdir().unwrap();
        let consents = Consents::new(dir.path().join("consents.json"));
        let mut all = media([endpoint("fal/kling")]);

        consents.add(&all);
        consents.add(&voice("Ada"));
        consents.add(&voice("Grace"));

        all.extend(&voice("Ada"));
        all.extend(&voice("Grace"));
        assert_eq!(consents.given(), all);
    }

    #[test]
    fn a_file_from_before_voices_still_holds_its_consents() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("consents.json");
        std::fs::write(&file, r#"{"media": ["fal/kling"]}"#).unwrap();

        assert_eq!(Consents::new(file).given(), media([endpoint("fal/kling")]));
    }

    #[test]
    fn a_damaged_file_holds_no_consent_and_takes_new_ones() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("consents.json");
        for damaged in ["", "{", "[]", r#"{"media": "all"}"#, "\u{1}\u{2}"] {
            std::fs::write(&file, damaged).unwrap();
            let consents = Consents::new(file.clone());

            assert_eq!(consents.given(), Given::default(), "{damaged:?}");
            consents.add(&media([endpoint("fal/kling")]));
            assert_eq!(consents.given(), media([endpoint("fal/kling")]));
        }
    }

    #[test]
    fn what_cannot_be_written_is_not_consented_to() {
        let dir = tempfile::tempdir().unwrap();
        // A folder is where the file should be.
        let consents = Consents::new(dir.path().to_owned());

        consents.add(&media([endpoint("fal/kling")]));

        assert_eq!(consents.given(), Given::default());
    }
}
