//! Locks on weight files that hold between processes. The operating system
//! releases one when its holder closes it or dies, on macOS, Linux and
//! Windows alike, so none is ever left behind. Their files are empty and stay:
//! deleting one could give two holders a lock each.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use studio_core::WeightHash;

/// How long a lock that seems taken may only be so because another engine is
/// looking whether it is.
const GLANCE: Duration = Duration::from_millis(5);
/// The same for work that is refused if it can't have the lock.
const PATIENCE: Duration = Duration::from_millis(300);
const RETRY: Duration = Duration::from_millis(1);

/// What a lock on a file is for.
#[derive(Clone, Copy)]
pub(super) enum Purpose {
    /// Writing its partial download. Exclusive.
    Download,
    /// Reading the finished file, which many can at once, or exclusively
    /// checking or removing it.
    Use,
}

pub(super) struct Locks {
    pub dir: PathBuf,
}

/// A lock, held until this is dropped.
pub(super) struct Held(File);

impl Drop for Held {
    fn drop(&mut self) {
        // Closing it would do, but Windows may take its time over that.
        let _ = self.0.unlock();
    }
}

impl Locks {
    /// The lock for this caller alone, if nobody has it now.
    pub fn exclusive(&self, hash: &WeightHash, purpose: Purpose) -> io::Result<Option<Held>> {
        let file = self.file(hash, purpose, true)?;
        taken(file.try_lock()).map(|taken| (!taken).then_some(Held(file)))
    }

    /// [`Locks::exclusive`], waiting out whoever only looks.
    pub fn exclusive_patiently(
        &self,
        hash: &WeightHash,
        purpose: Purpose,
    ) -> io::Result<Option<Held>> {
        let file = self.file(hash, purpose, true)?;
        let free = eventually(PATIENCE, || taken(file.try_lock()).map(|taken| !taken))?;
        Ok(free.then_some(Held(file)))
    }

    /// The lock together with others who share it, unless someone has it
    /// alone now.
    pub fn shared(&self, hash: &WeightHash, purpose: Purpose) -> io::Result<Option<Held>> {
        let file = self.file(hash, purpose, true)?;
        taken(file.try_lock_shared()).map(|taken| (!taken).then_some(Held(file)))
    }

    /// Whether anyone has the lock. It leaves no trace.
    pub fn is_held(&self, hash: &WeightHash, purpose: Purpose) -> io::Result<bool> {
        let file = match self.file(hash, purpose, false) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        let free = eventually(GLANCE, || {
            let tried = match purpose {
                // Only ever held exclusively, so looking needn't be.
                Purpose::Download => file.try_lock_shared(),
                Purpose::Use => file.try_lock(),
            };
            taken(tried).map(|taken| !taken)
        })?;
        if free {
            file.unlock()?;
        }
        Ok(!free)
    }

    fn file(&self, hash: &WeightHash, purpose: Purpose, create: bool) -> io::Result<File> {
        let extension = match purpose {
            Purpose::Download => "download",
            Purpose::Use => "use",
        };
        if create {
            std::fs::create_dir_all(&self.dir)?;
        }
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(create)
            .truncate(false)
            .open(self.dir.join(format!("{hash}.{extension}")))
    }
}

fn taken(tried: Result<(), TryLockError>) -> io::Result<bool> {
    match tried {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// Whether `attempt` succeeds within `patience`.
fn eventually(
    patience: Duration,
    mut attempt: impl FnMut() -> io::Result<bool>,
) -> io::Result<bool> {
    let began = Instant::now();
    loop {
        if attempt()? {
            return Ok(true);
        }
        if began.elapsed() >= patience {
            return Ok(false);
        }
        std::thread::sleep(RETRY);
    }
}
