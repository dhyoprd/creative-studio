//! The test Provider's meshes and splats: a post with an arm towards each side
//! it was shown from, whose lengths are a pure function of the request. So a
//! test can tell which images were sent, as which views.

use std::io;
use std::path::Path;

use serde_json::json;
use studio_core::{BlobHash, BoundingBox, JobRequest, MediaSpec, SideView, ThreeDKind};

use super::frames::{FOLD_START, fold};
use super::{CUT_SHORT_MARKER, WRONG_KIND_MARKER};

/// How many of the steps that every length is counted in make a metre: 32 bits
/// hold them exactly.
const STEPS: f64 = 1024.0;
/// How far the post reaches to each side, in steps.
const HALF_A_POST: u32 = 256;
/// How long an arm is at least, and how many lengths there are.
const SHORTEST_ARM: u32 = 512;
const LENGTHS: u64 = 512;
/// How low the post is at least.
const LOWEST: u32 = 1024;
/// How thick an arm is, as a share of a metre.
const ARM: f32 = 0.0625;

/// What the shape says that the test Provider makes, in steps of a 1024th of a
/// metre from its origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShapeStamp {
    /// How far it reaches to its front, its left, its back and its right.
    sides: [u32; 4],
    /// How high it is.
    height: u32,
}

impl ShapeStamp {
    /// That of a thing seen in the image `front` and in those of `sides`, with
    /// this seed and with physically based materials if it has to.
    pub fn of(
        front: &BlobHash,
        sides: &[(SideView, BlobHash)],
        pbr_materials: bool,
        seed: u64,
    ) -> ShapeStamp {
        let arm = |image: &BlobHash| {
            let length = fold(FOLD_START, image.to_hex().as_bytes()) % LENGTHS;
            SHORTEST_ARM + length as u32
        };
        let side = |view| {
            let shown = sides.iter().find(|(side, _)| *side == view);
            shown.map_or(HALF_A_POST, |(_, image)| arm(image))
        };
        let asked = fold(FOLD_START, &seed.to_le_bytes());
        let asked = fold(asked, &[u8::from(pbr_materials)]);
        ShapeStamp {
            sides: [
                arm(front),
                side(SideView::Left),
                side(SideView::Back),
                side(SideView::Right),
            ],
            height: LOWEST + (asked % LENGTHS) as u32,
        }
    }

    /// That of a mesh or splat of this `spec`, once it is upright. `None` if
    /// the test Provider didn't make it.
    pub fn read(spec: &MediaSpec) -> Option<ShapeStamp> {
        let bounds: BoundingBox = match spec {
            MediaSpec::Mesh(mesh) => mesh.bounds,
            MediaSpec::Splat(splat) => splat.bounds.corrected(&splat.upright),
            _ => return None,
        };
        let steps = |metres: f64| {
            let steps = metres * STEPS;
            let near = (steps - steps.round()).abs() < 0.01 && steps >= 0.0;
            near.then(|| steps.round() as u32)
        };
        let [from, to] = [bounds.from, bounds.to].map(|corner| corner.map(|side| side.value()));
        let stamp = ShapeStamp {
            sides: [
                steps(to[2])?,
                steps(to[0])?,
                steps(-from[2])?,
                steps(-from[0])?,
            ],
            height: steps(to[1])?,
        };
        (from[1] == 0.0).then_some(stamp)
    }

    /// The boxes it is made of, each from its least corner to its greatest:
    /// the post, and then the arms.
    fn boxes(&self) -> Vec<[[f32; 3]; 2]> {
        let metres = |steps: u32| steps as f32 / STEPS as f32;
        let (half, height) = (metres(HALF_A_POST), metres(self.height));
        let middle = height / 2.0;
        let low = [-ARM, middle - ARM, -ARM];
        let high = [ARM, middle + ARM, ARM];
        // Where glTF has each side, in the order of `sides`.
        let ways = [(2, 1.0), (0, 1.0), (2, -1.0), (0, -1.0)];
        let arms = self.sides.iter().zip(ways);
        let arms = arms.filter(|(reach, _)| **reach > HALF_A_POST);
        let arms = arms.map(|(&reach, (axis, way))| {
            let (mut from, mut to) = (low, high);
            let ends = [half * way, metres(reach) * way];
            from[axis] = ends[0].min(ends[1]);
            to[axis] = ends[0].max(ends[1]);
            [from, to]
        });
        let post = [[-half, 0.0, -half], [half, height, half]];
        [post].into_iter().chain(arms).collect()
    }
}

/// What a request for a thing to be made in 3D comes to.
pub(super) struct Shape {
    stamp: ShapeStamp,
    kind: ThreeDKind,
    /// Whether it only begins as a file of that kind does.
    cut_short: bool,
}

impl Shape {
    /// That of `request`, if it is for one, unless the markers in `script` say
    /// otherwise.
    pub(super) fn of(request: &JobRequest, script: &str) -> Option<Shape> {
        let JobRequest::ImageTo3D {
            front,
            sides,
            kind,
            pbr_materials,
            seed,
        } = request
        else {
            return None;
        };
        let sides = sides.iter().map(|side| (side.view, side.image.blob));
        let sides = Vec::from_iter(sides);
        Some(Shape {
            stamp: ShapeStamp::of(&front.blob, &sides, *pbr_materials, *seed),
            kind: match (kind, script.contains(WRONG_KIND_MARKER)) {
                (kind, false) => *kind,
                (ThreeDKind::Mesh, true) => ThreeDKind::Splat,
                (ThreeDKind::Splat, true) => ThreeDKind::Mesh,
            },
            cut_short: script.contains(CUT_SHORT_MARKER),
        })
    }

    /// The extension of its files.
    pub(super) fn extension(&self) -> &'static str {
        match self.kind {
            ThreeDKind::Mesh => "glb",
            ThreeDKind::Splat => "ply",
        }
    }

    pub(super) fn write(&self, file: &Path) -> io::Result<()> {
        let mut bytes = match self.kind {
            ThreeDKind::Mesh => glb(&self.stamp),
            ThreeDKind::Splat => ply(&self.stamp),
        };
        if self.cut_short {
            bytes.truncate(bytes.len() / 2);
        }
        std::fs::write(file, bytes)
    }
}

/// The corners of a box, of which the bits of an index say whether it has the
/// greater x, y and z.
fn corners([from, to]: [[f32; 3]; 2]) -> [[f32; 3]; 8] {
    std::array::from_fn(|corner| {
        std::array::from_fn(|axis| match corner >> axis & 1 {
            0 => from[axis],
            _ => to[axis],
        })
    })
}

/// The triangles of a box, by its [`corners`], counter-clockwise from outside.
const TRIANGLES: [u16; 36] = [
    0, 4, 6, 0, 6, 2, 1, 3, 7, 1, 7, 5, 0, 1, 5, 0, 5, 4, 2, 6, 7, 2, 7, 3, 0, 2, 3, 0, 3, 1, 4, 5,
    7, 4, 7, 6,
];

/// A mesh of `stamp`, as a `.glb`.
fn glb(stamp: &ShapeStamp) -> Vec<u8> {
    let boxes = stamp.boxes();
    let positions: Vec<[f32; 3]> = boxes.iter().flat_map(|&each| corners(each)).collect();
    let first = (0..boxes.len() as u16).map(|index| index * 8);
    let indices = first.flat_map(|first| TRIANGLES.map(|corner| first + corner));
    let indices: Vec<u8> = indices.flat_map(u16::to_le_bytes).collect();
    let vertices: Vec<u8> = (positions.iter().flatten())
        .flat_map(|side| side.to_le_bytes())
        .collect();
    let end = |pick: fn(f32, f32) -> f32| {
        let corners = positions.iter().copied();
        let end = corners.reduce(|a, b| std::array::from_fn(|axis| pick(a[axis], b[axis])));
        end.expect("there is a post")
    };
    let json = json!({
        "asset": { "version": "2.0", "generator": "the test Provider" },
        "buffers": [{ "byteLength": vertices.len() + indices.len() }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": vertices.len() },
            { "buffer": 0, "byteOffset": vertices.len(), "byteLength": indices.len() },
        ],
        "accessors": [
            {
                "bufferView": 0, "componentType": 5126, "count": positions.len(),
                "type": "VEC3", "min": end(f32::min), "max": end(f32::max),
            },
            {
                "bufferView": 1, "componentType": 5123, "count": indices.len() / 2,
                "type": "SCALAR",
            },
        ],
        "materials": [{
            "pbrMetallicRoughness": {
                "baseColorFactor": [0.8, 0.4, 0.2, 1.0],
                "metallicFactor": 0.0,
            },
        }],
        "meshes": [{ "primitives": [{
            "attributes": { "POSITION": 0 }, "indices": 1, "material": 0,
        }] }],
        "nodes": [{ "mesh": 0 }],
        "scenes": [{ "nodes": [0] }],
        "scene": 0,
    });
    let mut json = json.to_string().into_bytes();
    json.resize(json.len().next_multiple_of(4), b' ');
    let bin = [vertices, indices].concat();
    let mut glb = Vec::new();
    let length = 12 + 8 + json.len() + 8 + bin.len();
    glb.extend(b"glTF");
    glb.extend([2, length as u32].map(u32::to_le_bytes).as_flattened());
    for (kind, chunk) in [(b"JSON", json), (b"BIN\0", bin)] {
        glb.extend((chunk.len() as u32).to_le_bytes());
        glb.extend(kind);
        glb.extend(chunk);
    }
    glb
}

/// A splat of `stamp`, as a `.ply` in the axes that those have: what a glTF has
/// to its left is to the right, and what is above is below.
fn ply(stamp: &ShapeStamp) -> Vec<u8> {
    const ALONG: u32 = 6;
    const SCALE: f32 = -3.0;
    const PROPERTIES: [&str; 14] = [
        "x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2", "opacity", "scale_0", "scale_1", "scale_2",
        "rot_0", "rot_1", "rot_2", "rot_3",
    ];
    let steps = |[from, to]: [f32; 2]| {
        let share = |step| step as f32 / (ALONG - 1) as f32;
        (0..ALONG).map(move |step| match step + 1 {
            ALONG => to,
            _ => from + (to - from) * share(step),
        })
    };
    let mut places = Vec::new();
    for [from, to] in stamp.boxes() {
        for x in steps([from[0], to[0]]) {
            for y in steps([from[1], to[1]]) {
                places.extend(steps([from[2], to[2]]).map(|z| [x, y, z]));
            }
        }
    }
    let mut ply = b"ply\nformat binary_little_endian 1.0\n".to_vec();
    ply.extend(format!("element vertex {}\n", places.len()).bytes());
    for name in PROPERTIES {
        ply.extend(format!("property float {name}\n").bytes());
    }
    ply.extend(b"end_header\n");
    for [x, y, z] in places {
        let gaussian = [
            -x, -y, z, 1.0, 0.0, -1.0, 2.0, SCALE, SCALE, SCALE, 1.0, 0.0, 0.0, 0.0,
        ];
        ply.extend(gaussian.map(f32::to_le_bytes).as_flattened());
    }
    ply
}
