//! The weight store: downloads the files a Model's manifest pins, checks them
//! and keeps them in one per-user folder, shared by every project and every
//! engine on the machine (ADR-0023, ADR-0035).
//!
//! ```text
//! <dir>/files/<sha256>           a complete, checked, read-only file
//! <dir>/partial/<sha256>.part    what a download has so far
//! <dir>/partial/<sha256>.etag    which version at the source that is of
//! <dir>/locks/<sha256>.download  held by whoever writes the partial file
//! <dir>/locks/<sha256>.use       shared by whoever reads the complete one
//! ```
//!
//! - A download is untrusted until its SHA-256 matches. Only then is its
//!   format checked, by its own bytes, and only after that does it get its
//!   final name. Nothing else ever puts a file there.
//! - What coordinates two Jobs coordinates two engines: the locks are the
//!   operating system's, which releases those of a process that dies. Whoever
//!   needs a file that someone else is downloading waits, and carries on with
//!   the partial file if that download stops.
//! - A Job that reads weights holds a [`Lease`]. While it does, they can't be
//!   deleted or verified, by any engine.

mod disk;
mod download;
mod format;
mod licences;
mod locks;
pub(crate) mod onnx;
mod partial;
mod pulse;

#[cfg(feature = "test-provider")]
pub mod fixtures;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use studio_core::{
    CancelSignal, ConsentGap, Licence, ModelState, ModelStatus, WeightError, WeightFailure,
    WeightFile, WeightHash, WeightManifest, WeightStore, WeightWatch,
};

pub use disk::Disk;

use crate::ProvidersConfig;
use crate::http::Http;
use crate::local;
use disk::ThisDisk;
use download::Download;
use format::Flaw;
use licences::Acceptances;
use locks::{Held, Locks, Purpose};
use partial::Partial;
use pulse::{Pulse, TICK};

/// The manifest of every local Endpoint this build offers. Those of the
/// fixtures are among them only with the `test-provider` feature, and
/// [`fixtures::Z_IMAGES`] not even then: they make pictures for nothing, so
/// routing would prefer them in tests that aren't about them. [`catalog_for`]
/// has them where they are asked for.
pub fn catalog() -> Vec<WeightManifest> {
    #[cfg(feature = "test-provider")]
    {
        let mut fixtures = fixtures::manifests();
        fixtures.retain(|manifest| !fixtures::Z_IMAGES.contains(&&*manifest.endpoint.0));
        [local::manifests(), fixtures].concat()
    }
    #[cfg(not(feature = "test-provider"))]
    {
        local::manifests()
    }
}

/// The [`catalog`] of an engine whose Providers are set up as `config` says.
pub fn catalog_for(config: &ProvidersConfig) -> Vec<WeightManifest> {
    #[cfg(feature = "test-provider")]
    if config.test_z_image {
        return [catalog(), fixtures::z_image_manifests().into()].concat();
    }
    #[cfg(not(feature = "test-provider"))]
    let _ = config;
    catalog()
}

/// Where a [`Store`] keeps things. Neither is made before it is needed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreConfig {
    /// The folder of the weights: this user's own, and no cache that
    /// something may empty.
    pub dir: PathBuf,
    /// The file that remembers which licences the user accepted, and what
    /// Jobs may download.
    pub licences_file: PathBuf,
    /// Whether Jobs may download weights at all, once the user agreed.
    pub jobs_download: bool,
}

/// The weight store. Any number of them, in any number of processes, can
/// share a folder.
pub struct Store {
    dir: PathBuf,
    manifests: Vec<WeightManifest>,
    locks: Locks,
    acceptances: Acceptances,
    jobs_download: bool,
    providers: ProvidersConfig,
    disk: Arc<dyn Disk>,
}

/// The files of one Model, held for reading. They stay as they are until it is
/// dropped, or its process ends.
pub struct Lease {
    files: Vec<(String, PathBuf)>,
    _held: Vec<Held>,
}

impl Lease {
    /// Where the file is that the manifest calls `name`. Panics if it lists no
    /// such file.
    pub fn path(&self, name: &str) -> &Path {
        let found = self.files.iter().find(|(file, _)| file == name);
        &found.unwrap_or_else(|| panic!("no weight file {name}")).1
    }
}

impl Store {
    /// The store in `config`'s folder, for the Models of `manifests`. It
    /// reaches their sources as `providers` says, which only a test build
    /// reads.
    pub fn new(
        config: StoreConfig,
        manifests: Vec<WeightManifest>,
        providers: &ProvidersConfig,
    ) -> Store {
        Store {
            locks: Locks {
                dir: config.dir.join("locks"),
            },
            dir: config.dir,
            manifests,
            acceptances: Acceptances {
                file: config.licences_file,
            },
            jobs_download: config.jobs_download,
            providers: providers.clone(),
            disk: Arc::new(ThisDisk),
        }
    }

    /// The same store, on `disk` instead of this machine's.
    #[cfg(feature = "test-provider")]
    pub fn on_disk(mut self, disk: Arc<dyn Disk>) -> Store {
        self.disk = disk;
        self
    }

    /// Holds the files of `manifest` for reading, for a Job to load. If they
    /// are being verified or deleted, it waits for that, until `cancel` is
    /// set. It blocks, so it doesn't belong on an async worker thread.
    pub fn open(
        &self,
        manifest: &WeightManifest,
        cancel: &CancelSignal,
    ) -> Result<Lease, WeightError> {
        // Before any lock, so that asking about a Model nobody downloaded
        // leaves nothing behind.
        self.require(manifest)?;
        let held = loop {
            if cancel.is_cancelled() {
                return Err(WeightError::Cancelled);
            }
            let locks = manifest.files.iter();
            let locks = locks.map(|file| self.locks.shared(&file.sha256, Purpose::Use));
            let locks: io::Result<Option<Vec<Held>>> = locks.collect();
            match locks.map_err(store)? {
                Some(held) => break held,
                None => std::thread::sleep(TICK),
            }
        };
        self.require(manifest)?;
        let path = |file: &WeightFile| (file.name.clone(), self.complete_path(&file.sha256));
        Ok(Lease {
            files: manifest.files.iter().map(path).collect(),
            _held: held,
        })
    }

    /// Fails unless every file of `manifest` is there.
    fn require(&self, manifest: &WeightManifest) -> Result<(), WeightError> {
        if self.has_all(manifest).map_err(store)? {
            Ok(())
        } else {
            Err(WeightError::NotDownloaded {
                endpoint: manifest.endpoint.clone(),
            })
        }
    }

    fn complete_path(&self, hash: &WeightHash) -> PathBuf {
        self.dir.join("files").join(hash.to_string())
    }

    fn partial_path(&self, hash: &WeightHash) -> PathBuf {
        self.dir.join("partial").join(format!("{hash}.part"))
    }

    fn has_all(&self, manifest: &WeightManifest) -> io::Result<bool> {
        for file in &manifest.files {
            if !self.has(file)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether `file` is there. Its hash was checked before it got its name
    /// (ADR-0023), so here its size will do.
    fn has(&self, file: &WeightFile) -> io::Result<bool> {
        Ok(size_of(&self.complete_path(&file.sha256))? == Some(file.size))
    }

    /// How much of `file` is there, complete or not.
    fn held(&self, file: &WeightFile) -> io::Result<u64> {
        if self.has(file)? {
            return Ok(file.size);
        }
        let partial = size_of(&self.partial_path(&file.sha256))?;
        Ok(partial.unwrap_or(0).min(file.size))
    }

    /// The files of `manifest` that deleting it would remove: those no other
    /// Model that is complete needs.
    fn removable<'a>(&self, manifest: &'a WeightManifest) -> io::Result<Vec<&'a WeightFile>> {
        let mut needed = Vec::new();
        for other in &self.manifests {
            if other.endpoint != manifest.endpoint
                && other.shares_a_file_with(manifest)
                && self.has_all(other)?
            {
                needed.extend(other.files.iter().map(|file| file.sha256));
            }
        }
        let files = manifest.files.iter();
        Ok(files
            .filter(|file| !needed.contains(&file.sha256))
            .collect())
    }

    /// [`WeightStore::status`], or why the store can't be read.
    fn look(&self, manifest: &WeightManifest) -> io::Result<ModelStatus> {
        let (mut disk_use, mut received, mut downloading) = (0, 0, false);
        for file in &manifest.files {
            let hash = &file.sha256;
            received += self.held(file)?;
            for path in [self.complete_path(hash), self.partial_path(hash)] {
                disk_use += size_of(&path)?.unwrap_or(0);
            }
            downloading |= !self.has(file)? && self.locks.is_held(hash, Purpose::Download)?;
        }
        let mut in_use = false;
        for file in self.removable(manifest)? {
            in_use |= self.locks.is_held(&file.sha256, Purpose::Use)?;
        }
        Ok(ModelStatus {
            manifest: manifest.clone(),
            state: if self.has_all(manifest)? {
                ModelState::Downloaded
            } else if downloading {
                ModelState::Downloading {
                    received,
                    total: manifest.size(),
                }
            } else {
                ModelState::NotDownloaded
            },
            disk_use,
            in_use,
            licences_to_accept: self.acceptances.missing(manifest)?,
            last_failure: None,
        })
    }

    /// How many bytes can still be written where `dir` is.
    pub(crate) fn available(&self, dir: &Path) -> io::Result<u64> {
        self.disk.available(dir)
    }

    /// Fails if the disk has no room for what `manifest` still lacks.
    fn require_space(&self, manifest: &WeightManifest) -> Result<(), WeightError> {
        let mut held = 0;
        for file in &manifest.files {
            held += self.held(file).map_err(store)?;
        }
        let needed = manifest.size() - held;
        let available = self.disk.available(&self.dir).map_err(store)?;
        if needed > available {
            return Err(WeightFailure::NoSpace { needed, available }.into());
        }
        Ok(())
    }

    /// Makes sure `file` is there, by downloading it or by waiting for whoever
    /// is.
    fn fetch(&self, file: &WeightFile, pulse: &mut Pulse<'_, '_>) -> Result<(), WeightError> {
        loop {
            if self.has(file).map_err(store)? {
                return Ok(());
            }
            let lock = self.locks.exclusive(&file.sha256, Purpose::Download);
            if let Some(_alone) = lock.map_err(store)? {
                // It may have been completed since.
                if self.has(file).map_err(store)? {
                    return Ok(());
                }
                return self.download_file(file, pulse);
            }
            pulse.beat(self.held(file).map_err(store)?)?;
            std::thread::sleep(TICK);
        }
    }

    /// Downloads what is missing of `file`, checks it and gives it its final
    /// name. The caller holds its download lock.
    fn download_file(
        &self,
        file: &WeightFile,
        pulse: &mut Pulse<'_, '_>,
    ) -> Result<(), WeightError> {
        let hash = &file.sha256;
        let complete = self.complete_path(hash);
        if size_of(&complete).map_err(store)?.is_some() {
            // Something cut it short, as its size is wrong.
            let alone = self.locks.exclusive_patiently(hash, Purpose::Use);
            let Some(_alone) = alone.map_err(store)? else {
                return Err(WeightError::InUse);
            };
            remove_read_only(&complete).map_err(store)?;
        }
        let path = self.partial_path(hash);
        let actual = match self.fill(file, &path, pulse) {
            Ok(actual) => actual,
            Err(error) => {
                if let WeightError::Failed(WeightFailure::WrongSize { .. }) = error {
                    partial::discard(&path).map_err(store)?;
                }
                return Err(error);
            }
        };
        if actual != *hash {
            partial::discard(&path).map_err(store)?;
            return Err(mismatch(file, actual));
        }
        match format::check(&path, file) {
            Ok(()) => {}
            Err(Flaw::Unreadable(error)) => return Err(store(error)),
            Err(Flaw::Refused(reason)) => {
                partial::discard(&path).map_err(store)?;
                return Err(wrong_format(file, reason));
            }
        }
        publish(&path, &complete).map_err(store)?;
        // It is only a leftover now.
        let _ = partial::discard(&path);
        Ok(())
    }

    /// Completes the partial `file` at `path`, and returns its hash.
    fn fill(
        &self,
        file: &WeightFile,
        path: &Path,
        pulse: &mut Pulse<'_, '_>,
    ) -> Result<WeightHash, WeightError> {
        let held = self.held(file).map_err(store)?;
        let opened = Partial::open(path, file.size, &*self.disk, || {
            pulse.beat(held).map_err(Stopped::from)
        });
        let mut partial = opened.map_err(WeightError::from)?;
        let download = Download {
            file,
            http: Http::new(&self.providers),
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(store)?;
        let finished = runtime.block_on(download.finish(&mut partial, pulse));
        // It may still be looking up a host nobody waits for.
        runtime.shutdown_background();
        finished?;
        partial.finish()
    }

    /// The locks for `purpose` on all of `files`, if they can be had.
    fn alone(&self, files: &[&WeightFile], purpose: Purpose) -> io::Result<Option<Vec<Held>>> {
        let locks = files.iter();
        locks
            .map(|file| self.locks.exclusive_patiently(&file.sha256, purpose))
            .collect()
    }
}

impl WeightStore for Store {
    fn manifests(&self) -> &[WeightManifest] {
        &self.manifests
    }

    fn status(&self, manifest: &WeightManifest) -> ModelStatus {
        self.look(manifest).unwrap_or_else(|error| ModelStatus {
            manifest: manifest.clone(),
            state: ModelState::NotDownloaded,
            disk_use: 0,
            in_use: false,
            licences_to_accept: licences_with_conditions(manifest),
            last_failure: Some(store_failure(error)),
        })
    }

    fn is_downloaded(&self, manifest: &WeightManifest) -> bool {
        self.has_all(manifest).unwrap_or(false)
    }

    fn lets_jobs_download(&self) -> bool {
        self.jobs_download
    }

    fn consent_gap(&self, manifest: &WeightManifest) -> ConsentGap {
        self.acceptances
            .gap(manifest)
            .unwrap_or_else(|_| ConsentGap {
                download: true,
                licences: licences_with_conditions(manifest),
            })
    }

    fn agree_to_download(&self, manifest: &WeightManifest) -> Result<(), WeightError> {
        self.acceptances.agree(manifest).map_err(store)
    }

    fn accept_licences(&self, manifest: &WeightManifest) -> Result<(), WeightError> {
        self.acceptances.accept(manifest).map_err(store)
    }

    fn download(
        &self,
        manifest: &WeightManifest,
        watch: &mut WeightWatch<'_>,
    ) -> Result<(), WeightError> {
        for file in &manifest.files {
            let extension = Path::new(&file.name).extension();
            if extension.is_none_or(|extension| extension != file.format.extension()) {
                return Err(wrong_format(
                    file,
                    format!("its name doesn't end in .{}", file.format.extension()),
                ));
            }
        }
        let licences = self.acceptances.missing(manifest).map_err(store)?;
        if !licences.is_empty() {
            return Err(WeightError::LicenceNotAccepted { licences });
        }
        if self.has_all(manifest).map_err(store)? {
            return Ok(());
        }
        for folder in ["files", "partial"] {
            std::fs::create_dir_all(self.dir.join(folder)).map_err(store)?;
        }
        let mut pulse = Pulse::new(watch, manifest.size());
        loop {
            self.require_space(manifest)?;
            for file in &manifest.files {
                let mut others = 0;
                for other in manifest.files.iter().filter(|other| other != &file) {
                    others += self.held(other).map_err(store)?;
                }
                pulse.count_from(others);
                pulse.beat(self.held(file).map_err(store)?)?;
                self.fetch(file, &mut pulse)?;
            }
            // While later files came, an earlier one can have been deleted with
            // another Model that shares it.
            if self.has_all(manifest).map_err(store)? {
                return Ok(());
            }
        }
    }

    fn verify(
        &self,
        manifest: &WeightManifest,
        watch: &mut WeightWatch<'_>,
    ) -> Result<(), WeightError> {
        let not_downloaded = || WeightError::NotDownloaded {
            endpoint: manifest.endpoint.clone(),
        };
        // One cut short is to be found damaged, not missing, so `has` is no
        // help here.
        let all_there = || -> Result<bool, WeightError> {
            for file in &manifest.files {
                let size = size_of(&self.complete_path(&file.sha256));
                if size.map_err(store)?.is_none() {
                    return Ok(false);
                }
            }
            Ok(true)
        };
        if !all_there()? {
            return Err(not_downloaded());
        }
        let files: Vec<_> = manifest.files.iter().collect();
        let alone = self.alone(&files, Purpose::Use).map_err(store)?;
        let _alone = alone.ok_or(WeightError::InUse)?;
        if !all_there()? {
            return Err(not_downloaded());
        }
        let mut pulse = Pulse::new(watch, manifest.size());
        pulse.beat(0)?;
        let (mut done, mut damaged) = (0, None);
        for file in files {
            let path = self.complete_path(&file.sha256);
            let mut read = 0;
            let actual = partial::hash_of(&path, |more| {
                read += more;
                pulse.beat(done + read).map_err(Stopped::from)
            })
            .map_err(WeightError::from)?;
            done += file.size;
            if actual != file.sha256 {
                remove_read_only(&path).map_err(store)?;
                damaged.get_or_insert(mismatch(file, actual));
            }
        }
        damaged.map_or(Ok(()), Err)
    }

    fn delete(&self, manifest: &WeightManifest) -> Result<(), WeightError> {
        let mut there = self.removable(manifest).map_err(store)?;
        let unwanted = there.clone();
        // Without a trace of it on disk there is nothing to lock either.
        there.retain(|file| {
            let hash = &file.sha256;
            self.complete_path(hash).exists() || self.partial_path(hash).exists()
        });
        let downloads = self.alone(&there, Purpose::Download).map_err(store)?;
        let _downloads = downloads.ok_or(WeightError::Busy)?;
        let uses = self.alone(&there, Purpose::Use).map_err(store)?;
        let _uses = uses.ok_or(WeightError::InUse)?;
        // First, so that no Job fetches again what the user is rid of.
        self.acceptances.disagree(&unwanted).map_err(store)?;
        for file in there {
            partial::discard(&self.partial_path(&file.sha256)).map_err(store)?;
            remove_read_only(&self.complete_path(&file.sha256)).map_err(store)?;
        }
        Ok(())
    }
}

/// The licences of `manifest` that need accepting, accepted or not, each once.
fn licences_with_conditions(manifest: &WeightManifest) -> Vec<Licence> {
    let mut licences = Vec::new();
    for WeightFile { licence, .. } in &manifest.files {
        if !licence.permissive && !licences.contains(licence) {
            licences.push(licence.clone());
        }
    }
    licences
}

/// Why reading a file ended early: it couldn't be read, or the watch broke.
enum Stopped {
    Unreadable(io::Error),
    Watch(WeightError),
}

impl From<io::Error> for Stopped {
    fn from(error: io::Error) -> Stopped {
        Stopped::Unreadable(error)
    }
}

impl From<WeightError> for Stopped {
    fn from(error: WeightError) -> Stopped {
        Stopped::Watch(error)
    }
}

impl From<Stopped> for WeightError {
    fn from(stopped: Stopped) -> WeightError {
        match stopped {
            Stopped::Unreadable(error) => store(error),
            Stopped::Watch(error) => error,
        }
    }
}

/// The store couldn't be read or written.
fn store(error: io::Error) -> WeightError {
    store_failure(error).into()
}

fn store_failure(error: io::Error) -> WeightFailure {
    WeightFailure::Store {
        reason: error.to_string(),
    }
}

fn mismatch(file: &WeightFile, actual: WeightHash) -> WeightError {
    WeightError::Failed(WeightFailure::HashMismatch {
        file: file.name.clone(),
        expected: file.sha256,
        actual,
    })
}

fn wrong_format(file: &WeightFile, reason: String) -> WeightError {
    WeightError::Failed(WeightFailure::WrongFormat {
        file: file.name.clone(),
        format: file.format,
        reason,
    })
}

/// The size of the file at `path`, or none if there is no file.
fn size_of(path: &Path) -> io::Result<Option<u64>> {
    match std::fs::metadata(path) {
        Ok(found) if found.is_file() => Ok(Some(found.len())),
        Ok(_) => Err(io::Error::other(format!("{} is no file", path.display()))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Gives the checked file at `partial` its final name, and makes it read-only.
/// A crash in between leaves a sound file that can still be written.
fn publish(partial: &Path, complete: &Path) -> io::Result<()> {
    std::fs::rename(partial, complete)?;
    #[cfg(unix)]
    if let Some(dir) = complete.parent() {
        // Makes the new name durable. NTFS journals it by itself.
        std::fs::File::open(dir)?.sync_all()?;
    }
    let mut permissions = std::fs::metadata(complete)?.permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(complete, permissions)
}

/// Deletes the read-only file at `path`, if there is one.
fn remove_read_only(path: &Path) -> io::Result<()> {
    // Windows deletes no read-only file. On Unix the folder's mode decides.
    #[cfg(windows)]
    if let Ok(found) = std::fs::metadata(path) {
        let mut permissions = found.permissions();
        #[expect(
            clippy::permissions_set_readonly_false,
            reason = "it is about Unix, where this makes a file writable for all"
        )]
        permissions.set_readonly(false);
        std::fs::set_permissions(path, permissions)?;
    }
    partial::remove_if_there(path)
}
