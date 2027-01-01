//! Whether a file is what its manifest says, by its own bytes. It runs once
//! the bytes are known to be the pinned ones and before anything may load
//! them. A pickle or a library is none of the formats, whatever its
//! name or manifest says.

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

use serde::Deserialize;
use studio_core::{WeightFile, WeightFormat};

use super::onnx;

/// The longest header a safetensors file may have, which is the format's own
/// limit.
const LONGEST_HEADER: u64 = 100_000_000;
/// The longest tokenizer file, which is read whole. Those of the largest
/// vocabularies take some 30 MB.
const LONGEST_TOKENIZER: u64 = 100_000_000;
/// The GGUF versions that llama.cpp and candle read, both little-endian.
const GGUF_VERSIONS: [u32; 2] = [2, 3];

/// Why a file can't be taken.
#[derive(Debug)]
pub(super) enum Flaw {
    /// It isn't sound, for this reason.
    Refused(String),
    /// It couldn't be read.
    Unreadable(io::Error),
}

impl Flaw {
    pub fn refused<T>(reason: impl Into<String>) -> Result<T, Flaw> {
        Err(Flaw::Refused(reason.into()))
    }
}

impl From<io::Error> for Flaw {
    fn from(error: io::Error) -> Flaw {
        match error.kind() {
            io::ErrorKind::UnexpectedEof => Flaw::Refused("it ends too early".to_owned()),
            _ => Flaw::Unreadable(error),
        }
    }
}

/// Checks that what is at `path` is the format of `weights`, and needs nothing
/// but itself and what its manifest pins with it.
pub(super) fn check(path: &Path, weights: &WeightFile) -> Result<(), Flaw> {
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    let reader = BufReader::new(file);
    let checked = match weights.format {
        WeightFormat::Safetensors => safetensors(reader, size),
        WeightFormat::Gguf => gguf(reader, size),
        WeightFormat::Onnx => onnx::check(reader, size, None),
        WeightFormat::OnnxGraph => onnx::check(reader, size, Some(&onnx::data_of(&weights.name))),
        WeightFormat::OnnxData => numbers(path, size),
        WeightFormat::Tokenizer => tokenizer(reader, size),
    };
    match checked {
        // A better reason than what a parser stumbles over.
        Err(Flaw::Refused(reason)) => {
            Flaw::refused(known(path)?.map_or(reason, |known| format!("it is {known}")))
        }
        checked => checked,
    }
}

/// They can be any, as long as they aren't what is known to hold code.
fn numbers(path: &Path, size: u64) -> Result<(), Flaw> {
    match known(path)? {
        Some(known) => Flaw::refused(known),
        None if size == 0 => Flaw::refused("it is empty"),
        None => Ok(()),
    }
}

/// What a file that is no weights most likely is, by how it begins.
fn known(path: &Path) -> io::Result<Option<&'static str>> {
    let mut start = Vec::new();
    File::open(path)?.take(4).read_to_end(&mut start)?;
    Ok(match start[..] {
        [b'P', b'K', 3, 4] => Some("a ZIP archive, as PyTorch's pickles are"),
        [0x80, 2..=5, ..] => Some("a Python pickle"),
        [0x7f, b'E', b'L', b'F']
        | [0xfe, 0xed, 0xfa, 0xce | 0xcf]
        | [0xce | 0xcf, 0xfa, 0xed, 0xfe]
        | [0xca, 0xfe, 0xba, 0xbe]
        | [b'M', b'Z', ..] => Some("a program or library"),
        _ => None,
    })
}

/// The file of Hugging Face's `tokenizers`, as far as it is told apart here.
#[derive(Deserialize)]
struct Tokenizer {
    #[serde(rename = "model")]
    _model: serde_json::Map<String, serde_json::Value>,
}

/// It is one JSON object, whose `model` says how text is cut. JSON holds no
/// code, and `tokenizers` runs none that a file names.
fn tokenizer(file: impl Read, size: u64) -> Result<(), Flaw> {
    if size > LONGEST_TOKENIZER {
        return Flaw::refused("it is too long for a tokenizer");
    }
    match serde_json::from_reader::<_, Tokenizer>(file) {
        Ok(_) => Ok(()),
        Err(error) if error.is_io() => Err(Flaw::Unreadable(error.into())),
        Err(_) => Flaw::refused("it is no tokenizer"),
    }
}

/// One tensor in a safetensors header.
#[derive(Deserialize)]
struct Tensor {
    data_offsets: (u64, u64),
}

/// The header is a JSON object that places each tensor in the bytes after it.
/// They follow each other without gaps, so nothing can hide in between.
fn safetensors(mut file: impl Read, size: u64) -> Result<(), Flaw> {
    let mut length = [0; 8];
    file.read_exact(&mut length)?;
    let length = u64::from_le_bytes(length);
    let Some(data) = size
        .checked_sub(8)
        .and_then(|rest| rest.checked_sub(length))
    else {
        return Flaw::refused("its header is longer than the file");
    };
    if length > LONGEST_HEADER {
        return Flaw::refused("its header is too long");
    }
    let mut header = Vec::new();
    file.take(length).read_to_end(&mut header)?;
    if header.first() != Some(&b'{') {
        return Flaw::refused("its header is no JSON object");
    }
    let Ok(mut header) = serde_json::from_slice::<serde_json::Map<_, _>>(&header) else {
        return Flaw::refused("its header is no JSON object");
    };
    header.remove("__metadata__");
    let mut places = Vec::new();
    for (_, tensor) in header {
        match serde_json::from_value::<Tensor>(tensor) {
            Ok(tensor) => places.push(tensor.data_offsets),
            Err(_) => return Flaw::refused("its header doesn't say where a tensor is"),
        }
    }
    places.sort_unstable();
    let mut end = 0;
    for (from, to) in places {
        if from != end || to < from {
            return Flaw::refused("its tensors overlap or leave gaps");
        }
        end = to;
    }
    if end != data {
        return Flaw::refused("its tensors don't fill the file");
    }
    Ok(())
}

/// Only its first fields, which nothing else begins with. What reads GGUF
/// checks the rest, none of which can name another file or any code.
fn gguf(mut file: impl Read, size: u64) -> Result<(), Flaw> {
    let mut start = [0; 24];
    file.read_exact(&mut start)?;
    if !start.starts_with(b"GGUF") {
        return Flaw::refused("it doesn't begin like one");
    }
    let version = u32::from_le_bytes(start[4..8].try_into().expect("four bytes"));
    if !GGUF_VERSIONS.contains(&version) {
        return Flaw::refused(format!("its version {version} is not supported"));
    }
    for count in [&start[8..16], &start[16..24]] {
        // Each tensor and each piece of metadata takes a byte at least.
        if u64::from_le_bytes(count.try_into().expect("eight bytes")) > size {
            return Flaw::refused("it promises more than it holds");
        }
    }
    Ok(())
}
