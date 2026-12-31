//! Which media fal's servers have, by their content: the link to each and
//! until when it is good. It spares an upload where fal has the media already
//! (ADR-0009).
//!
//! Whoever has a link can open what it leads to. So links are kept in one
//! file that only the user can read, beside the caches and never in a
//! project, and nothing here prints them. A link is found again only with the
//! Provider Key it was got with: after a change of key, the other account's
//! media are not used. The file can be deleted at any time; what it had is
//! then uploaded again.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use studio_core::{BlobHash, ProviderKey};
use tempfile::NamedTempFile;

/// The links, for every Job of an adapter.
#[derive(Clone)]
pub(super) struct Links(Arc<Kept>);

struct Kept {
    /// Where they outlive the adapter, if anywhere.
    file: Option<PathBuf>,
    /// What the file has, or all there is without one.
    entries: Mutex<Entries>,
}

/// By [`MediaId`].
type Entries = BTreeMap<String, Link>;

#[derive(Clone, Serialize, Deserialize)]
struct Link {
    url: String,
    /// Seconds since 1970.
    until: u64,
}

/// Names a piece of media under one Provider Key, and gives neither away.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct MediaId(String);

impl MediaId {
    /// The media itself, or the one copy that is ever made of it.
    pub fn new(key: &ProviderKey, media: &BlobHash) -> MediaId {
        MediaId::copied(key, media, "")
    }

    /// The copy of it that was made as `how` says.
    pub fn copied(key: &ProviderKey, media: &BlobHash, how: &str) -> MediaId {
        let (key, media) = (key.expose(), media.to_hex());
        let named = format!("creative-studio, a link at fal\0{key}\0{media}{how}");
        MediaId(BlobHash::of(named.as_bytes()).to_hex())
    }
}

impl Links {
    /// Those in `file`, which needn't exist yet.
    pub fn new(file: Option<PathBuf>) -> Links {
        Links(Arc::new(Kept {
            file,
            entries: Mutex::default(),
        }))
    }

    /// The link to `media`, if there is one that is good at `now`.
    pub async fn find(&self, media: &MediaId, now: u64) -> Option<String> {
        let (kept, id) = (self.0.clone(), media.0.clone());
        blocking(move || {
            let mut entries = kept.entries.lock().unwrap_or_else(PoisonError::into_inner);
            kept.refresh(&mut entries);
            entries
                .get(&id)
                .filter(|link| link.until > now)
                .map(|link| link.url.clone())
        })
        .await
        .flatten()
    }

    /// Remembers that `url` leads to `media` until `until`, and forgets what
    /// is no longer good at `now`. If it can't be written down, `media` is
    /// uploaded once more some day.
    pub async fn keep(&self, media: &MediaId, url: String, until: u64, now: u64) {
        self.change(now, media, Some(Link { url, until })).await;
    }

    /// Forgets the link to `media`, which leads nowhere.
    pub async fn forget(&self, media: &MediaId, now: u64) {
        self.change(now, media, None).await;
    }

    async fn change(&self, now: u64, media: &MediaId, link: Option<Link>) {
        let (kept, id) = (self.0.clone(), media.0.clone());
        blocking(move || {
            let mut entries = kept.entries.lock().unwrap_or_else(PoisonError::into_inner);
            // Another engine may have added some.
            kept.refresh(&mut entries);
            entries.retain(|_, link| link.until > now);
            match link {
                Some(link) => entries.insert(id, link),
                None => entries.remove(&id),
            };
            if let Some(file) = &kept.file {
                let _ = write(file, &*entries);
            }
        })
        .await;
    }
}

impl Kept {
    /// Takes over what the file has. One that can't be read is as good as
    /// empty.
    fn refresh(&self, entries: &mut Entries) {
        if let Some(file) = &self.file {
            let read = std::fs::read(file).ok();
            *entries = read
                .and_then(|json| serde_json::from_slice(&json).ok())
                .unwrap_or_default();
        }
    }
}

/// Replaces `file` whole. A temporary file is its user's alone, and stays so
/// under its new name.
pub(super) fn write(file: &Path, entries: &impl Serialize) -> std::io::Result<()> {
    let folder = file.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder)?;
    let mut new = NamedTempFile::new_in(folder)?;
    serde_json::to_writer(&mut new, entries)?;
    new.flush()?;
    new.persist(file)?;
    Ok(())
}

pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://v3b.fal.media/files/b/one/image.png";

    fn media(key: &str, bytes: &[u8]) -> MediaId {
        MediaId::new(&ProviderKey::parse(key).unwrap(), &BlobHash::of(bytes))
    }

    #[tokio::test]
    async fn a_link_is_found_until_it_ends_and_by_its_own_key_and_content_alone() {
        let links = Links::new(None);
        links
            .keep(&media("a-key", b"one"), URL.to_owned(), 100, 1)
            .await;

        assert_eq!(
            links.find(&media("a-key", b"one"), 99).await.as_deref(),
            Some(URL)
        );
        assert_eq!(links.find(&media("a-key", b"one"), 100).await, None);
        assert_eq!(links.find(&media("another-key", b"one"), 1).await, None);
        assert_eq!(links.find(&media("a-key", b"two"), 1).await, None);

        links.forget(&media("a-key", b"one"), 1).await;
        assert_eq!(links.find(&media("a-key", b"one"), 1).await, None);
    }

    #[tokio::test]
    async fn links_outlive_the_adapter_and_their_file_names_no_key_and_nothing_stale() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not yet there").join("links.json");
        let (one, two) = (media("a-key", b"one"), media("a-key", b"two"));
        let (first, second) = (
            Links::new(Some(file.clone())),
            Links::new(Some(file.clone())),
        );

        first.keep(&one, URL.to_owned(), 100, 1).await;
        second.keep(&two, format!("{URL}?2"), 200, 1).await;

        assert_eq!(first.find(&two, 1).await, Some(format!("{URL}?2")));
        assert_eq!(second.find(&one, 1).await.as_deref(), Some(URL));
        first.keep(&two, URL.to_owned(), 300, 150).await;
        let written = std::fs::read_to_string(&file).unwrap();
        assert_eq!(written.matches("https://").count(), 1, "one has ended");
        assert!(!written.contains("a-key"));
        assert!(!written.contains(&BlobHash::of(b"two").to_hex()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "nobody else may read it");
        }

        std::fs::write(&file, "no JSON").unwrap();
        assert_eq!(first.find(&two, 1).await, None);
    }
}
