//! What an OpenEXR says of itself, as its file layout has it:
//! <https://openexr.com/en/latest/OpenEXRFileLayout.html>. libav reads the
//! channels called R, G and B of the part and the layer it is told, and puts
//! them where the file says without a word about what it can't.

use super::colors::Colors;
use super::{Header, check_size};
use crate::libav::PictureCodec;

pub(super) const MAGIC: [u8; 4] = [0x76, 0x2F, 0x31, 0x01];

/// The flags in its version.
const DEEP: u32 = 0x800;
const SEVERAL_PARTS: u32 = 0x1000;

/// What is called so is the picture, where a file has what it was made of too.
const WHOLE_PICTURES: [&str; 3] = ["combined", "beauty", "rgba"];

/// One of the pictures that a file may have.
#[derive(Default)]
struct Part {
    /// How many samples a pixel has isn't the same everywhere.
    is_deep: bool,
    channels: Vec<String>,
    /// The first and the last corner that is shown.
    window: Option<[i32; 4]>,
    lights: Option<[f64; 8]>,
}

/// What channels hold together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Holds {
    Rgb,
    Xyz,
    /// How bright it is alone.
    Luminance,
}

pub(super) fn read(file: &[u8]) -> Result<Header, String> {
    let damaged = || "it looks like exr but is cut short or damaged".to_owned();
    let parts = parts(file).ok_or_else(damaged)?;
    let found = parts.first().ok_or_else(damaged)?;
    let Some((layer, holds)) = found.picture() else {
        return Err(why_no_picture(&parts));
    };
    let [left, top, right, bottom] = found.window.ok_or_else(damaged)?;
    if (left, top) != (0, 0) {
        return Err(format!(
            "its display window starts at {left}, {top}, and only one that starts at 0, 0 is read"
        ));
    }
    let side = |last: i32| u64::try_from(last).map(|last| last + 1);
    let (width, height) = side(right)
        .ok()
        .zip(side(bottom).ok())
        .ok_or_else(damaged)?;
    check_size(width, height)?;
    let colors = match (holds, found.lights) {
        (Holds::Luminance, _) | (Holds::Rgb, None) => None,
        (Holds::Rgb, Some(lights)) => Some(Colors::of_lights(lights)),
        (Holds::Xyz, lights) => Some(Colors::Xyz {
            white: lights.map_or(super::colors::EQUAL_ENERGY, |[.., x, y]| [x, y]),
        }),
    };
    let to_bt709 = colors.map(Colors::to_bt709).transpose()?.flatten();
    Ok(Header {
        codec: PictureCodec::OpenExr {
            layer: layer.to_owned(),
        },
        scale: [1.0; 3],
        to_bt709,
    })
}

/// Why the first of `parts`, which is the only one that libav decodes, isn't a
/// picture.
fn why_no_picture(parts: &[Part]) -> String {
    if let Some(later) = parts.iter().position(|part| part.picture().is_some()) {
        return format!(
            "its picture is in part {} of {}, and only the first is read",
            later + 1,
            parts.len()
        );
    }
    if parts.iter().all(|part| part.is_deep) {
        return "its pixels have several samples each, one behind another".to_owned();
    }
    let channels = parts.iter().flat_map(|part| &part.channels);
    let channels: Vec<&str> = channels.map(String::as_str).collect();
    format!(
        "none of its layers is a picture in red, green and blue. It has {}",
        channels.join(", ")
    )
}

impl Part {
    /// The layer that is the picture, if one is: the one without a name, or else
    /// what is called the whole, or else the first.
    fn picture(&self) -> Option<(&str, Holds)> {
        let layers = self.layers().into_iter().filter(|_| !self.is_deep);
        let pictures = layers.filter_map(|layer| Some((layer, self.holds(layer)?)));
        pictures.min_by_key(|(layer, holds)| {
            let name = layer.rsplit('.').next().unwrap_or_default();
            let is_whole = (WHOLE_PICTURES.iter()).any(|whole| name.eq_ignore_ascii_case(whole));
            (*holds, !layer.is_empty(), !is_whole)
        })
    }

    /// The layers of its channels, in the file's order, of which the one without
    /// a name is empty.
    fn layers(&self) -> Vec<&str> {
        let mut layers = Vec::new();
        for channel in &self.channels {
            let layer = channel.rsplit_once('.').map_or("", |(layer, _)| layer);
            if !layers.contains(&layer) {
                layers.push(layer);
            }
        }
        layers
    }

    /// What `layer` holds, if that is a picture.
    fn holds(&self, layer: &str) -> Option<Holds> {
        let has = |name: char| {
            self.channels.iter().any(|channel| {
                let (of, channel) = channel.rsplit_once('.').unwrap_or(("", channel));
                of == layer && channel.eq_ignore_ascii_case(name.encode_utf8(&mut [0; 4]))
            })
        };
        let all = |names: &str| names.chars().all(has);
        if all("RGB") {
            return Some(Holds::Rgb);
        }
        // In a layer they are where something is, or which way it faces.
        if all("XYZ") && layer.is_empty() {
            return Some(Holds::Xyz);
        }
        let is_alone = !"RGBUVXZ".chars().any(has);
        (has('Y') && is_alone).then_some(Holds::Luminance)
    }
}

/// What each part says of itself, or `None` if that is cut short.
fn parts(file: &[u8]) -> Option<Vec<Part>> {
    let mut bytes = Bytes(file.strip_prefix(&MAGIC)?);
    let version = bytes.int()? as u32;
    let mut parts = Vec::new();
    loop {
        let mut part = Part {
            is_deep: version & DEEP != 0,
            ..Part::default()
        };
        loop {
            let name = bytes.text()?;
            if name.is_empty() {
                break;
            }
            let kind = bytes.text()?;
            let length = usize::try_from(bytes.int()?).ok()?;
            part.take(name, kind, Bytes(bytes.take(length)?))?;
        }
        parts.push(part);
        if version & SEVERAL_PARTS == 0 || bytes.0.first() == Some(&0) {
            return Some(parts);
        }
    }
}

impl Part {
    /// Notes one thing that the file says of it.
    fn take(&mut self, name: &[u8], kind: &[u8], mut value: Bytes<'_>) -> Option<()> {
        match (name, kind) {
            (b"type", b"string") => self.is_deep |= value.0.starts_with(b"deep"),
            (b"displayWindow", b"box2i") => {
                let mut corners = [0; 4];
                for side in &mut corners {
                    *side = value.int()?;
                }
                self.window = Some(corners);
            }
            (b"chromaticities", b"chromaticities") => {
                let mut lights = [0.0; 8];
                for number in &mut lights {
                    *number = f64::from(f32::from_bits(value.int()? as u32));
                }
                self.lights = Some(lights);
            }
            (b"channels", b"chlist") => loop {
                let name = value.text()?;
                if name.is_empty() {
                    break;
                }
                let name = String::from_utf8_lossy(name).into_owned();
                self.channels.push(name);
                // Of what kind its samples are, and how many pixels share one.
                value.take(16)?;
            },
            _ => {}
        }
        Some(())
    }
}

/// What is left to read.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, length: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        Some(taken)
    }

    fn int(&mut self) -> Option<i32> {
        let bytes = self.take(4)?;
        Some(i32::from_le_bytes(bytes.try_into().ok()?))
    }

    /// The bytes before the next zero, which is left out.
    fn text(&mut self) -> Option<&'a [u8]> {
        let end = self.0.iter().position(|byte| *byte == 0)?;
        let text = self.take(end)?;
        self.take(1)?;
        Some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(channels: &[&str]) -> Part {
        Part {
            channels: channels.iter().map(|name| (*name).to_owned()).collect(),
            ..Part::default()
        }
    }

    #[test]
    fn the_picture_is_found_among_what_it_was_made_of() {
        let of = |channels: &[&str]| {
            let part = part(channels);
            (part.picture()).map(|(layer, holds)| (layer.to_owned(), holds))
        };
        let rgb = |layer: &str| Some((layer.to_owned(), Holds::Rgb));
        assert_eq!(of(&["A", "B", "G", "R", "Z", "diffuse.R"]), rgb(""));
        let blender = [
            "View.AO.B",
            "View.AO.G",
            "View.AO.R",
            "View.Combined.A",
            "View.Combined.B",
            "View.Combined.G",
            "View.Combined.R",
            "View.Depth.Z",
        ];
        assert_eq!(of(&blender), rgb("View.Combined"));
        assert_eq!(of(&["fill.B", "fill.G", "fill.R", "Y"]), rgb("fill"));
        let xyz = Some((String::new(), Holds::Xyz));
        assert_eq!(of(&["X", "Y", "Z"]), xyz);
        let bright = Some((String::new(), Holds::Luminance));
        assert_eq!(of(&["A", "Y"]), bright);
        // How far away things are, and which way they face.
        assert_eq!(of(&["Z"]), None);
        assert_eq!(of(&["N.X", "N.Y", "N.Z"]), None);
    }

    #[test]
    fn a_picture_that_is_not_read_is_told_of() {
        let deep = || Part {
            is_deep: true,
            ..part(&["R", "G", "B"])
        };
        let depth_first = [part(&["Z"]), part(&["B", "G", "R"])];
        assert!(why_no_picture(&depth_first).contains("part 2 of 2"));
        assert!(why_no_picture(&[deep()]).contains("several samples"));
        assert!(why_no_picture(&[part(&["Z", "id"])]).ends_with("It has Z, id"));
    }
}
