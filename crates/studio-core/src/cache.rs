//! The Node output cache (ADR-0006, ADR-0007): a Node's outputs by its
//! [`CacheKey`], so the same inputs are never computed, or paid for, twice.
//! Cheap outputs stay in memory for as long as their project is open.
//! Expensive ones persist to the per-user disk cache, which every project
//! shares and which can be deleted at any time.

use std::collections::HashMap;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::blobs::{BlobHash, BlobStore};
use crate::compile::CacheKey;
use crate::exec::{Value, Values};
use crate::node_types::CostClass;

/// Where a cache hit came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tier {
    Memory,
    Disk,
}

/// One open project's memory tier, shared by its Runs. Its media are blobs
/// of that project's bundle.
#[derive(Default)]
pub(crate) struct MemoryCache(Mutex<HashMap<CacheKey, Values>>);

impl MemoryCache {
    fn entries(&self) -> MutexGuard<'_, HashMap<CacheKey, Values>> {
        // Every update is a single insert, so no panic leaves it half-changed.
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Both tiers, as the Runs of one project see them.
pub(crate) struct NodeCache {
    memory: Arc<MemoryCache>,
    disk: DiskCache,
    /// The project's blobs, which the media of every hit is in.
    blobs: BlobStore,
}

impl NodeCache {
    /// The project's `memory` tier over the disk cache in `cache_dir`, for
    /// outputs whose media is in the project's `blobs`.
    pub(crate) fn new(memory: Arc<MemoryCache>, cache_dir: PathBuf, blobs: BlobStore) -> NodeCache {
        NodeCache {
            memory,
            disk: DiskCache { root: cache_dir },
            blobs,
        }
    }

    /// The outputs made under `key`, if either tier still has them. Media
    /// the project lacks is ingested into its blobs from the disk cache.
    pub(crate) fn get(&self, key: &CacheKey) -> Option<(Tier, Values)> {
        let remembered = self.memory.entries().get(key).cloned();
        match remembered {
            Some(outputs) if media(&outputs).all(|hash| self.blobs.path(hash).is_file()) => {
                Some((Tier::Memory, outputs))
            }
            _ => Some((Tier::Disk, self.disk.load(key, &self.blobs)?)),
        }
    }

    /// Keeps `outputs`, whose media is in the project's blobs, under `key`.
    /// Expensive outputs the disk cache can't take stay in memory instead,
    /// so the open project still doesn't pay for them twice.
    pub(crate) fn put(&self, key: CacheKey, cost: CostClass, outputs: &Values) {
        if cost == CostClass::Expensive {
            match self.disk.store(&key, outputs, &self.blobs) {
                Ok(()) => return,
                Err(error) => tracing::warn!(
                    %key,
                    %error,
                    "cannot write to the disk cache; keeping the outputs in memory"
                ),
            }
        }
        self.memory.entries().insert(key, outputs.clone());
    }
}

/// The blobs `outputs` reference.
fn media(outputs: &Values) -> impl Iterator<Item = &BlobHash> {
    outputs
        .values()
        .filter_map(Value::as_media)
        .map(|media| &media.blob)
}

/// The per-user disk cache: `nodes/<prefix>/<key>.json` holds the output
/// values made under a key, with media by reference, and `blobs/` holds the
/// bytes. An entry is written only after its bytes, and both appear whole,
/// so engines sharing the folder never see half of either.
struct DiskCache {
    root: PathBuf,
}

impl DiskCache {
    fn entry(&self, key: &CacheKey) -> PathBuf {
        let hex = key.0.to_hex();
        self.root
            .join("nodes")
            .join(&hex[..2])
            .join(format!("{hex}.json"))
    }

    fn blobs(&self) -> BlobStore {
        BlobStore::new(self.root.join("blobs"))
    }

    /// The outputs stored under `key`, with their media in `into`. Anything
    /// missing or damaged makes this a miss.
    fn load(&self, key: &CacheKey, into: &BlobStore) -> Option<Values> {
        let entry = std::fs::read(self.entry(key)).ok()?;
        let outputs: Values = serde_json::from_slice(&entry).ok()?;
        let cached = self.blobs();
        for hash in media(&outputs) {
            if into.path(hash).is_file() {
                continue;
            }
            let source = cached.path(hash);
            if !into.copy_in(&source, hash).ok()? {
                // Not the bytes its name says: drop it, so the next store
                // puts good ones back.
                let _ = std::fs::remove_file(source);
                return None;
            }
        }
        Some(outputs)
    }

    fn store(&self, key: &CacheKey, outputs: &Values, from: &BlobStore) -> io::Result<()> {
        let cached = self.blobs();
        for hash in media(outputs) {
            if !cached.path(hash).is_file() && !cached.copy_in(&from.path(hash), hash)? {
                return Err(io::Error::other(format!("the blob {hash} is damaged")));
            }
        }
        let entry = self.entry(key);
        let dir = entry.parent().expect("an entry has a prefix folder");
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(&serde_json::to_vec(outputs)?)?;
        file.as_file().sync_all()?;
        file.persist(&entry).map_err(|error| error.error)?;
        Ok(())
    }
}
