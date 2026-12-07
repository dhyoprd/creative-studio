//! The local bearer token: made on first start into a file only this user
//! can read, and presented by every connection (ADR-0008, ADR-0034).

use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::Path;

use studio_core::api::Role;

/// The engine's local token. Its Role is `full`: Pairing, which grants
/// others, comes with `--listen` in M12.
pub struct AccessToken {
    secret: String,
}

impl AccessToken {
    /// Reads the token at `path`, or makes one there if there is none yet.
    /// On Unix the file is created with mode 0600 in a 0700 directory, and a
    /// token file that others can read is refused. On Windows it relies on
    /// the user profile's default ACL, which admits only this user.
    pub fn load_or_create(path: &Path) -> io::Result<AccessToken> {
        match std::fs::read_to_string(path) {
            Ok(contents) => Self::from_file(path, &contents),
            Err(error) if error.kind() == io::ErrorKind::NotFound => match Self::create(path) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    // Another engine made it first.
                    Self::from_file(path, &std::fs::read_to_string(path)?)
                }
                created => created,
            },
            Err(error) => Err(error),
        }
    }

    pub fn role(&self) -> Role {
        Role::Full
    }

    /// Whether `presented` is this token, compared in constant time.
    pub fn admits(&self, presented: &str) -> bool {
        let (ours, theirs) = (self.secret.as_bytes(), presented.as_bytes());
        ours.len() == theirs.len()
            && ours
                .iter()
                .zip(theirs)
                .fold(0, |difference, (a, b)| difference | (a ^ b))
                == 0
    }

    fn create(path: &Path) -> io::Result<AccessToken> {
        if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            create_private_dir(dir)?;
        }
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(io::Error::other)?;
        let secret: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(path)?;
        file.write_all(format!("{secret}\n").as_bytes())?;
        file.sync_all()?;
        Ok(AccessToken { secret })
    }

    fn from_file(path: &Path, contents: &str) -> io::Result<AccessToken> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path)?.permissions().mode();
            if mode & 0o077 != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "{} can be read by other users (mode {:o}); make it user-only \
                         with chmod 600, or delete it to make a new token",
                        path.display(),
                        mode & 0o777
                    ),
                ));
            }
        }
        let secret = contents.trim();
        if secret.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "{} holds no token; delete it to make a new one",
                    path.display()
                ),
            ));
        }
        Ok(AccessToken {
            secret: secret.to_owned(),
        })
    }
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccessToken(..)")
    }
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}
