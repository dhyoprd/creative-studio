//! The outside of a glTF Asset: a `.glb`, which holds its JSON and its bytes as
//! two chunks, or a `.gltf`, which is the JSON alone.

use studio_core::MediaError;

use super::{damaged, of_version, unsupported};

pub(super) const MAGIC: &[u8; 4] = b"glTF";
/// The chunk types of a `.glb`: `JSON` and `BIN`.
const JSON: u32 = 0x4E4F_534A;
const BIN: u32 = 0x004E_4942;
/// The header of a `.glb`, and that of each of its chunks.
const HEADER: usize = 12;
const CHUNK_HEADER: usize = 8;

/// The two parts that matter of what was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Container<'a> {
    pub(super) json: &'a [u8],
    /// What its first buffer holds. A `.gltf` has none.
    pub(super) bin: Option<&'a [u8]>,
}

/// `bytes` without the mark that some programs begin a text with.
pub(super) fn text(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)
}

/// Takes `bytes` apart.
pub(super) fn open(bytes: &[u8]) -> Result<Container<'_>, MediaError> {
    if !bytes.starts_with(MAGIC) {
        let json = text(bytes);
        return Ok(Container { json, bin: None });
    }
    let version = word(bytes, 4)?;
    if version != 2 {
        return Err(of_version(version));
    }
    let length = word(bytes, 8)? as usize;
    let bytes = bytes.get(..length).ok_or_else(cut_short)?;
    let (mut json, mut bin) = (None, None);
    let mut at = HEADER;
    while at < bytes.len() {
        let (size, kind) = (word(bytes, at)? as usize, word(bytes, at + 4)?);
        let rest = bytes.get(at + CHUNK_HEADER..).ok_or_else(cut_short)?;
        let chunk = rest.get(..size).ok_or_else(cut_short)?;
        // The first of each counts, and a reader passes over what it doesn't
        // know.
        match kind {
            JSON => json = json.or(Some(chunk)),
            BIN => bin = bin.or(Some(chunk)),
            _ => {}
        }
        at += CHUNK_HEADER + size;
    }
    let json = json.ok_or_else(|| damaged("it has no description of what is in it"))?;
    Ok(Container { json, bin })
}

/// A `.glb` of `json` and `bin`. Both are padded as it asks for.
pub(super) fn write(mut json: Vec<u8>, mut bin: Vec<u8>) -> Result<Vec<u8>, MediaError> {
    json.resize(json.len().next_multiple_of(4), b' ');
    bin.resize(bin.len().next_multiple_of(4), 0);
    let length = HEADER + CHUNK_HEADER + json.len() + CHUNK_HEADER + bin.len();
    let size = |length: usize| {
        u32::try_from(length).map_err(|_| unsupported("packed into one it is larger than 4 GB"))
    };
    let mut glb = Vec::with_capacity(length);
    glb.extend_from_slice(MAGIC);
    glb.extend(2_u32.to_le_bytes());
    glb.extend(size(length)?.to_le_bytes());
    for (kind, chunk) in [(JSON, json), (BIN, bin)] {
        glb.extend(size(chunk.len())?.to_le_bytes());
        glb.extend(kind.to_le_bytes());
        glb.extend(chunk);
    }
    Ok(glb)
}

fn word(bytes: &[u8], at: usize) -> Result<u32, MediaError> {
    let word = bytes.get(at..).and_then(|rest| rest.first_chunk());
    Ok(u32::from_le_bytes(*word.ok_or_else(cut_short)?))
}

fn cut_short() -> MediaError {
    damaged("it is cut short")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_opens_the_same() {
        let glb = write(b"{\"a\":1}".to_vec(), vec![1, 2, 3, 4, 5]).unwrap();

        assert_eq!(glb.len() % 4, 0);
        let opened = open(&glb).unwrap();
        assert_eq!(opened.json, b"{\"a\":1} ");
        assert_eq!(opened.bin, Some(&[1, 2, 3, 4, 5, 0, 0, 0][..]));
    }

    #[test]
    fn a_glb_that_ends_anywhere_early_is_cut_short() {
        let glb = write(b"{}".to_vec(), vec![1, 2, 3, 4]).unwrap();

        for length in 4..glb.len() {
            assert!(open(&glb[..length]).is_err(), "{length} bytes");
        }
    }
}
