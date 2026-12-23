//! A weight file that isn't complete yet. It belongs to one expected SHA-256,
//! which is its name, and its hash always covers all of it: what an earlier
//! download left is read again before more is added.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use aws_lc_rs::digest;
use studio_core::{WeightError, WeightFailure, WeightHash};

use super::disk::Disk;

/// How much is read at a time.
const BLOCK: usize = 1 << 20;

pub(super) struct Partial<'a> {
    path: &'a Path,
    /// How long it will be once complete.
    size: u64,
    disk: &'a dyn Disk,
    file: File,
    len: u64,
    hasher: digest::Context,
}

impl<'a> Partial<'a> {
    /// The partial file at `path`, or a new one. One longer than `size` can't
    /// become the right file, so it starts over. Reading what is there calls
    /// `go_on` for every block, and stops at its first error.
    pub fn open<E: From<io::Error>>(
        path: &'a Path,
        size: u64,
        disk: &'a dyn Disk,
        mut go_on: impl FnMut() -> Result<(), E>,
    ) -> Result<Partial<'a>, E> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        let mut partial = Partial {
            path,
            size,
            disk,
            file,
            len: 0,
            hasher: digest::Context::new(&digest::SHA256),
        };
        if partial.file.metadata()?.len() > size {
            partial.start_over()?;
        }
        partial.len = hash_into(&mut partial.hasher, &mut partial.file, |_| go_on())?;
        Ok(partial)
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    /// Adds `bytes` to the end.
    pub fn append(&mut self, bytes: &[u8]) -> Result<(), WeightError> {
        let appended = self.disk.append(&mut self.file, bytes);
        appended.map_err(|error| self.failure(error))?;
        self.hasher.update(bytes);
        self.len += bytes.len() as u64;
        Ok(())
    }

    /// Forgets everything there is.
    pub fn start_over(&mut self) -> io::Result<()> {
        self.remember_version(None)?;
        self.file.set_len(0)?;
        self.file.seek(SeekFrom::Start(0))?;
        self.hasher = digest::Context::new(&digest::SHA256);
        self.len = 0;
        Ok(())
    }

    /// The `ETag` of the file at its source that this is the start of, if the
    /// source gave one.
    pub fn version(&self) -> Option<String> {
        std::fs::read_to_string(version_file(self.path)).ok()
    }

    /// Remembers `etag` for whoever carries on with this.
    pub fn remember_version(&self, etag: Option<&str>) -> io::Result<()> {
        match etag {
            Some(etag) => std::fs::write(version_file(self.path), etag),
            None => remove_if_there(&version_file(self.path)),
        }
    }

    /// Makes the bytes durable, closes the file and returns its hash.
    pub fn finish(self) -> Result<WeightHash, WeightError> {
        self.file.sync_all().map_err(|error| self.failure(error))?;
        Ok(finished(self.hasher))
    }

    /// What `error` from writing to it is to a client.
    pub fn failure(&self, error: io::Error) -> WeightError {
        let full = matches!(
            error.kind(),
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
        );
        if !full {
            return super::store(error);
        }
        let dir = self.path.parent().unwrap_or(self.path);
        WeightError::Failed(WeightFailure::NoSpace {
            needed: self.size - self.len,
            available: self.disk.available(dir).unwrap_or(0),
        })
    }
}

/// Deletes the partial file at `path`, if there is one.
pub(super) fn discard(path: &Path) -> io::Result<()> {
    remove_if_there(&version_file(path))?;
    remove_if_there(path)
}

/// The SHA-256 of the file at `path`. `read` hears the size of every block
/// read, and stops it with its first error.
pub(super) fn hash_of<E: From<io::Error>>(
    path: &Path,
    read: impl FnMut(u64) -> Result<(), E>,
) -> Result<WeightHash, E> {
    let mut hasher = digest::Context::new(&digest::SHA256);
    hash_into(&mut hasher, &mut File::open(path)?, read)?;
    Ok(finished(hasher))
}

/// Feeds the rest of `file` to `hasher` and returns how long that was.
fn hash_into<E: From<io::Error>>(
    hasher: &mut digest::Context,
    file: &mut File,
    mut read: impl FnMut(u64) -> Result<(), E>,
) -> Result<u64, E> {
    let mut block = vec![0; BLOCK];
    let mut len = 0;
    loop {
        let more = match file.read(&mut block) {
            Ok(0) => return Ok(len),
            Ok(more) => more,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        };
        hasher.update(&block[..more]);
        len += more as u64;
        read(more as u64)?;
    }
}

fn finished(hasher: digest::Context) -> WeightHash {
    let digest = hasher.finish();
    WeightHash::new(digest.as_ref().try_into().expect("a SHA-256 is 32 bytes"))
}

fn version_file(partial: &Path) -> PathBuf {
    partial.with_extension("etag")
}

pub(super) fn remove_if_there(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}
