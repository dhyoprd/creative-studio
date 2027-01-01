//! How the surfaces of a glTF Asset look: its materials, and the pictures that
//! cover them.

use std::collections::BTreeMap;
use std::io::Cursor;

use gltf::material::AlphaMode;
use gltf::texture::{Info, MagFilter, MinFilter, WrappingMode};
use image::{ImageReader, Limits};
use serde::Deserialize;
use serde_json::Value;
use studio_core::MediaError;

use super::document::Document;
use super::{damaged, unsupported};

/// The largest picture that is unpacked, in pixels to a side.
const MAX_SIDE: u32 = 16_384;
/// The most memory that all pictures take as they are drawn, in bytes. Beyond it
/// the largest are drawn at half their size, and so on.
const MAX_PICTURES: u64 = 1 << 30;
const TRANSFORM: &str = "KHR_texture_transform";

/// The materials of an Asset and the pictures that they show.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Looks {
    /// By the number that a surface gives.
    pub materials: Vec<Material>,
    pub pictures: Vec<Picture>,
}

/// glTF's metallic-roughness material.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Material {
    /// In linear light, and how solid it is.
    pub color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub emissive: [f32; 3],
    /// How high its bumps are, and how dark its corners.
    pub bumps: f32,
    pub occlusion: f32,
    pub see_through: SeeThrough,
    pub two_sided: bool,
    /// Whether it looks the same in any light.
    pub unlit: bool,
    pub covers: Covers,
}

/// The pictures on a [`Material`], by what they say of it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Covers {
    pub color: Option<Covering>,
    pub metallic_roughness: Option<Covering>,
    pub bumps: Option<Covering>,
    pub occlusion: Option<Covering>,
    pub emissive: Option<Covering>,
}

/// What can be seen through a [`Material`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum SeeThrough {
    Nothing,
    /// Everything, wherever it is less solid than this.
    Holes(f32),
    /// As much as it isn't solid.
    Blend,
}

/// A picture that covers a surface, and how it is laid on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Covering {
    /// Which of [`Looks::pictures`].
    pub picture: usize,
    /// Which of the two sets of texture coordinates it goes by.
    pub set: u32,
    /// What those are multiplied by, row by row, and what is added.
    pub turn: [[f32; 2]; 2],
    pub offset: [f32; 2],
    pub sampling: Sampling,
}

/// How a picture is repeated across and down, and whether it is smooth from
/// near, from afar, and between its sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Sampling {
    pub repeats: [Wrap; 2],
    pub smooth: [bool; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Wrap {
    Repeat,
    Mirror,
    Clamp,
}

/// A picture in every size that it is drawn in: each half as large as the one
/// before, down to one pixel. Each pixel is four bytes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Picture {
    pub width: u32,
    pub height: u32,
    /// Whether it is of colours, encoded as sRGB, or of plain numbers.
    pub is_color: bool,
    pub sizes: Vec<Vec<u8>>,
}

impl Covers {
    pub(crate) const COUNT: usize = 5;

    /// All of them, in the order that `mesh.wgsl` has them in.
    pub(crate) fn in_order(&self) -> [Option<Covering>; Covers::COUNT] {
        let Covers {
            color,
            metallic_roughness,
            bumps,
            occlusion,
            emissive,
        } = *self;
        [color, metallic_roughness, bumps, occlusion, emissive]
    }
}

impl Default for Material {
    /// What a surface without a material has.
    fn default() -> Material {
        Material {
            color: [1.0; 4],
            metallic: 1.0,
            roughness: 1.0,
            emissive: [0.0; 3],
            bumps: 1.0,
            occlusion: 1.0,
            see_through: SeeThrough::Nothing,
            two_sided: false,
            unlit: false,
            covers: Covers::default(),
        }
    }
}

impl Looks {
    /// What `document` says of its materials. No picture is wider or higher than
    /// `max_side`.
    pub(super) fn read(document: &Document<'_>, max_side: u32) -> Result<Looks, MediaError> {
        let mut reading = Reading {
            document,
            pictures: BTreeMap::new(),
        };
        let materials = document.gltf.materials();
        let materials = materials.map(|material| reading.material(&material));
        Ok(Looks {
            materials: materials.collect::<Result<_, _>>()?,
            pictures: reading.pictures(max_side)?,
        })
    }
}

struct Reading<'a> {
    document: &'a Document<'a>,
    /// The number that each picture has here, by its index in the document and
    /// whether it is of colours: the same may be shown as both.
    pictures: BTreeMap<(usize, bool), usize>,
}

/// How a picture is laid on, as the extension for that says.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Laid {
    offset: [f32; 2],
    rotation: f32,
    scale: Option<[f32; 2]>,
    tex_coord: Option<u32>,
}

impl Laid {
    fn of(value: Option<&Value>) -> Laid {
        let laid = value.map(|value| serde_json::from_value(value.clone()));
        laid.and_then(Result::ok).unwrap_or_default()
    }
}

impl Reading<'_> {
    fn material(&mut self, material: &gltf::Material<'_>) -> Result<Material, MediaError> {
        let pbr = material.pbr_metallic_roughness();
        let strength = material.emissive_strength().unwrap_or(1.0);
        let bumps = material.normal_texture();
        let occlusion = material.occlusion_texture();
        let mut covers = Covers {
            color: self.covering(pbr.base_color_texture(), true),
            metallic_roughness: self.covering(pbr.metallic_roughness_texture(), false),
            bumps: bumps.as_ref().and_then(|bumps| {
                let laid = Laid::of(bumps.extension_value(TRANSFORM));
                self.lay(&bumps.texture(), false, bumps.tex_coord(), laid)
            }),
            occlusion: occlusion.as_ref().and_then(|occlusion| {
                let laid = Laid::of(occlusion.extension_value(TRANSFORM));
                self.lay(&occlusion.texture(), false, occlusion.tex_coord(), laid)
            }),
            emissive: self.covering(material.emissive_texture(), true),
        };
        let (mut color, mut metallic) = (pbr.base_color_factor(), pbr.metallic_factor());
        let mut roughness = pbr.roughness_factor();
        // An older way to say the same, which knows no metal.
        if let Some(glossy) = material.pbr_specular_glossiness() {
            (color, metallic) = (glossy.diffuse_factor(), 0.0);
            roughness = 1.0 - glossy.glossiness_factor();
            covers.color = self.covering(glossy.diffuse_texture(), true);
            covers.metallic_roughness = None;
        }
        let read = Material {
            color,
            metallic,
            roughness,
            emissive: material.emissive_factor().map(|share| share * strength),
            bumps: bumps.map_or(1.0, |bumps| bumps.scale()),
            occlusion: occlusion.map_or(1.0, |occlusion| occlusion.strength()),
            see_through: match material.alpha_mode() {
                AlphaMode::Opaque => SeeThrough::Nothing,
                AlphaMode::Mask => SeeThrough::Holes(material.alpha_cutoff().unwrap_or(0.5)),
                AlphaMode::Blend => SeeThrough::Blend,
            },
            two_sided: material.double_sided(),
            unlit: material.unlit(),
            covers,
        };
        let numbers = read.color.iter().chain(&read.emissive);
        let mut numbers = numbers.chain([&metallic, &roughness, &read.bumps, &read.occlusion]);
        let are_numbers = numbers.all(|number| number.is_finite());
        drop(numbers);
        match are_numbers {
            true => Ok(read),
            false => Err(damaged("a material has a number that is none")),
        }
    }

    fn covering(&mut self, info: Option<Info<'_>>, is_color: bool) -> Option<Covering> {
        let info = info?;
        let laid = info.texture_transform().map(|laid| Laid {
            offset: laid.offset(),
            rotation: laid.rotation(),
            scale: Some(laid.scale()),
            tex_coord: laid.tex_coord(),
        });
        let laid = laid.unwrap_or_default();
        self.lay(&info.texture(), is_color, info.tex_coord(), laid)
    }

    /// `None` if the texture has no picture, or goes by coordinates that aren't
    /// read: the surface is as it is without.
    fn lay(
        &mut self,
        texture: &gltf::Texture<'_>,
        is_color: bool,
        set: u32,
        laid: Laid,
    ) -> Option<Covering> {
        let set = laid.tex_coord.unwrap_or(set);
        if set > 1 {
            return None;
        }
        // The crate itself gives up on a texture without a picture.
        let root = self.document.gltf.as_json();
        let source = root.textures.get(texture.index())?.source.value();
        if source >= root.images.len() {
            return None;
        }
        let (sin, cos) = laid.rotation.sin_cos();
        let [across, down] = laid.scale.unwrap_or([1.0; 2]);
        let turn = [[cos * across, sin * down], [-sin * across, cos * down]];
        let mut numbers = turn.as_flattened().iter().chain(&laid.offset);
        if !numbers.all(|number| number.is_finite()) {
            return None;
        }
        let next = self.pictures.len();
        let sampler = texture.sampler();
        Some(Covering {
            picture: *self.pictures.entry((source, is_color)).or_insert(next),
            set,
            turn,
            offset: laid.offset,
            sampling: Sampling {
                repeats: [sampler.wrap_s(), sampler.wrap_t()].map(|wraps| match wraps {
                    WrappingMode::Repeat => Wrap::Repeat,
                    WrappingMode::MirroredRepeat => Wrap::Mirror,
                    WrappingMode::ClampToEdge => Wrap::Clamp,
                }),
                smooth: smooth(sampler.mag_filter(), sampler.min_filter()),
            },
        })
    }

    /// The pictures in the order of their numbers, unpacked.
    fn pictures(self, max_side: u32) -> Result<Vec<Picture>, MediaError> {
        let mut wanted: Vec<_> = self.pictures.into_iter().collect();
        wanted.sort_unstable_by_key(|(_, number)| *number);
        let mut sizes = Vec::new();
        for ((index, _), _) in &wanted {
            let packed = self.document.picture(*index)?;
            let size = reader(&packed)?.into_dimensions();
            sizes.push(size.map_err(|why| unreadable(*index, why))?);
        }
        let side = side_within(&sizes, max_side);
        let unpacked = wanted.into_iter().map(|((index, is_color), _)| {
            let packed = self.document.picture(index)?;
            let pixels = reader(&packed)?.decode();
            let pixels = pixels.map_err(|why| unreadable(index, why))?.into_rgba8();
            let (width, height) = pixels.dimensions();
            let largest = (width, height, pixels.into_raw());
            Ok(Picture::shrunk(largest, is_color, side))
        });
        unpacked.collect()
    }
}

fn smooth(near: Option<MagFilter>, afar: Option<MinFilter>) -> [bool; 3] {
    let near = near != Some(MagFilter::Nearest);
    let [afar, between] = match afar {
        // Without sizes to go between it is as with them, which only flickers
        // less.
        None | Some(MinFilter::Linear | MinFilter::LinearMipmapLinear) => [true, true],
        Some(MinFilter::LinearMipmapNearest) => [true, false],
        Some(MinFilter::Nearest | MinFilter::NearestMipmapLinear) => [false, true],
        Some(MinFilter::NearestMipmapNearest) => [false, false],
    };
    [near, afar, between]
}

fn reader(packed: &[u8]) -> Result<ImageReader<Cursor<&[u8]>>, MediaError> {
    let reader = ImageReader::new(Cursor::new(packed)).with_guessed_format();
    let mut reader = reader.map_err(|why| damaged(format!("a picture can't be read: {why}")))?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    // Of the deepest picture of that size that it unpacks.
    limits.max_alloc = Some(MAX_PICTURES * 2);
    reader.limits(limits);
    Ok(reader)
}

fn unreadable(index: usize, why: image::ImageError) -> MediaError {
    match why {
        image::ImageError::Limits(_) => unsupported(format!(
            "picture {index} is larger than {MAX_SIDE} pixels to a side, which is the most that \
             is read"
        )),
        _ => damaged(format!("picture {index} can't be read: {why}")),
    }
}

/// The longest side that pictures of `sizes` may have for all of them to take no
/// more than [`MAX_PICTURES`], and `most` at most.
fn side_within(sizes: &[(u32, u32)], most: u32) -> u32 {
    let mut side = most.clamp(1, MAX_SIDE);
    let taken = |side: u32| -> u64 {
        let sizes = sizes.iter().map(|&(width, height)| {
            let halvings = halvings(width.max(height), side);
            // The smaller sizes of each take a third as much again.
            (u64::from(width) * u64::from(height) * 16 / 3) >> (2 * halvings)
        });
        sizes.sum()
    };
    while side > 1 && taken(side) > MAX_PICTURES {
        side = side.div_ceil(2);
    }
    side
}

/// How often `long` is halved to be no more than `side`.
fn halvings(long: u32, side: u32) -> u32 {
    (0..).find(|n| long >> n <= side).unwrap_or(31)
}

impl Picture {
    /// How much memory all its sizes take.
    pub(crate) fn bytes(&self) -> u64 {
        self.sizes.iter().map(|size| size.len() as u64).sum()
    }

    /// The pixels of `largest`, `width` by `height`, and every smaller size. Those
    /// larger than `side` are left out.
    fn shrunk(largest: (u32, u32, Vec<u8>), is_color: bool, side: u32) -> Picture {
        let (mut width, mut height, mut pixels) = largest;
        while width.max(height) > side {
            (width, height, pixels) = halved(width, height, &pixels, is_color);
        }
        let (mut across, mut down) = (width, height);
        let mut sizes = vec![pixels];
        while across > 1 || down > 1 {
            let last = sizes.last().expect("there is one to begin with");
            let smaller;
            (across, down, smaller) = halved(across, down, last, is_color);
            sizes.push(smaller);
        }
        Picture {
            width,
            height,
            is_color,
            sizes,
        }
    }
}

/// `pixels` at half the size, rounded down. Colours are mixed in linear light.
fn halved(width: u32, height: u32, pixels: &[u8], is_color: bool) -> (u32, u32, Vec<u8>) {
    let (across, down) = ((width / 2).max(1), (height / 2).max(1));
    let light: [f32; 256] = std::array::from_fn(|byte| linear(byte as f32 / 255.0));
    let mut smaller = Vec::with_capacity((across * down * 4) as usize);
    for y in 0..down {
        let rows = [2 * y, (2 * y + 1).min(height - 1)];
        for x in 0..across {
            let columns = [2 * x, (2 * x + 1).min(width - 1)];
            let corners = rows.map(|y| columns.map(|x| ((y * width + x) * 4) as usize));
            for channel in 0..4 {
                let four = corners.as_flattened().iter().map(|at| pixels[at + channel]);
                smaller.push(match is_color && channel < 3 {
                    true => {
                        let sum: f32 = four.map(|byte| light[usize::from(byte)]).sum();
                        (encoded(sum / 4.0) * 255.0).round() as u8
                    }
                    false => (four.map(u32::from).sum::<u32>() + 2).div_euclid(4) as u8,
                });
            }
        }
    }
    (across, down, smaller)
}

/// The light of an sRGB value.
fn linear(value: f32) -> f32 {
    match value <= 0.04045 {
        true => value / 12.92,
        false => ((value + 0.055) / 1.055).powf(2.4),
    }
}

/// The sRGB value of some light.
fn encoded(light: f32) -> f32 {
    match light <= 0.003_130_8 {
        true => light * 12.92,
        false => 1.055 * light.powf(1.0 / 2.4) - 0.055,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_has_every_size_down_to_one_pixel() {
        let picture = Picture::shrunk((5, 2, vec![200; 5 * 2 * 4]), true, 16);
        assert_eq!((picture.width, picture.height), (5, 2));
        let bytes: Vec<usize> = picture.sizes.iter().map(Vec::len).collect();
        assert_eq!(bytes, [5 * 2 * 4, 2 * 4, 4]);
        assert!(picture.sizes.iter().flatten().all(|byte| *byte == 200));
    }

    #[test]
    fn what_is_too_large_is_left_out() {
        let picture = Picture::shrunk((8, 4, vec![7; 8 * 4 * 4]), false, 3);
        assert_eq!((picture.width, picture.height), (2, 1));
        assert_eq!(picture.sizes.len(), 2);
    }

    #[test]
    fn colours_are_mixed_as_light_and_numbers_are_not() {
        let black_and_white = [[0, 0, 0, 0], [255; 4]].concat();
        let (.., color) = halved(2, 1, &black_and_white, true);
        assert_eq!(color, [188, 188, 188, 128]);
        let (.., plain) = halved(2, 1, &black_and_white, false);
        assert_eq!(plain, [128; 4]);
    }

    #[test]
    fn pictures_shrink_together_until_they_fit() {
        assert_eq!(side_within(&[(4096, 4096)], 8192), 8192);
        assert_eq!(side_within(&[(4096, 4096); 13], 8192), 2048);
        // One that is small stays as it is.
        let mixed = [vec![(4096, 4096); 13], vec![(64, 64)]].concat();
        assert_eq!(side_within(&mixed, 8192), 2048);
        assert_eq!(halvings(64, 2048), 0);
        assert_eq!(halvings(5, 2), 1);
    }
}
