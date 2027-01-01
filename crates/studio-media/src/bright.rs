//! Pictures that hold real brightness: OpenEXR and Radiance's `.hdr`.

use studio_core::MediaError;

use crate::libav::{BrightCodec, MAX_BRIGHT_PIXELS, decode_bright};
use crate::linear::Linear;

/// Which of them `head`, the first bytes of a file, begins, if any.
pub(crate) fn codec(head: &[u8]) -> Option<BrightCodec> {
    if head.starts_with(&[0x76, 0x2F, 0x31, 0x01]) {
        return Some(BrightCodec::OpenExr);
    }
    let is_radiance = head.starts_with(b"#?RADIANCE\n") || head.starts_with(b"#?RGBE\n");
    is_radiance.then_some(BrightCodec::Radiance)
}

/// The name that an Asset of it shows.
pub(crate) fn name(codec: BrightCodec) -> &'static str {
    match codec {
        BrightCodec::OpenExr => "exr",
        BrightCodec::Radiance => "hdr",
    }
}

pub(crate) fn decode(codec: BrightCodec, file: &[u8]) -> Result<Linear, MediaError> {
    if codec == BrightCodec::Radiance {
        check_radiance(file).map_err(|reason| MediaError::Unsupported { reason })?;
    }
    decode_bright(codec, file)
}

/// Why `file`, a Radiance picture, can't be read, if so. libav takes one that is
/// cut short for whole and lets its rows run only one way.
fn check_radiance(file: &[u8]) -> Result<(), String> {
    let damaged = || "it looks like hdr but is cut short or damaged".to_owned();
    let mut lines = file.split_inclusive(|byte| *byte == b'\n');
    let mut header = 0;
    for line in lines.by_ref() {
        header += line.len();
        if line == b"\n" {
            break;
        }
    }
    let size = lines.next().ok_or_else(damaged)?;
    header += size.len();
    let size = str::from_utf8(size).map_err(|_| damaged())?;
    let size: Vec<&str> = size.split_whitespace().collect();
    let [down, height, across, width] = size[..] else {
        return Err(damaged());
    };
    if (down, across) != ("-Y", "+X") {
        return Err("its rows don't run from left to right and from top to bottom".to_owned());
    }
    let side = |text: &str| text.parse::<u32>().ok().filter(|side| *side > 0);
    let (width, height) = side(width).zip(side(height)).ok_or_else(damaged)?;
    if u64::from(width) * u64::from(height) > MAX_BRIGHT_PIXELS {
        return Err(too_large());
    }
    let mut rest = &file[header..];
    for _ in 0..height {
        rest = after_row(rest, width as usize).ok_or_else(damaged)?;
    }
    Ok(())
}

/// Why a picture of too many pixels can't be read.
pub(crate) fn too_large() -> String {
    format!(
        "it has more than {} million pixels, which is the most that is read",
        MAX_BRIGHT_PIXELS / 1_000_000
    )
}

/// What is left of `bytes` after a row of `width` pixels, or `None` if they end
/// before it does.
fn after_row(mut bytes: &[u8], width: usize) -> Option<&[u8]> {
    let is_packed =
        (8..=0x7FFF).contains(&width) && matches!(bytes, [2, 2, high, _, ..] if *high < 128);
    if !is_packed {
        return after_plain_row(bytes, width);
    }
    bytes = bytes.get(4..)?;
    // Red, green, blue and how bright they are, each by itself.
    for _ in 0..4 {
        let mut done = 0;
        while done < width {
            let (count, rest) = bytes.split_first()?;
            let (run, length) = match *count {
                0 => return None,
                count @ 1..=128 => (usize::from(count), usize::from(count)),
                count => (usize::from(count - 128), 1),
            };
            done += run;
            bytes = rest.get(length..)?;
        }
    }
    Some(bytes)
}

/// The same of a row that is packed as the first programs did, or isn't.
fn after_plain_row(mut bytes: &[u8], width: usize) -> Option<&[u8]> {
    let (mut done, mut shift) = (0, 0);
    while done < width {
        let (pixel, rest) = bytes.split_first_chunk::<4>()?;
        bytes = rest;
        match pixel {
            [1, 1, 1, run] if shift <= 16 => {
                done += usize::from(*run) << shift;
                shift += 8;
            }
            _ => {
                done += 1;
                shift = 0;
            }
        }
    }
    Some(bytes)
}
