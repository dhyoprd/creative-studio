//! The weights of local Models: what a manifest pins, and the store that
//! downloads, checks and keeps the files (ADR-0023, ADR-0035). `studio-ml`
//! implements the store and the composition root injects it (ADR-0018).

use std::fmt;
use std::ops::ControlFlow;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::blobs::{hex, parse_hex};
use crate::providers::{EndpointId, ModelId, OutputRights};

/// The SHA-256 of a weight file, by which it is pinned and stored. On the
/// wire it is 64 lowercase hex digits.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WeightHash([u8; 32]);

impl WeightHash {
    /// The hash whose 32 bytes are `digest`.
    pub fn new(digest: [u8; 32]) -> WeightHash {
        WeightHash(digest)
    }

    /// Parses 64 lowercase hex digits.
    pub fn from_hex(text: &str) -> Option<WeightHash> {
        parse_hex(text).map(WeightHash)
    }
}

impl fmt::Display for WeightHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex(&self.0))
    }
}

impl fmt::Debug for WeightHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WeightHash({self})")
    }
}

impl Serialize for WeightHash {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for WeightHash {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        WeightHash::from_hex(&text).ok_or_else(|| {
            serde::de::Error::custom(format!("{text:?} is not 64 lowercase hex digits"))
        })
    }
}

impl JsonSchema for WeightHash {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "WeightHash".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "The SHA-256 of a weight file, as 64 lowercase hex digits.",
            "type": "string",
            "pattern": "^[0-9a-f]{64}$"
        })
    }
}

/// The formats a weight file may have. None of them can hold code, which is
/// why there is no other: a pickle runs what it holds when it is loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WeightFormat {
    Safetensors,
    Gguf,
    /// One file with all of its tensors inside, using only the operators
    /// ONNX Runtime brings.
    Onnx,
}

impl WeightFormat {
    /// What the name of such a file ends in, after the dot.
    pub fn extension(self) -> &'static str {
        match self {
            WeightFormat::Safetensors => "safetensors",
            WeightFormat::Gguf => "gguf",
            WeightFormat::Onnx => "onnx",
        }
    }
}

impl fmt::Display for WeightFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            WeightFormat::Safetensors => "safetensors",
            WeightFormat::Gguf => "GGUF",
            WeightFormat::Onnx => "ONNX",
        })
    }
}

/// The licence a weight file comes under.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Licence {
    /// Its SPDX id, or one of our own for a licence that has none.
    pub id: String,
    /// Its name, to show.
    pub name: String,
    /// Where to read it.
    pub url: String,
    /// Whether anyone may use the file for anything. If not, the user must
    /// accept the licence before the file is downloaded.
    pub permissive: bool,
}

/// What a file the project converted itself was made from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct ConvertedFrom {
    pub source: String,
    pub sha256: WeightHash,
}

/// One file of a Model's weights, as the catalog pins it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct WeightFile {
    /// What its Model knows it by, such as `model.safetensors`. It ends in
    /// its format's extension, and no two files of a Model share one.
    pub name: String,
    /// The `https` URL it is downloaded from.
    pub source: String,
    /// Its size in bytes, which a download may not exceed.
    pub size: u64,
    pub sha256: WeightHash,
    pub format: WeightFormat,
    pub licence: Licence,
    /// What may be done with what the Model makes from it.
    pub output_rights: OutputRights,
    /// Given for a conversion of ours, what it was made from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converted_from: Option<ConvertedFrom>,
}

/// The weights of one local Endpoint: one build of a Model (ADR-0023).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct WeightManifest {
    pub endpoint: EndpointId,
    pub model: ModelId,
    pub files: Vec<WeightFile>,
}

impl WeightManifest {
    /// The size of all its files, in bytes.
    pub fn size(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }

    /// Whether the two have a file in common, which is then stored once.
    pub fn shares_a_file_with(&self, other: &WeightManifest) -> bool {
        self.files.iter().any(|file| {
            other
                .files
                .iter()
                .any(|theirs| theirs.sha256 == file.sha256)
        })
    }
}

/// Where a local Model's weights are at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ModelState {
    /// Some of the files are missing. Part of them may be there already, as
    /// `disk_use` says; a download carries on from that.
    NotDownloaded,
    /// This engine, or another one on this machine, is downloading them, and
    /// has `received` of `total` bytes.
    Downloading { received: u64, total: u64 },
    /// This engine is comparing the files with their hashes, and has read
    /// `checked` of `total` bytes.
    Verifying { checked: u64, total: u64 },
    /// Every file is there.
    Downloaded,
}

/// A local Model's weights as clients see them: one build of a Model, which
/// is one Endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ModelStatus {
    pub manifest: WeightManifest,
    pub state: ModelState,
    /// The bytes its files take on this disk now, unfinished ones included.
    /// A file it shares with another Model counts for both.
    pub disk_use: u64,
    /// Whether something on this machine is using a file that deleting the
    /// Model would remove, so that it can't be deleted now.
    pub in_use: bool,
    /// The licences the user must accept before it can be downloaded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub licences_to_accept: Vec<Licence>,
    /// Why the last download or verification since the engine started failed.
    /// It goes when the next one starts, or when the Model is deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<WeightFailure>,
}

/// What went wrong with a Model's weights. None of them quotes a URL, which
/// may be signed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "failure", rename_all = "snake_case")]
pub enum WeightFailure {
    /// The file isn't the one the manifest pins. It was deleted.
    #[error(
        "{file} is not the file it should be, so it was deleted: its SHA-256 should be \
         {expected} and is {actual}"
    )]
    HashMismatch {
        file: String,
        expected: WeightHash,
        actual: WeightHash,
    },
    /// What the source sends is longer or shorter than the manifest says. It
    /// was not kept. `actual` is how long, if that is known.
    #[error(
        "{file} should be {expected} bytes long and its source sends {}, so it was not kept",
        actual.map_or("more".to_owned(), |actual| actual.to_string())
    )]
    WrongSize {
        file: String,
        expected: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actual: Option<u64>,
    },
    /// The file isn't in the format the manifest gives, or is an ONNX file
    /// that wants code or data from outside itself. It was not kept.
    #[error("{file} was refused as {format} weights: {reason}")]
    WrongFormat {
        file: String,
        format: WeightFormat,
        reason: String,
    },
    /// The disk has too little space. What was downloaded is kept.
    #[error("the disk needs {needed} more bytes for the weights and has {available} free")]
    NoSpace { needed: u64, available: u64 },
    /// The source couldn't be reached, broke off or said no, for `reason`.
    /// What was downloaded is kept.
    #[error("{file} could not be downloaded: {reason}")]
    Source { file: String, reason: String },
    /// The store itself can't be read or written, for `reason`.
    #[error("the weight store can't be used: {reason}")]
    Store { reason: String },
}

/// Why a [`WeightStore`] did not do as asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WeightError {
    /// The user hasn't accepted these licences.
    #[error(
        "the user has not accepted {}",
        licences.iter().map(|licence| licence.name.as_str()).collect::<Vec<_>>().join(", ")
    )]
    LicenceNotAccepted { licences: Vec<Licence> },
    /// The weights, or some of them, aren't there.
    #[error(
        "the weights of {endpoint} are not downloaded; download them on the Models page or with \
         `studio-app models pull {endpoint}`"
    )]
    NotDownloaded { endpoint: EndpointId },
    /// Something on this machine is using them.
    #[error("the weights are in use")]
    InUse,
    /// Something on this machine is downloading them.
    #[error("the weights are being downloaded")]
    Busy,
    /// Whoever asked for it no longer wants it.
    #[error("it was cancelled")]
    Cancelled,
    #[error(transparent)]
    Failed(#[from] WeightFailure),
}

/// How far a download or verification is, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeightProgress {
    pub done: u64,
    pub total: u64,
}

/// Hears how far a download or verification is, and says whether to go on.
pub type WeightWatch<'a> = dyn FnMut(WeightProgress) -> ControlFlow<()> + 'a;

/// Keeps the weights of local Models in one per-user place, which every
/// project and every engine of this user on this machine shares.
///
/// Its calls block, a download for as long as it takes, so none belongs on an
/// async worker thread. A download or verification calls its watch first once
/// nothing speaks against it any more, then several times a second whether or
/// not there is progress, and stops with [`WeightError::Cancelled`] when the
/// watch breaks.
pub trait WeightStore: Send + Sync {
    /// The manifest of every local Endpoint in this build's catalog.
    fn manifests(&self) -> &[WeightManifest];

    /// How the weights of `manifest` stand, as this machine's disk and the
    /// engines on it say. It never fails: a store that can't be read is
    /// [`ModelStatus::last_failure`].
    fn status(&self, manifest: &WeightManifest) -> ModelStatus;

    /// Remembers that the user accepts every licence of `manifest` that needs
    /// it, each for the very file it comes with.
    fn accept_licences(&self, manifest: &WeightManifest) -> Result<(), WeightError>;

    /// Makes sure that every file of `manifest` is there, downloading what is
    /// missing. If someone else is downloading a file, it waits for that, and
    /// takes over where they stop. What an unfinished download has is kept.
    fn download(
        &self,
        manifest: &WeightManifest,
        watch: &mut WeightWatch<'_>,
    ) -> Result<(), WeightError>;

    /// Compares every file of `manifest` with its hash, and deletes those that
    /// don't match. Refused while anything uses them.
    fn verify(
        &self,
        manifest: &WeightManifest,
        watch: &mut WeightWatch<'_>,
    ) -> Result<(), WeightError>;

    /// Deletes the files of `manifest`, unfinished ones included, except those
    /// that another downloaded Model needs too. Refused while anything uses or
    /// downloads them. With nothing there it does nothing.
    fn delete(&self, manifest: &WeightManifest) -> Result<(), WeightError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    // SHA-256("abc"), from FIPS 180-2, appendix B.1.
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn a_hash_is_64_lowercase_hex_digits() {
        let hash = WeightHash::from_hex(ABC).unwrap();

        assert_eq!(hash.to_string(), ABC);
        assert_eq!(serde_json::to_value(hash).unwrap(), ABC);
        assert_eq!(WeightHash::from_hex(&ABC.to_uppercase()), None);
        assert_eq!(WeightHash::from_hex(&ABC[1..]), None);
    }
}
