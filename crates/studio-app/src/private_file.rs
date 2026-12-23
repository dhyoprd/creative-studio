//! Files only this user can read: the bearer token's and the Provider Keys'
//! (ADR-0008, ADR-0034). On Unix that is mode 0600 in a 0700 directory. On
//! Windows it relies on the user profile's default ACL, which admits only
//! this user.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// A file written beside its final place, for its writer to move there whole.
/// Whatever is left of it is removed on drop.
pub(crate) struct Draft {
    path: PathBuf,
}

impl Draft {
    /// Writes `contents` to a new file beside `path` that only this user can
    /// read, making the directory if there is none.
    pub(crate) fn beside(path: &Path, contents: &str) -> io::Result<Draft> {
        if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            create_private_dir(dir)?;
        }
        let mut draft = path.as_os_str().to_owned();
        draft.push(format!(".{}.new", hex(&random_bytes::<8>()?)));
        let draft = Draft {
            path: PathBuf::from(draft),
        };
        write_private(&draft.path, contents)?;
        Ok(draft)
    }

    /// Links the file into place at `path`. Fails with `AlreadyExists` if
    /// there is one already.
    pub(crate) fn link_new(self, path: &Path) -> io::Result<()> {
        std::fs::hard_link(&self.path, path)
    }

    /// Moves the file into place at `path`, over any file there.
    pub(crate) fn replace(self, path: &Path) -> io::Result<()> {
        std::fs::rename(&self.path, path)
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Reads the file at `path`, or refuses with `PermissionDenied` if other
/// users can read it. The error says how to fix that, but for `otherwise`:
/// what else the user can do.
pub(crate) fn read_private(path: &Path, otherwise: &str) -> io::Result<String> {
    let mut file = File::open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = file.metadata()?.permissions().mode();
        if mode & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} can be read by other users (mode {:o}); make it user-only \
                     with chmod 600, or {otherwise}",
                    path.display(),
                    mode & 0o777
                ),
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = otherwise;
    let mut contents = String::new();
    file.read_to_string(&mut contents)?;
    Ok(contents)
}

pub(crate) fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(bytes)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Writes `contents` to a new file at `path` that only this user can read.
fn write_private(path: &Path, contents: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(format!("{contents}\n").as_bytes())?;
    file.sync_all()
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}
