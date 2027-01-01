//! What a Radiance picture says of itself, and whether all of it is there, as
//! its authors describe it: <https://radsite.lbl.gov/radiance/refer/filefmts.pdf>.
//! libav takes one that is cut short for whole, lets its rows run only one way,
//! and skips what it says.

use super::colors::{Colors, EQUAL_ENERGY};
use super::{Header, check_size};
use crate::libav::PictureCodec;

fn damaged() -> String {
    "it looks like hdr but is cut short or damaged".to_owned()
}

pub(super) fn read(file: &[u8]) -> Result<Header, String> {
    let mut lines = file.split_inclusive(|byte| *byte == b'\n');
    let mut start = 0;
    let mut header = Header {
        codec: PictureCodec::Radiance,
        scale: [1.0; 3],
        to_bt709: None,
    };
    for line in lines.by_ref() {
        start += line.len();
        if line == b"\n" {
            break;
        }
        // Comments may be in any writing.
        if let Ok(line) = str::from_utf8(line) {
            note(&mut header, line.trim_end())?;
        }
    }
    let size = lines.next().ok_or_else(damaged)?;
    start += size.len();
    let (width, height) = size_in(size)?;
    let mut rest = &file[start..];
    for _ in 0..height {
        rest = after_row(rest, width as usize).ok_or_else(damaged)?;
    }
    Ok(header)
}

/// Notes what one `line` of the header says.
fn note(header: &mut Header, line: &str) -> Result<(), String> {
    let Some((name, value)) = line.split_once('=') else {
        return Ok(());
    };
    let numbers: Vec<f64> = (value.split_whitespace())
        .map_while(|number| number.parse().ok())
        .collect();
    // The samples were multiplied by these, by each that is there.
    let mut divide = |by: [f64; 3]| {
        for (scale, by) in header.scale.iter_mut().zip(by) {
            if by.is_finite() && by > 0.0 {
                *scale /= by as f32;
            }
        }
    };
    match (name.trim(), &numbers[..]) {
        ("EXPOSURE", &[by]) => divide([by; 3]),
        ("COLORCORR", &[r, g, b]) => divide([r, g, b]),
        ("FORMAT", _) if value.trim() == "32-bit_rle_xyze" => {
            let xyz = Colors::Xyz {
                white: EQUAL_ENERGY,
            };
            header.to_bt709 = xyz.to_bt709()?;
        }
        // Without them it is taken to have BT.709's, as all programs do by now.
        ("PRIMARIES", &[rx, ry, gx, gy, bx, by, wx, wy]) => {
            header.to_bt709 = Colors::of_lights([rx, ry, gx, gy, bx, by, wx, wy]).to_bt709()?;
        }
        _ => {}
    }
    Ok(())
}

/// The width and the height in `line`.
fn size_in(line: &[u8]) -> Result<(u32, u32), String> {
    let line = str::from_utf8(line).map_err(|_| damaged())?;
    let size: Vec<&str> = line.split_whitespace().collect();
    let [down, height, across, width] = size[..] else {
        return Err(damaged());
    };
    if (down, across) != ("-Y", "+X") {
        return Err("its rows don't run from left to right and from top to bottom".to_owned());
    }
    let side = |text: &str| text.parse::<u32>().ok().filter(|side| *side > 0);
    let (width, height) = side(width).zip(side(height)).ok_or_else(damaged)?;
    check_size(width.into(), height.into())?;
    Ok((width, height))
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
