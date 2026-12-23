//! The local bearer token: made on first start into a file only this user
//! can read, and presented by every connection (ADR-0008, ADR-0034).

use std::fmt;
use std::io;
use std::path::Path;

use studio_core::api::Role;

use crate::private_file::{Draft, hex, random_bytes, read_private};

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
        match read_private(path, OTHERWISE) {
            Ok(contents) => Self::from_file(path, &contents),
            Err(error) if error.kind() == io::ErrorKind::NotFound => match Self::create(path) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    // Another engine made it first.
                    Self::from_file(path, &read_private(path, OTHERWISE)?)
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
        let secret = hex(&random_bytes::<32>()?);
        Draft::beside(path, &secret)?.link_new(path)?;
        Ok(AccessToken { secret })
    }

    fn from_file(path: &Path, contents: &str) -> io::Result<AccessToken> {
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

/// What to do with a token file others can read, other than fix its mode.
const OTHERWISE: &str = "delete it to make a new token";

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
