//! Which licences the user has accepted. Each acceptance is for one licence of
//! one very file, so a file that changes, or comes under another licence,
//! asks again.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use studio_core::{Licence, WeightFile, WeightHash, WeightManifest};

/// The file they are remembered in, for every engine of this user.
pub(super) struct Acceptances {
    pub file: PathBuf,
}

#[derive(Default, Serialize, Deserialize)]
struct Record {
    accepted: Vec<Accepted>,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
struct Accepted {
    licence: String,
    url: String,
    /// The SHA-256 of the weight file it was accepted for.
    file: WeightHash,
}

impl Accepted {
    fn of(file: &WeightFile) -> Accepted {
        Accepted {
            licence: file.licence.id.clone(),
            url: file.licence.url.clone(),
            file: file.sha256,
        }
    }
}

impl Acceptances {
    /// The licences of `manifest` that need accepting and weren't, each once.
    pub fn missing(&self, manifest: &WeightManifest) -> io::Result<Vec<Licence>> {
        let mut missing = Vec::new();
        if needing(manifest).next().is_none() {
            return Ok(missing);
        }
        let record = self.read()?;
        for file in needing(manifest) {
            let accepted = record.accepted.contains(&Accepted::of(file));
            if !accepted && !missing.contains(&file.licence) {
                missing.push(file.licence.clone());
            }
        }
        Ok(missing)
    }

    /// Remembers that the user accepts what `manifest` needs accepted.
    pub fn accept(&self, manifest: &WeightManifest) -> io::Result<()> {
        if self.missing(manifest)?.is_empty() {
            return Ok(());
        }
        let dir = match self.file.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir,
            _ => ".".as_ref(),
        };
        std::fs::create_dir_all(dir)?;
        // Another engine may be adding one of its own.
        let _alone = self.lock()?;
        let mut record = self.read()?;
        for file in needing(manifest) {
            let accepted = Accepted::of(file);
            if !record.accepted.contains(&accepted) {
                record.accepted.push(accepted);
            }
        }
        // Whoever reads it meanwhile sees the old or the new one, whole.
        let path = self.beside(".new");
        let mut draft = File::create(&path)?;
        serde_json::to_writer_pretty(&mut draft, &record)?;
        draft.write_all(b"\n")?;
        draft.sync_all()?;
        drop(draft);
        std::fs::rename(path, &self.file)
    }

    fn read(&self) -> io::Result<Record> {
        let text = match std::fs::read(&self.file) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Record::default()),
            Err(error) => return Err(error),
        };
        serde_json::from_slice(&text).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "{} holds no accepted licences; delete it to be asked again",
                    self.file.display()
                ),
            )
        })
    }

    /// Waits for the lock on the record, which is released on drop.
    fn lock(&self) -> io::Result<File> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.beside(".lock"))?;
        file.lock()?;
        Ok(file)
    }

    /// The path of the record with `suffix` after its name.
    fn beside(&self, suffix: &str) -> PathBuf {
        let mut path = self.file.clone().into_os_string();
        path.push(suffix);
        path.into()
    }
}

fn needing(manifest: &WeightManifest) -> impl Iterator<Item = &WeightFile> {
    manifest
        .files
        .iter()
        .filter(|file| !file.licence.permissive)
}
