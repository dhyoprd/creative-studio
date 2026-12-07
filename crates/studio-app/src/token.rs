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

    /// Writes a new token beside `path`, then links it into place, so no
    /// other engine ever reads a half-written file. Fails with
    /// `AlreadyExists` if another engine made one first.
    fn create(path: &Path) -> io::Result<AccessToken> {
        if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            create_private_dir(dir)?;
        }
        let secret = hex(&random_bytes::<32>()?);
        let mut draft = path.as_os_str().to_owned();
        draft.push(format!(".{}.new", hex(&random_bytes::<8>()?)));
        let draft = std::path::PathBuf::from(draft);
        let written =
            write_private(&draft, &secret).and_then(|()| std::fs::hard_link(&draft, path));
        let _ = std::fs::remove_file(&draft);
        written.map(|()| AccessToken { secret })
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

fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Writes `secret` to a new file at `path` that only this user can read.
fn write_private(path: &Path, secret: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(format!("{secret}\n").as_bytes())?;
    file.sync_all()
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engines_starting_together_all_get_the_one_token_that_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private").join("engine.token");

        let tokens: Vec<_> = std::thread::scope(|scope| {
            let starts: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| AccessToken::load_or_create(&path).unwrap()))
                .collect();
            starts
                .into_iter()
                .map(|start| start.join().unwrap())
                .collect()
        });

        let written = std::fs::read_to_string(&path).unwrap();
        for token in &tokens {
            assert!(token.admits(written.trim()));
        }
        let leftovers = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(leftovers, 1, "only the token file is left");
    }
}
