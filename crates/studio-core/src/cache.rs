//! The Node output cache (ADR-0006, ADR-0007): a Node's outputs by its
//! [`CacheKey`], so the same inputs are never computed, or paid for, twice.
//! Cheap outputs stay in memory for as long as their project is open.
//! Expensive ones persist to the per-user disk cache, which every project
//! shares and which can be deleted at any time. What identifies a person
//! stays in memory, whatever it cost.

use std::collections::HashMap;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::blobs::{BlobHash, BlobStore};
use crate::compile::CacheKey;
use crate::exec::{Value, Values};
use crate::fallback::{Fallbacks, NodeOutputs};
use crate::made_with::MadeWith;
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
pub(crate) struct MemoryCache(Mutex<HashMap<CacheKey, NodeOutputs>>);

impl MemoryCache {
    fn entries(&self) -> MutexGuard<'_, HashMap<CacheKey, NodeOutputs>> {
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

    /// The project's blobs, which the media of every hit is in.
    pub(crate) fn blobs(&self) -> &BlobStore {
        &self.blobs
    }

    /// The outputs made under `key`, if a tier that keeps outputs of this
    /// `cost` still has them. Media the project lacks is ingested into its
    /// blobs from the disk cache.
    ///
    /// `None` means the cache doesn't have the result, or what it has is
    /// damaged. An error means it has it but can't hand it over, such as to
    /// a full disk: making it again would pay for it twice.
    pub(crate) fn get(
        &self,
        key: &CacheKey,
        cost: CostClass,
    ) -> io::Result<Option<(Tier, NodeOutputs)>> {
        let remembered = self.memory.entries().get(key).cloned();
        if let Some(outputs) = remembered
            && media(&outputs.values).all(|hash| self.blobs.path(hash).is_file())
        {
            return Ok(Some((Tier::Memory, outputs)));
        }
        if cost == CostClass::Cheap {
            return Ok(None);
        }
        let stored = self.disk.load(key, &self.blobs)?;
        Ok(stored.map(|outputs| (Tier::Disk, outputs)))
    }

    /// The outputs [`NodeCache::get`] would find under `key` if nothing of
    /// them is damaged. It copies nothing and checks no bytes, so it is cheap
    /// enough to ask on every edit.
    pub(crate) fn peek(&self, key: &CacheKey, cost: CostClass) -> Option<NodeOutputs> {
        let kept = |hash: &BlobHash| self.blobs.path(hash).is_file();
        let remembered = self.memory.entries().get(key).cloned();
        if let Some(outputs) = remembered
            && media(&outputs.values).all(kept)
        {
            return Some(outputs);
        }
        if cost == CostClass::Cheap {
            return None;
        }
        let stored = self.disk.outputs(key).ok().flatten()?;
        let cached = self.disk.blobs();
        let whole = media(&stored.values).all(|hash| kept(hash) || cached.path(hash).is_file());
        whole.then_some(stored)
    }

    /// What is on record of the Job that made the outputs under `key`, whether
    /// or not their media is still there. `None` if nothing is.
    pub(crate) fn record(&self, key: &CacheKey) -> Option<Option<MadeWith>> {
        let remembered = self.memory.entries().get(key).cloned();
        let outputs = remembered.or_else(|| self.disk.outputs(key).ok().flatten())?;
        Some(outputs.made_with.map(|made_with| *made_with))
    }

    /// Takes `outputs` made under `key` by an execution that kept their media
    /// in `from`, which may be another project's bundle: copies what this
    /// project lacks and caches them for it.
    pub(crate) fn adopt(
        &self,
        key: CacheKey,
        cost: CostClass,
        outputs: &NodeOutputs,
        from: &BlobStore,
    ) -> io::Result<()> {
        copy_media(&outputs.values, from, &self.blobs)?;
        self.put(key, cost, outputs);
        Ok(())
    }

    /// Keeps `outputs`, whose media is in the project's blobs, under `key`.
    /// Expensive outputs the disk cache can't take stay in memory instead,
    /// so the open project still doesn't pay for them twice. So do those that
    /// identify a person, which no other project may find and which go when
    /// this one is closed. Returns whether they are on disk.
    pub(crate) fn put(&self, key: CacheKey, cost: CostClass, outputs: &NodeOutputs) -> bool {
        if cost == CostClass::Expensive && !identify_a_person(&outputs.values) {
            match self.disk.store(&key, outputs, &self.blobs) {
                Ok(()) => return true,
                Err(error) => tracing::warn!(
                    %key,
                    %error,
                    "cannot write to the disk cache; keeping the outputs in memory"
                ),
            }
        }
        self.memory.entries().insert(key, outputs.clone());
        false
    }

    /// Keeps `outputs` in memory under `key`, atomically merging into any
    /// existing cached entry so concurrent partial-pass Runs never drop one
    /// another's rendered passes. Returns the merged outputs.
    pub(crate) fn merge_memory(&self, key: CacheKey, outputs: &NodeOutputs) -> NodeOutputs {
        let mut entries = self.memory.entries();
        match entries.get_mut(&key) {
            Some(existing) => {
                existing.values.extend(outputs.values.clone());
                existing.fallbacks.extend(outputs.fallbacks.clone());
                existing.clone()
            }
            None => {
                entries.insert(key, outputs.clone());
                outputs.clone()
            }
        }
    }

    /// The fallbacks behind what the disk cache has under `key`, if it has
    /// anything.
    pub(crate) fn on_disk(&self, key: &CacheKey) -> Option<Fallbacks> {
        let stored = self.disk.outputs(key).ok().flatten();
        stored.map(|outputs| outputs.fallbacks)
    }
}

/// Copies what `into` lacks of the blobs `outputs` reference.
pub(crate) fn copy_media(outputs: &Values, from: &BlobStore, into: &BlobStore) -> io::Result<()> {
    for hash in media(outputs) {
        if !into.path(hash).is_file() && !into.copy_in(&from.path(hash), hash)? {
            return Err(io::Error::other(format!("the blob {hash} is damaged")));
        }
    }
    Ok(())
}

/// Whether any of `outputs` is biometric data (ADR-0006).
pub(crate) fn identify_a_person(outputs: &Values) -> bool {
    let biometric = |value: &Value| matches!(value, Value::FaceEmbedding(_));
    outputs.values().any(biometric)
}

/// The blobs `outputs` reference.
fn media(outputs: &Values) -> impl Iterator<Item = &BlobHash> {
    outputs
        .values()
        .filter_map(Value::as_media)
        .map(|media| &media.blob)
}

/// What an entry of the disk cache holds. One that no Job had a part in is its
/// values alone, as every entry was before there were fallbacks. An engine from
/// before `made_with` reads past it, and leaves it out.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Entry<V, F, M> {
    Plain(V),
    ByAJob {
        outputs: V,
        fallbacks: F,
        #[serde(default = "Option::default", skip_serializing_if = "Option::is_none")]
        made_with: Option<M>,
    },
}

impl From<Entry<Values, Fallbacks, Box<MadeWith>>> for NodeOutputs {
    fn from(entry: Entry<Values, Fallbacks, Box<MadeWith>>) -> NodeOutputs {
        let (values, fallbacks, made_with) = match entry {
            Entry::Plain(values) => (values, Fallbacks::new(), None),
            Entry::ByAJob {
                outputs,
                fallbacks,
                made_with,
            } => (outputs, fallbacks, made_with),
        };
        NodeOutputs {
            values,
            fallbacks,
            made_with,
        }
    }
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

    /// The outputs stored under `key`, whether or not their media is still
    /// there. `None` if there are none, or the entry is damaged.
    fn outputs(&self, key: &CacheKey) -> io::Result<Option<NodeOutputs>> {
        let entry = found(std::fs::read(self.entry(key)))?;
        let entry = entry.and_then(|entry| serde_json::from_slice(&entry).ok());
        Ok(entry.map(|entry: Entry<Values, Fallbacks, Box<MadeWith>>| entry.into()))
    }

    /// The outputs stored under `key`, with their media in `into`. Anything
    /// missing or damaged makes this a miss; any other failure is an error.
    fn load(&self, key: &CacheKey, into: &BlobStore) -> io::Result<Option<NodeOutputs>> {
        let Some(outputs) = self.outputs(key)? else {
            return Ok(None);
        };
        let cached = self.blobs();
        for hash in media(&outputs.values) {
            if into.path(hash).is_file() {
                continue;
            }
            let source = cached.path(hash);
            match found(into.copy_in(&source, hash))? {
                Some(true) => {}
                Some(false) => {
                    // Not the bytes its name says: drop it, so the next
                    // store puts good ones back.
                    let _ = std::fs::remove_file(source);
                    return Ok(None);
                }
                None => return Ok(None),
            }
        }
        Ok(Some(outputs))
    }

    fn store(&self, key: &CacheKey, outputs: &NodeOutputs, from: &BlobStore) -> io::Result<()> {
        let NodeOutputs {
            values,
            fallbacks,
            made_with,
        } = outputs;
        copy_media(values, from, &self.blobs())?;
        let made_with = made_with.as_deref();
        let written = match fallbacks.is_empty() && made_with.is_none() {
            true => Entry::Plain(values),
            false => Entry::ByAJob {
                outputs: values,
                fallbacks,
                made_with,
            },
        };
        let entry = self.entry(key);
        let dir = entry.parent().expect("an entry has a prefix folder");
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(&serde_json::to_vec(&written)?)?;
        file.as_file().sync_all()?;
        file.persist(&entry).map_err(|error| error.error)?;
        Ok(())
    }
}

/// `None` for something that isn't there, including under a path that runs
/// through a file.
fn found<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::faces::{FaceEmbedding, Faces};
    use crate::fallback::tests::to;

    #[test]
    fn a_face_embedding_is_never_on_disk_and_goes_with_its_open_project() {
        let dir = tempfile::tempdir().unwrap();
        let open = |project: &str| {
            let blobs = BlobStore::new(dir.path().join(project));
            NodeCache::new(Arc::default(), dir.path().join("cache"), blobs)
        };
        let kept = |cache: &NodeCache, of: &str, value| {
            let key = CacheKey(BlobHash::of(of.as_bytes()));
            let outputs = NodeOutputs {
                values: Values::from([("found".to_owned(), value)]),
                fallbacks: Fallbacks::new(),
                made_with: None,
            };
            let on_disk = cache.put(key, CostClass::Expensive, &outputs);
            let found = cache.get(&key, CostClass::Expensive).unwrap();
            let tier = if on_disk { Tier::Disk } else { Tier::Memory };
            assert_eq!(found, Some((tier, outputs)));
            (key, on_disk)
        };
        let project = open("a");
        let embedding = FaceEmbedding::new(&[0.6, 0.8]).unwrap();

        let (key, on_disk) = kept(&project, "whose", Value::FaceEmbedding(embedding));

        assert!(!on_disk);
        assert!(!dir.path().join("cache").exists());
        for other in [open("a"), open("b")] {
            assert_eq!(other.get(&key, CostClass::Expensive).unwrap(), None);
        }
        // Where faces are says not whose they are.
        let (_, on_disk) = kept(&project, "where", Value::Faces(Faces::new(vec![]).unwrap()));
        assert!(on_disk);
    }

    /// Entries are shared with engines from before there were fallbacks, and
    /// theirs with this one.
    #[test]
    fn an_entry_that_no_job_made_is_its_values_alone_and_another_keeps_what_is_known() {
        let dir = tempfile::tempdir().unwrap();
        let disk = DiskCache {
            root: dir.path().to_owned(),
        };
        let blobs = BlobStore::new(dir.path().join("bundle"));
        let values = Values::from([("text".to_owned(), Value::Text("a line".to_owned()))]);
        let stored = |of: &str, fallbacks, made_with| {
            let key = CacheKey(BlobHash::of(of.as_bytes()));
            let values = values.clone();
            let outputs = NodeOutputs {
                values,
                fallbacks,
                made_with,
            };
            disk.store(&key, &outputs, &blobs).unwrap();
            assert_eq!(disk.outputs(&key).unwrap(), Some(outputs));
            std::fs::read_to_string(disk.entry(&key)).unwrap()
        };

        let plain = stored("plain", Fallbacks::new(), None);
        assert_eq!(plain, r#"{"text":{"text":"a line"}}"#);
        let key = CacheKey(BlobHash::of(b"fell back"));
        stored("fell back", [(key, to("b", None))].into(), None);
        let made_with = MadeWith::Unrecorded;
        stored("by a Job", Fallbacks::new(), Some(Box::new(made_with)));
    }
}
