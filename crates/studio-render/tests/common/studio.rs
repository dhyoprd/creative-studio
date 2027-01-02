//! A Set to put boxes into, and the pictures that are taken of it.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::{Value, json};
use studio_core::{
    AssetId, BlobHash, BoundingBox, Camera, CameraKey, CameraPath, Correction, Format, Frame,
    MediaRef, MediaSpec, MeshSpec, Millionths, Rational, ResolvedSet, ResolvedSetPiece, SetItemId,
    SetPiece, Transform,
};
use studio_render::{DrawState, Eye, SetRenderer, SetView, View};
use tempfile::TempDir;

use super::panorama::Panoramas;

pub const SIZE: (u32, u32) = (240, 240);

pub type Rgb = [u8; 3];
pub const RED: Rgb = [255, 0, 0];
pub const GREEN: Rgb = [0, 255, 0];
pub const BLUE: Rgb = [0, 0, 255];
pub const YELLOW: Rgb = [255, 255, 0];
pub const PINK: Rgb = [255, 0, 255];
pub const CYAN: Rgb = [0, 255, 255];

/// The sides of a box: which axis each is across, and to which end.
pub const SIDES: [(usize, f64); 6] = [
    (0, 1.0),
    (0, -1.0),
    (1, 1.0),
    (1, -1.0),
    (2, 1.0),
    (2, -1.0),
];
/// What [`painted`] has them in, in the same order.
pub const PAINTS: [Rgb; 6] = [RED, CYAN, GREEN, PINK, BLUE, YELLOW];

pub fn millionths<const N: usize>(numbers: [f64; N]) -> [Millionths; N] {
    numbers.map(|number| Millionths::new(number).unwrap())
}

/// A `.glb` of a box, a metre to each side about the middle of its space, with
/// `material`. Each side has its colour of `paints` and the whole of a picture.
pub fn a_box(material: &Value, paints: [[f32; 4]; 6], pictures: &[Vec<u8>]) -> Vec<u8> {
    a_box_along(None, material, paints, pictures)
}

/// The same, which says along which way its pictures grow.
pub fn a_box_along(
    tangent: Option<[f32; 4]>,
    material: &Value,
    paints: [[f32; 4]; 6],
    pictures: &[Vec<u8>],
) -> Vec<u8> {
    let (mut positions, mut normals, mut colors, mut uvs) = (vec![], vec![], vec![], vec![]);
    let mut indices: Vec<u16> = Vec::new();
    for ((axis, end), paint) in SIDES.into_iter().zip(paints) {
        let first = positions.len() as u16 / 3;
        // As seen from outside: to the right and up.
        let (right, up) = match axis {
            0 => ([0.0, 0.0, -end], [0.0, 1.0, 0.0]),
            1 => ([1.0, 0.0, 0.0], [0.0, 0.0, -end]),
            _ => ([end, 0.0, 0.0], [0.0, 1.0, 0.0]),
        };
        for (across, above) in [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)] {
            for i in 0..3 {
                let out = if i == axis { end } else { 0.0 };
                positions.push((out / 2.0 + right[i] * across + up[i] * above) as f32);
                normals.push(out as f32);
            }
            colors.extend(paint);
            uvs.extend([across as f32 + 0.5, 0.5 - above as f32]);
        }
        indices.extend([0, 1, 2, 0, 2, 3].map(|corner| first + corner));
    }
    let floats = |list: &[f32]| {
        list.iter()
            .flat_map(|x| x.to_le_bytes())
            .collect::<Vec<u8>>()
    };
    let mut blocks = vec![
        floats(&positions),
        floats(&normals),
        floats(&colors),
        floats(&uvs),
        indices.iter().flat_map(|x| x.to_le_bytes()).collect(),
    ];
    blocks.extend(pictures.iter().cloned());
    if let Some(tangent) = tangent {
        blocks.push(floats(&tangent.repeat(24)));
    }
    let (mut bin, mut views) = (Vec::new(), Vec::new());
    for block in &blocks {
        views.push(json!({"buffer": 0, "byteOffset": bin.len(), "byteLength": block.len()}));
        bin.extend(block);
        bin.resize(bin.len().next_multiple_of(4), 0);
    }
    let accessor = |view, kind, component, count| json!({"bufferView": view, "type": kind, "componentType": component, "count": count});
    let mut accessors = vec![
        accessor(0, "VEC3", 5126, 24),
        accessor(1, "VEC3", 5126, 24),
        accessor(2, "VEC4", 5126, 24),
        accessor(3, "VEC2", 5126, 24),
        accessor(4, "SCALAR", 5123, 36),
    ];
    accessors[0]["min"] = json!([-0.5, -0.5, -0.5]);
    accessors[0]["max"] = json!([0.5, 0.5, 0.5]);
    let is_webp = |at: usize| pictures[at].starts_with(b"RIFF");
    let images = (0..pictures.len()).map(|at| {
        let kind = if is_webp(at) { "webp" } else { "png" };
        json!({"bufferView": 5 + at, "mimeType": format!("image/{kind}")})
    });
    let textures = (0..pictures.len()).map(|at| match is_webp(at) {
        true => json!({"extensions": {"EXT_texture_webp": {"source": at}}, "sampler": 0}),
        false => json!({"source": at, "sampler": 0}),
    });
    let mut gltf = json!({
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{
            "attributes": {"POSITION": 0, "NORMAL": 1, "COLOR_0": 2, "TEXCOORD_0": 3},
            "indices": 4,
            "material": 0,
        }]}],
        "materials": [material],
        "extensionsUsed": ["KHR_materials_unlit"],
        "accessors": accessors,
        "bufferViews": views,
        "buffers": [{"byteLength": bin.len()}],
    });
    if tangent.is_some() {
        let accessors = gltf["accessors"].as_array_mut().unwrap();
        accessors.push(accessor(5 + pictures.len(), "VEC4", 5126, 24));
        gltf["meshes"][0]["primitives"][0]["attributes"]["TANGENT"] = json!(5);
    }
    if !pictures.is_empty() {
        gltf["images"] = images.collect();
        gltf["textures"] = textures.collect();
        // Neither smooth nor in other sizes.
        gltf["samplers"] = json!([{"magFilter": 9728, "minFilter": 9728}]);
    }
    packed_glb(&gltf, &bin)
}

/// A `.glb` of `gltf`, whose only buffer is `bin`.
pub fn packed_glb(gltf: &Value, bin: &[u8]) -> Vec<u8> {
    let mut json = gltf.to_string().into_bytes();
    json.resize(json.len().next_multiple_of(4), b' ');
    let mut glb = Vec::new();
    glb.extend(b"glTF");
    for word in [2, 12 + 8 + json.len() + 8 + bin.len(), json.len()] {
        glb.extend((word as u32).to_le_bytes());
    }
    glb.extend(b"JSON");
    glb.extend(&json);
    glb.extend((bin.len() as u32).to_le_bytes());
    glb.extend(b"BIN\0");
    glb.extend(bin);
    glb
}

pub const WHITE: [[f32; 4]; 6] = [[1.0; 4]; 6];

/// A `.png` of two by two pixels, row by row.
pub fn four_by(pixels: [Rgb; 4]) -> Vec<u8> {
    let pixels = pixels.map(|[r, g, b]| [r, g, b, 255]).concat();
    let picture = image::RgbaImage::from_raw(2, 2, pixels).unwrap();
    let mut png = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

/// Looks the same in any light.
pub fn unlit(more: Value) -> Value {
    let mut material = json!({"extensions": {"KHR_materials_unlit": {}}});
    for (name, value) in more.as_object().unwrap() {
        material[name] = value.clone();
    }
    material
}

/// A box with each side in its colour of [`PAINTS`].
pub fn painted() -> Vec<u8> {
    let paints = PAINTS.map(|[r, g, b]| [r, g, b, 255].map(|part| f32::from(part) / 255.0));
    a_box(&unlit(json!({})), paints, &[])
}

/// A box all over in one colour, in linear light.
pub fn plain(color: [f32; 4], more: Value) -> Vec<u8> {
    let mut material = unlit(more);
    material["pbrMetallicRoughness"] = json!({ "baseColorFactor": color });
    a_box(&material, WHITE, &[])
}

/// A Set to put boxes into, and what draws it.
pub struct Studio {
    pub dir: TempDir,
    pub files: BTreeMap<BlobHash, PathBuf>,
    pub renderer: SetRenderer,
    pub woken: Receiver<()>,
    pub set: ResolvedSet,
    pub format: Format,
    pub selected: Option<SetItemId>,
}

impl Studio {
    pub fn new() -> Studio {
        let (wake, woken) = channel();
        Studio {
            dir: tempfile::tempdir().unwrap(),
            files: BTreeMap::new(),
            renderer: SetRenderer::new(Arc::new(Panoramas), move || {
                let _ = wake.send(());
            })
            .unwrap(),
            woken,
            set: ResolvedSet::default(),
            format: Format::new(SIZE.0, SIZE.1).unwrap(),
            selected: None,
        }
    }

    /// Writes `bytes` to a file that is found by them.
    pub fn keep(&mut self, bytes: &[u8]) -> BlobHash {
        let blob = BlobHash::of(bytes);
        let file = self.dir.path().join(blob.to_hex());
        std::fs::write(&file, bytes).unwrap();
        self.files.insert(blob, file);
        blob
    }

    /// Puts the box in `glb` at `position`, and returns it to be changed.
    pub fn place(&mut self, glb: &[u8], position: [f64; 3]) -> &mut ResolvedSetPiece {
        let blob = self.keep(glb);
        self.set.set_pieces.push(ResolvedSetPiece {
            piece: SetPiece {
                id: SetItemId(self.set.set_pieces.len() as u64 + 1),
                name: "Box".to_owned(),
                asset: AssetId(1),
                transform: Transform {
                    position: millionths(position),
                    ..Transform::default()
                },
            },
            media: MediaRef {
                blob,
                spec: MediaSpec::Mesh(MeshSpec {
                    triangles: 12,
                    materials: 1,
                    bounds: BoundingBox {
                        from: millionths([-0.5; 3]),
                        to: millionths([0.5; 3]),
                    },
                    animated: false,
                }),
            },
            correction: Correction::NONE,
        });
        self.set.set_pieces.last_mut().unwrap()
    }

    /// The Set as a camera that looks along `side` the other way sees it, from
    /// `distance` before `at`.
    pub fn filmed(&mut self, at: [f64; 3], side: (usize, f64), distance: f64) -> Shown {
        self.film_with(before(at, side, distance));
        self.shown(Eye::Lens)
    }

    pub fn film_with(&mut self, camera: Camera) {
        let key = CameraKey {
            time: Rational::ZERO,
            camera,
        };
        self.set.camera = CameraPath::new(vec![key]).unwrap();
    }

    /// What is to be seen of the only Set Piece.
    pub fn state(&self) -> DrawState {
        let states: Vec<_> = self.renderer.drawn().collect();
        let [(_, state)] = states[..] else {
            panic!("there are {}", states.len());
        };
        state.clone()
    }

    pub fn view(&self, eye: Eye) -> SetView {
        SetView {
            set: self.set.clone(),
            time: Rational::ZERO,
            format: self.format,
            eye,
            selected: self.selected,
        }
    }

    /// The Set once all of it is read.
    pub fn shown(&mut self, eye: Eye) -> Shown {
        let view = self.view(eye);
        loop {
            self.draw(&view);
            let mut pieces = self.renderer.drawn().map(|(_, state)| state);
            let environment = self.renderer.environment();
            if pieces.all(|state| *state != DrawState::Waiting)
                && environment != Some(&DrawState::Waiting)
            {
                break;
            }
            self.woken.recv_timeout(Duration::from_secs(60)).unwrap();
        }
        self.as_drawn(&view)
    }

    pub fn as_drawn(&self, view: &SetView) -> Shown {
        Shown {
            view: view.view(1.0),
            frame: self.renderer.read_back().unwrap(),
        }
    }

    pub fn draw(&mut self, view: &SetView) -> wgpu::Texture {
        let file = |blob: &BlobHash| self.files.get(blob).cloned().map(Ok);
        self.renderer.draw(view, SIZE, file).unwrap().clone()
    }
}

/// A camera that looks along `side` the other way, from `distance` before `at`.
pub fn before(at: [f64; 3], side: (usize, f64), distance: f64) -> Camera {
    let (axis, end) = side;
    let half = std::f64::consts::FRAC_1_SQRT_2;
    // It looks along -z, with y up.
    let rotation = match side {
        (0, 1.0) => [0.0, half, 0.0, half],
        (0, _) => [0.0, -half, 0.0, half],
        (1, 1.0) => [-half, 0.0, 0.0, half],
        (1, _) => [half, 0.0, 0.0, half],
        (_, 1.0) => [0.0, 0.0, 0.0, 1.0],
        _ => [0.0, 1.0, 0.0, 0.0],
    };
    let mut position = at;
    position[axis] += end * distance;
    Camera {
        position: millionths(position),
        rotation: millionths(rotation),
        ..Camera::default()
    }
}

/// A picture, and where it was taken from.
pub struct Shown {
    pub view: View,
    pub frame: Frame,
}

impl Shown {
    /// The colour where the point `at` of the world is, `off` pixels to the right
    /// of it and down.
    pub fn beside(&self, at: [f64; 3], off: [f64; 2]) -> Rgb {
        let [x, y] = self.view.seen(at).expect("it is in front of the camera");
        let x = (x + 1.0) / 2.0 * f64::from(SIZE.0) + off[0];
        let y = (1.0 - y) / 2.0 * f64::from(SIZE.1) + off[1];
        let at = ((y as u32 * SIZE.0 + x as u32) * 4) as usize;
        self.frame.data[at..at + 3].try_into().unwrap()
    }

    pub fn at(&self, at: [f64; 3]) -> Rgb {
        self.beside(at, [0.0; 2])
    }

    /// Checks that the corners `from` and `to` of something flat and facing the
    /// camera are where they should be, to the pixel, and that it is of `color`.
    pub fn is_from_to(&self, [from, to]: [[f64; 3]; 2], color: Rgb) {
        let [a, b] = [from, to].map(|at| self.view.seen(at).unwrap());
        for (corner, other, seen) in [(from, b, a), (to, a, b)] {
            // Pixels run down and the view up.
            let inward = [(other[0] - seen[0]).signum(), (seen[1] - other[1]).signum()];
            let inside = self.beside(corner, inward.map(|way| way * 1.5));
            assert_eq!(inside, color, "inside {corner:?}");
            for out in [[-1.5, 1.5], [1.5, -1.5], [-1.5, -1.5]] {
                let off = [inward[0] * out[0], inward[1] * out[1]];
                assert_ne!(self.beside(corner, off), color, "{off:?} beside {corner:?}");
            }
        }
    }
}

pub fn is_near(a: Rgb, b: Rgb, most: u8) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= most)
}

/// Two opposite corners of the side of a box of this `size` about `at`.
pub fn side_of(at: [f64; 3], (axis, end): (usize, f64), size: [f64; 3]) -> [[f64; 3]; 2] {
    [-0.5, 0.5].map(|way| {
        [0, 1, 2].map(|i| match i == axis {
            true => at[i] + end * size[i] / 2.0,
            false => at[i] + way * size[i],
        })
    })
}

/// Away from the person who stands where the world begins, and well above the ground.
pub const ASIDE: [f64; 3] = [20.0, 9.0, -7.0];
