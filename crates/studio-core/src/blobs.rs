//! A bundle's content-addressed blobs (ADR-0007): `blobs/<prefix>/<blake3>`.
//! Bytes are staged and hashed while streaming, made durable, then renamed
//! into place, so a blob path only ever holds complete bytes. Anything else
//! left in the folder by a crash is swept when the bundle opens.

use std::collections::BTreeSet;
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Where bytes wait, inside the blob folder so that placing them is a rename
/// on the same file system.
const STAGING: &str = ".staging";

/// The BLAKE3 hash of a blob's bytes, which is its name in the bundle. On
/// the wire it is 64 lowercase hex digits.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlobHash([u8; 32]);

impl BlobHash {
    /// The hash of `bytes`.
    pub fn of(bytes: &[u8]) -> BlobHash {
        BlobHash(*blake3::hash(bytes).as_bytes())
    }

    /// The hash of the bytes in `path`, read streaming.
    pub(crate) fn of_file(path: &Path) -> io::Result<BlobHash> {
        let mut input = File::open(path)?;
        let mut hasher = blake3::Hasher::new();
        let mut buffer = [0_u8; 64 * 1024];
        loop {
            let read = match input.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            hasher.update(&buffer[..read]);
        }
        Ok(BlobHash(*hasher.finalize().as_bytes()))
    }

    /// Parses 64 lowercase hex digits.
    pub fn from_hex(hex: &str) -> Option<BlobHash> {
        parse_hex(hex).map(BlobHash)
    }

    /// 64 lowercase hex digits, as blob file names and the wire spell it.
    pub fn to_hex(&self) -> String {
        hex(&self.0)
    }
}

/// The 32 bytes that 64 lowercase hex digits spell.
pub(crate) fn parse_hex(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut bytes = [0; 32];
    for (byte, pair) in bytes.iter_mut().zip(hex.as_bytes().chunks(2)) {
        let pair = std::str::from_utf8(pair).ok()?;
        *byte = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(bytes)
}

/// `bytes` as lowercase hex digits.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl fmt::Display for BlobHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for BlobHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BlobHash({})", self.to_hex())
    }
}

impl Serialize for BlobHash {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for BlobHash {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let hex = String::deserialize(deserializer)?;
        BlobHash::from_hex(&hex).ok_or_else(|| {
            serde::de::Error::custom(format!("{hex:?} is not 64 lowercase hex digits"))
        })
    }
}

impl JsonSchema for BlobHash {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "BlobHash".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "The BLAKE3 hash of a blob's bytes, as 64 lowercase hex digits.",
            "type": "string",
            "pattern": "^[0-9a-f]{64}$"
        })
    }
}

/// Why staging bytes failed: the source couldn't be read, or the bundle
/// couldn't be written.
#[derive(Debug)]
pub(crate) enum StageError {
    Source(io::Error),
    Store(io::Error),
}

/// One bundle's blob folder.
#[derive(Debug, Clone)]
pub(crate) struct BlobStore {
    root: PathBuf,
}

impl BlobStore {
    pub(crate) fn new(root: PathBuf) -> BlobStore {
        BlobStore { root }
    }

    /// Where the blob with this hash lives, whether or not it exists.
    pub(crate) fn path(&self, hash: &BlobHash) -> PathBuf {
        let hex = hash.to_hex();
        self.root.join(&hex[..2]).join(hex)
    }

    /// Copies `source` byte for byte into a staging file, hashing it on the
    /// way. Nothing is a blob until [`Staged::place`]; dropping the staged
    /// bytes deletes them.
    pub(crate) fn stage(&self, source: &Path) -> Result<Staged<'_>, StageError> {
        self.stage_from(File::open(source).map_err(StageError::Source)?)
    }

    /// [`BlobStore::stage`] of what `input` gives.
    pub(crate) fn stage_from(&self, mut input: impl Read) -> Result<Staged<'_>, StageError> {
        let staging = self.root.join(STAGING);
        std::fs::create_dir_all(&staging).map_err(StageError::Store)?;
        let mut file = tempfile::NamedTempFile::new_in(&staging).map_err(StageError::Store)?;
        let mut hasher = blake3::Hasher::new();
        let mut buffer = vec![0; 1 << 20];
        loop {
            let read = match input.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(StageError::Source(error)),
            };
            hasher.update(&buffer[..read]);
            file.write_all(&buffer[..read]).map_err(StageError::Store)?;
        }
        Ok(Staged {
            store: self,
            file,
            hash: BlobHash(*hasher.finalize().as_bytes()),
        })
    }

    /// Makes a copy of the file at `source` the blob `expected`, and says
    /// whether it is: a file whose bytes don't hash to `expected` is left
    /// where it is and nothing is added.
    pub(crate) fn copy_in(&self, source: &Path, expected: &BlobHash) -> io::Result<bool> {
        let staged = self
            .stage(source)
            .map_err(|(StageError::Source(error) | StageError::Store(error))| error)?;
        if staged.hash != *expected {
            return Ok(false);
        }
        staged.place()?;
        Ok(true)
    }

    /// A new, empty folder for one Job's outputs, on the same disk as the
    /// blobs. It is deleted when dropped, and swept on open if a crash
    /// leaves it behind.
    pub(crate) fn workspace(&self) -> io::Result<tempfile::TempDir> {
        let staging = self.root.join(STAGING);
        std::fs::create_dir_all(&staging)?;
        tempfile::TempDir::with_prefix_in("job-", &staging)
    }

    /// Deletes everything in the blob folder but the blobs in `keep`: staged
    /// bytes and blobs no manifest row references, both left by a crash.
    pub(crate) fn sweep(&self, keep: &BTreeSet<BlobHash>) -> io::Result<()> {
        for entry in std::fs::read_dir(&self.root)? {
            let entry = entry?;
            let path = entry.path();
            let name = entry.file_name();
            let prefix = name.to_str().filter(|n| is_prefix(n));
            match prefix {
                Some(prefix) if entry.file_type()?.is_dir() => {
                    self.sweep_prefix(&path, prefix, keep)?
                }
                _ => remove(&path)?,
            }
        }
        Ok(())
    }

    fn sweep_prefix(&self, dir: &Path, prefix: &str, keep: &BTreeSet<BlobHash>) -> io::Result<()> {
        let mut kept = false;
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let blob = entry
                .file_name()
                .to_str()
                .and_then(BlobHash::from_hex)
                .filter(|hash| hash.to_hex().starts_with(prefix) && keep.contains(hash));
            if blob.is_some() && entry.file_type()?.is_file() {
                kept = true;
            } else {
                remove(&entry.path())?;
            }
        }
        if !kept {
            std::fs::remove_dir(dir)?;
        }
        Ok(())
    }
}

/// Two lowercase hex digits: the folder a blob's first byte puts it in.
fn is_prefix(name: &str) -> bool {
    name.len() == 2 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn remove(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

/// Bytes copied into the bundle but not yet a blob.
pub(crate) struct Staged<'a> {
    store: &'a BlobStore,
    file: tempfile::NamedTempFile,
    hash: BlobHash,
}

impl Staged<'_> {
    /// The staged copy, for probing exactly the bytes that will be kept.
    pub(crate) fn path(&self) -> &Path {
        self.file.path()
    }

    /// Makes the bytes the blob named by their hash, durable on disk before
    /// this returns (ADR-0007). If that blob already exists, the staged copy
    /// is dropped and the existing blob is reused.
    pub(crate) fn place(self) -> io::Result<BlobHash> {
        let target = self.store.path(&self.hash);
        if target.is_file() {
            return Ok(self.hash);
        }
        self.file.as_file().sync_all()?;
        let dir = target.parent().expect("a blob path has a prefix folder");
        if !dir.is_dir() {
            std::fs::create_dir_all(dir)?;
            sync_dir(&self.store.root)?;
        }
        match self.file.persist_noclobber(&target) {
            Ok(_) => {}
            // Placed meanwhile by someone else: the same bytes, by their name.
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.error),
        }
        sync_dir(dir)?;
        Ok(self.hash)
    }
}

/// Makes a folder's entries (a rename or a new subfolder) durable.
#[cfg(unix)]
fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// Windows has no way to sync a folder; NTFS journals its metadata.
#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, BlobStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::new(dir.path().join("blobs"));
        std::fs::create_dir(dir.path().join("blobs")).unwrap();
        (dir, store)
    }

    fn source(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// Every file under the blob folder, relative to it.
    fn files(store: &BlobStore) -> Vec<String> {
        fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, root, out);
                } else {
                    let relative = path.strip_prefix(root).unwrap();
                    out.push(relative.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        let mut out = Vec::new();
        walk(&store.root, &store.root, &mut out);
        out.sort();
        out
    }

    // BLAKE3("abc"), from the BLAKE3 reference test vectors.
    const ABC: &str = "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85";

    #[test]
    fn a_placed_blob_holds_the_bytes_under_their_blake3_hash() {
        let (dir, store) = store();
        let abc = source(&dir, "abc.bin", b"abc");

        let hash = store.stage(&abc).unwrap().place().unwrap();

        assert_eq!(hash.to_hex(), ABC);
        assert_eq!(files(&store), [format!("64/{ABC}")]);
        assert_eq!(std::fs::read(store.path(&hash)).unwrap(), b"abc");
    }

    #[test]
    fn placing_the_same_bytes_again_reuses_the_blob() {
        let (dir, store) = store();
        let first = source(&dir, "first.bin", b"abc");
        let second = source(&dir, "second.bin", b"abc");

        let a = store.stage(&first).unwrap().place().unwrap();
        let b = store.stage(&second).unwrap().place().unwrap();

        assert_eq!(a, b);
        assert_eq!(files(&store), [format!("64/{ABC}")]);
    }

    #[test]
    fn staged_bytes_that_are_never_placed_leave_no_blob() {
        let (dir, store) = store();
        let abc = source(&dir, "abc.bin", b"abc");

        let staged = store.stage(&abc).unwrap();
        assert_eq!(std::fs::read(staged.path()).unwrap(), b"abc");
        drop(staged);

        assert_eq!(files(&store), Vec::<String>::new());
    }

    #[test]
    fn a_missing_source_is_a_source_error() {
        let (dir, store) = store();

        let staged = store.stage(&dir.path().join("missing.bin"));

        assert!(matches!(staged, Err(StageError::Source(_))));
    }

    #[test]
    fn a_sweep_keeps_referenced_blobs_and_deletes_everything_else() {
        let (dir, store) = store();
        let kept = store
            .stage(&source(&dir, "a", b"abc"))
            .unwrap()
            .place()
            .unwrap();
        let stray = store
            .stage(&source(&dir, "b", b"stray"))
            .unwrap()
            .place()
            .unwrap();
        // What a crash can leave: staged bytes, a stray blob, a partial
        // rename target and a misplaced file.
        let staging = store.root.join(STAGING);
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("tmp123"), b"half").unwrap();
        std::fs::write(store.path(&kept).with_extension("tmp"), b"x").unwrap();
        std::fs::write(store.root.join("note.txt"), b"x").unwrap();

        store.sweep(&BTreeSet::from([kept])).unwrap();

        assert_eq!(files(&store), [format!("64/{ABC}")]);
        assert!(!store.path(&stray).exists());
    }

    #[test]
    fn hashes_round_trip_as_lowercase_hex() {
        let hash = BlobHash::of(b"abc");
        let json = serde_json::to_value(hash).unwrap();

        assert_eq!(json, ABC);
        assert_eq!(serde_json::from_value::<BlobHash>(json).unwrap(), hash);
        assert!(BlobHash::from_hex(&ABC.to_uppercase()).is_none());
        assert!(BlobHash::from_hex("64").is_none());
    }
}
