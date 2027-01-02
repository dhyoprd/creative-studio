//! Writes what is made here in 3D.

use std::io::Cursor;

use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use serde_json::json;
use studio_core::{Frame, MediaError, PixelFormat};

use super::{container, unsupported};

/// glTF's numbers for how values are kept and how a picture is laid on.
const UNSIGNED_INT: u32 = 5125;
const FLOAT: u32 = 5126;
const LINEAR: u32 = 9729;
const LINEAR_MIPMAP_LINEAR: u32 = 9987;
const CLAMP_TO_EDGE: u32 = 33071;

/// A mesh that a picture is laid on, which has its light in it.
#[derive(Debug, Clone, PartialEq)]
pub struct PictureMesh {
    /// In metres, with x to the right, y up and z to the back.
    pub positions: Vec<[f32; 3]>,
    /// Where in the picture each of the positions is, from its top left corner.
    pub uvs: Vec<[f32; 2]>,
    /// Three of the positions each, counterclockwise as seen from outside.
    pub triangles: Vec<[u32; 3]>,
}

impl PictureMesh {
    /// The `.glb` of it with `picture`, which is [`PixelFormat::Rgb8`], on it. The same
    /// gives the same bytes.
    pub fn glb(&self, picture: &Frame) -> Result<Vec<u8>, MediaError> {
        if picture.format != PixelFormat::Rgb8 {
            return Err(MediaError::InvalidRequest {
                reason: "a mesh takes a picture in RGB of 8 bits".to_owned(),
            });
        }
        let (width, height) = (picture.width, picture.height);
        let mut png = Cursor::new(Vec::new());
        PngEncoder::new(&mut png)
            .write_image(&picture.data, width, height, ExtendedColorType::Rgb8)
            .map_err(|why| unsupported(format!("its picture can't be written: {why}")))?;
        let png = png.into_inner();
        let flat = |numbers: &mut dyn Iterator<Item = f32>| -> Vec<u8> {
            numbers.flat_map(f32::to_le_bytes).collect()
        };
        let positions = flat(&mut self.positions.iter().flatten().copied());
        let uvs = flat(&mut self.uvs.iter().flatten().copied());
        let triangles = self.triangles.iter().flatten();
        let triangles: Vec<u8> = triangles.flat_map(|corner| corner.to_le_bytes()).collect();
        let (mut bin, mut views) = (Vec::new(), Vec::new());
        // The picture is last, as it is the only one that may end between words.
        for part in [&positions, &uvs, &triangles, &png] {
            views.push(json!({
                "buffer": 0, "byteOffset": bin.len(), "byteLength": part.len(),
            }));
            bin.extend_from_slice(part);
        }
        let end = |further: fn(f32, f32) -> f32| {
            let ends = self.positions.iter().copied();
            ends.reduce(|a, b| [0, 1, 2].map(|axis| further(a[axis], b[axis])))
        };
        let gltf = json!({
            "asset": {"version": "2.0", "generator": "Creative Studio"},
            "extensionsUsed": ["KHR_materials_unlit"],
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": [{"mesh": 0}],
            "meshes": [{"primitives": [{
                "attributes": {"POSITION": 0, "TEXCOORD_0": 1},
                "indices": 2,
                "material": 0,
            }]}],
            "materials": [{
                "pbrMetallicRoughness": {
                    "baseColorTexture": {"index": 0},
                    "metallicFactor": 0,
                },
                "doubleSided": true,
                "extensions": {"KHR_materials_unlit": {}},
            }],
            "textures": [{"source": 0, "sampler": 0}],
            // Smooth, and no further than its edges.
            "samplers": [{
                "magFilter": LINEAR, "minFilter": LINEAR_MIPMAP_LINEAR,
                "wrapS": CLAMP_TO_EDGE, "wrapT": CLAMP_TO_EDGE,
            }],
            "images": [{"bufferView": 3, "mimeType": "image/png"}],
            "accessors": [
                {
                    "bufferView": 0, "componentType": FLOAT, "type": "VEC3",
                    "count": self.positions.len(), "min": end(f32::min), "max": end(f32::max),
                },
                {
                    "bufferView": 1, "componentType": FLOAT, "type": "VEC2",
                    "count": self.uvs.len(),
                },
                {
                    "bufferView": 2, "componentType": UNSIGNED_INT, "type": "SCALAR",
                    "count": self.triangles.len() * 3,
                },
            ],
            "bufferViews": views,
            "buffers": [{"byteLength": bin.len()}],
        });
        container::write(gltf.to_string().into_bytes(), bin)
    }
}

#[cfg(test)]
mod tests {
    use studio_core::{ColorMeta, ColorRange, Rational, YuvMatrix};

    use super::*;
    use crate::three_d::{SeeThrough, ThreeD, Wrap};

    const PIXELS: [u8; 12] = [255, 0, 0, 0, 255, 0, 0, 0, 255, 9, 9, 9];

    /// Of two by two pixels.
    fn picture() -> Frame {
        Frame {
            pts: Rational::ZERO,
            width: 2,
            height: 2,
            format: PixelFormat::Rgb8,
            color: ColorMeta {
                matrix: YuvMatrix::Bt709,
                range: ColorRange::Full,
            },
            data: PIXELS.to_vec(),
        }
    }

    /// A square metre.
    fn square() -> PictureMesh {
        PictureMesh {
            positions: vec![
                [-0.5, 1.0, -2.0],
                [-0.5, 0.0, -2.0],
                [0.5, 0.0, -2.0],
                [0.5, 1.0, -2.0],
            ],
            uvs: vec![[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
        }
    }

    #[test]
    fn what_is_written_is_read_as_it_was() {
        let square = square();
        let glb = square.glb(&picture()).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("square");
        std::fs::write(&file, &glb).unwrap();
        let (ThreeD::Mesh(mesh), looks) = ThreeD::to_draw(&file, 64).unwrap() else {
            panic!("it is a mesh");
        };
        let [surface] = &mesh.surfaces[..] else {
            panic!("it is of one material: {mesh:?}");
        };
        let read: Vec<_> = surface
            .indices
            .iter()
            .map(|at| {
                let vertex = &surface.vertices[*at as usize];
                (vertex.position, vertex.uvs[0])
            })
            .collect();
        let written = square
            .triangles
            .iter()
            .flatten()
            .map(|at| (square.positions[*at as usize], square.uvs[*at as usize]));
        assert_eq!(read, written.collect::<Vec<_>>());

        let material = &looks.materials[surface.material.unwrap()];
        assert!(material.unlit && material.two_sided);
        assert_eq!(material.see_through, SeeThrough::Nothing);
        let covering = material.covers.color.unwrap();
        assert_eq!(covering.sampling.repeats, [Wrap::Clamp; 2]);
        let shown = &looks.pictures[covering.picture];
        let rgb = shown.sizes[0].chunks_exact(4).flat_map(|pixel| &pixel[..3]);
        assert_eq!(rgb.copied().collect::<Vec<_>>(), PIXELS);

        assert_eq!(square.glb(&picture()).unwrap(), glb);
    }
}
