//! Ticket #334: the meshes of a Set are drawn where they stand, as they look, by
//! whatever adapter there is. Every colour here is worked out by hand.

mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use common::framings;
use serde_json::{Value, json};
use studio_core::{
    AssetId, BlobHash, BoundingBox, Camera, CameraKey, CameraPath, Correction, Format, Frame,
    MediaRef, MediaSpec, MeshSpec, Millionths, Rational, ResolvedSet, ResolvedSetPiece, SetItemId,
    SetPiece, Transform,
};
use studio_render::{Eye, Orbit, PieceState, SetRenderer, SetView, View, shared_device};
use tempfile::TempDir;

const SIZE: (u32, u32) = (240, 240);

type Rgb = [u8; 3];
const RED: Rgb = [255, 0, 0];
const GREEN: Rgb = [0, 255, 0];
const BLUE: Rgb = [0, 0, 255];
const YELLOW: Rgb = [255, 255, 0];
const PINK: Rgb = [255, 0, 255];
const CYAN: Rgb = [0, 255, 255];

/// The sides of a box: which axis each is across, and to which end.
const SIDES: [(usize, f64); 6] = [
    (0, 1.0),
    (0, -1.0),
    (1, 1.0),
    (1, -1.0),
    (2, 1.0),
    (2, -1.0),
];
/// What [`painted`] has them in, in the same order.
const PAINTS: [Rgb; 6] = [RED, CYAN, GREEN, PINK, BLUE, YELLOW];

fn millionths<const N: usize>(numbers: [f64; N]) -> [Millionths; N] {
    numbers.map(|number| Millionths::new(number).unwrap())
}

/// A `.glb` of a box, a metre to each side about the middle of its space, with
/// `material`. Each side has its colour of `paints` and the whole of a picture.
fn a_box(material: &Value, paints: [[f32; 4]; 6], pictures: &[Vec<u8>]) -> Vec<u8> {
    a_box_along(None, material, paints, pictures)
}

/// The same, which says along which way its pictures grow.
fn a_box_along(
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
    let images =
        (0..pictures.len()).map(|at| json!({"bufferView": 5 + at, "mimeType": "image/png"}));
    let textures = (0..pictures.len()).map(|at| json!({"source": at, "sampler": 0}));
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
    glb.extend(&bin);
    glb
}

const WHITE: [[f32; 4]; 6] = [[1.0; 4]; 6];

/// A `.png` of two by two pixels, row by row.
fn four_by(pixels: [Rgb; 4]) -> Vec<u8> {
    let pixels = pixels.map(|[r, g, b]| [r, g, b, 255]).concat();
    let picture = image::RgbaImage::from_raw(2, 2, pixels).unwrap();
    let mut png = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

/// Looks the same in any light.
fn unlit(more: Value) -> Value {
    let mut material = json!({"extensions": {"KHR_materials_unlit": {}}});
    for (name, value) in more.as_object().unwrap() {
        material[name] = value.clone();
    }
    material
}

/// A box with each side in its colour of [`PAINTS`].
fn painted() -> Vec<u8> {
    let paints = PAINTS.map(|[r, g, b]| [r, g, b, 255].map(|part| f32::from(part) / 255.0));
    a_box(&unlit(json!({})), paints, &[])
}

/// A box all over in one colour, in linear light.
fn plain(color: [f32; 4], more: Value) -> Vec<u8> {
    let mut material = unlit(more);
    material["pbrMetallicRoughness"] = json!({ "baseColorFactor": color });
    a_box(&material, WHITE, &[])
}

/// A Set to put boxes into, and what draws it.
struct Studio {
    dir: TempDir,
    files: BTreeMap<BlobHash, PathBuf>,
    renderer: SetRenderer,
    woken: Receiver<()>,
    set: ResolvedSet,
    format: Format,
}

impl Studio {
    fn new() -> Studio {
        let (wake, woken) = channel();
        Studio {
            dir: tempfile::tempdir().unwrap(),
            files: BTreeMap::new(),
            renderer: SetRenderer::new(move || {
                let _ = wake.send(());
            })
            .unwrap(),
            woken,
            set: ResolvedSet::default(),
            format: Format::new(SIZE.0, SIZE.1).unwrap(),
        }
    }

    /// Puts the box in `glb` at `position`, and returns it to be changed.
    fn place(&mut self, glb: &[u8], position: [f64; 3]) -> &mut ResolvedSetPiece {
        let blob = BlobHash::of(glb);
        let file = self.dir.path().join(blob.to_hex());
        std::fs::write(&file, glb).unwrap();
        self.files.insert(blob, file);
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
    fn filmed(&mut self, at: [f64; 3], side: (usize, f64), distance: f64) -> Shown {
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
        let camera = Camera {
            position: millionths(position),
            rotation: millionths(rotation),
            ..Camera::default()
        };
        self.film_with(camera);
        self.shown(Eye::Lens)
    }

    fn film_with(&mut self, camera: Camera) {
        let key = CameraKey {
            time: Rational::ZERO,
            camera,
        };
        self.set.camera = CameraPath::new(vec![key]).unwrap();
    }

    /// What is to be seen of the only Set Piece.
    fn state(&self) -> PieceState {
        let states: Vec<_> = self.renderer.drawn().collect();
        let [(_, state)] = states[..] else {
            panic!("there are {}", states.len());
        };
        state.clone()
    }

    fn view(&self, eye: Eye) -> SetView {
        SetView {
            set: self.set.clone(),
            time: Rational::ZERO,
            format: self.format,
            eye,
        }
    }

    /// The Set once all of it is read.
    fn shown(&mut self, eye: Eye) -> Shown {
        let view = self.view(eye);
        loop {
            self.draw(&view);
            let mut pieces = self.renderer.drawn();
            if pieces.all(|(_, state)| *state != PieceState::Waiting) {
                break;
            }
            self.woken.recv_timeout(Duration::from_secs(60)).unwrap();
        }
        self.as_drawn(&view)
    }

    fn as_drawn(&self, view: &SetView) -> Shown {
        Shown {
            view: view.view(1.0),
            frame: self.renderer.read_back().unwrap(),
        }
    }

    fn draw(&mut self, view: &SetView) -> wgpu::Texture {
        let file = |blob: &BlobHash| self.files.get(blob).cloned().map(Ok);
        self.renderer.draw(view, SIZE, file).unwrap().clone()
    }
}

/// A picture, and where it was taken from.
struct Shown {
    view: View,
    frame: Frame,
}

impl Shown {
    /// The colour where the point `at` of the world is, `off` pixels to the right
    /// of it and down.
    fn beside(&self, at: [f64; 3], off: [f64; 2]) -> Rgb {
        let [x, y] = self.view.seen(at).expect("it is in front of the camera");
        let x = (x + 1.0) / 2.0 * f64::from(SIZE.0) + off[0];
        let y = (1.0 - y) / 2.0 * f64::from(SIZE.1) + off[1];
        let at = ((y as u32 * SIZE.0 + x as u32) * 4) as usize;
        self.frame.data[at..at + 3].try_into().unwrap()
    }

    fn at(&self, at: [f64; 3]) -> Rgb {
        self.beside(at, [0.0; 2])
    }

    /// Checks that the corners `from` and `to` of something flat and facing the
    /// camera are where they should be, to the pixel, and that it is of `color`.
    fn is_from_to(&self, [from, to]: [[f64; 3]; 2], color: Rgb) {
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

fn is_near(a: Rgb, b: Rgb, most: u8) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= most)
}

/// Two opposite corners of the side of a box of this `size` about `at`.
fn side_of(at: [f64; 3], (axis, end): (usize, f64), size: [f64; 3]) -> [[f64; 3]; 2] {
    [-0.5, 0.5].map(|way| {
        [0, 1, 2].map(|i| match i == axis {
            true => at[i] + end * size[i] / 2.0,
            false => at[i] + way * size[i],
        })
    })
}

/// Away from the person who stands where the world begins, and well above the ground.
const ASIDE: [f64; 3] = [20.0, 9.0, -7.0];

#[test]
fn a_box_is_where_it_stands_and_in_its_colours_from_each_side() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    for (side, paint) in SIDES.into_iter().zip(PAINTS) {
        for distance in [2.0, 3.5] {
            let shown = studio.filmed(ASIDE, side, distance);
            assert_eq!(shown.at(ASIDE), paint, "{side:?}");
            shown.is_from_to(side_of(ASIDE, side, [1.0; 3]), paint);
        }
    }
}

/// A box whose front is half as wide and as high as what is filmed, by the table
/// that core's evaluator is tested against, covers half of the picture each way.
#[test]
fn a_box_is_as_large_through_the_lens_as_the_golden_table_says() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    let [x, y, z] = ASIDE;
    let distance = 4.0;
    for framed in framings() {
        let seen = [framed.framing.horizontal_view, framed.framing.vertical_view];
        let [width, height] = seen.map(|angle| (angle.value() / 2.0).to_radians().tan() * distance);
        let piece = &mut studio.set.set_pieces[0].piece;
        piece.transform.scale = millionths([width, height, 1.0]);
        let camera = Camera {
            position: millionths([x, y, z + 0.5 + distance]),
            rotation: millionths([0.0, 0.0, 0.0, 1.0]),
            sensor: framed.sensor,
            focal_length: framed.focal_length,
            ..Camera::default()
        };
        studio.film_with(camera);
        studio.format = framed.format;
        let frame = studio.shown(Eye::Lens).frame;
        let quarters = [SIZE.0 / 4, SIZE.0 * 3 / 4];
        for at in 0..SIZE.0 {
            let is_inside = (quarters[0]..quarters[1]).contains(&at);
            // What an edge cuts through is of both.
            if quarters.iter().any(|edge| at.abs_diff(*edge) < 2) {
                continue;
            }
            for (x, y) in [(at, SIZE.1 / 2), (SIZE.0 / 2, at)] {
                let pixel = ((y * SIZE.0 + x) * 4) as usize;
                let is_box = frame.data[pixel..pixel + 3] == BLUE;
                assert_eq!(is_box, is_inside, "{:?}: {x}, {y}", framed.format);
            }
        }
    }
}

#[test]
fn what_is_nearer_hides_what_is_behind_it_whichever_was_placed_first() {
    let [x, y, z] = ASIDE;
    let front = (2, 1.0);
    for swap in [false, true] {
        let mut studio = Studio::new();
        let near = (plain([1.0, 0.0, 0.0, 1.0], json!({})), [x, y, z]);
        let far = (
            plain([0.0, 0.0, 1.0, 1.0], json!({})),
            [x + 0.5, y, z - 2.0],
        );
        let both = if swap { [far, near] } else { [near, far] };
        for (glb, at) in both {
            studio.place(&glb, at);
        }
        let shown = studio.filmed(ASIDE, front, 4.0);
        assert_eq!(shown.at([x + 0.4, y, z + 0.5]), RED);
        // Beside the near one, with the far one's own edge further out.
        assert_eq!(shown.at([x + 0.95, y, z - 1.5]), BLUE);
        assert_ne!(shown.at([x + 1.1, y, z - 1.5]), BLUE);
    }
}

#[test]
fn a_mirrored_box_is_seen_from_outside_and_turned_about() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE).piece.transform.scale = millionths([-1.0, 1.0, 1.0]);
    for (side, paint) in [((0, 1.0), CYAN), ((0, -1.0), RED), ((2, 1.0), BLUE)] {
        let shown = studio.filmed(ASIDE, side, 3.0);
        shown.is_from_to(side_of(ASIDE, side, [1.0; 3]), paint);
    }
}

#[test]
fn a_box_is_scaled_then_turned_then_moved_after_its_correction() {
    let size = [0.5, 1.5, 1.0];
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE).piece.transform.scale = millionths(size);
    for (side, paint) in SIDES.into_iter().zip(PAINTS) {
        let shown = studio.filmed(ASIDE, side, 3.0);
        shown.is_from_to(side_of(ASIDE, side, size), paint);
    }

    // A quarter turn about y to the left brings the side at x to the back, and
    // the longer x along it.
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let piece = studio.set.set_pieces.last_mut().unwrap();
    piece.piece.transform.rotation = millionths([0.0, half, 0.0, half]);
    let shown = studio.filmed(ASIDE, (2, -1.0), 3.0);
    shown.is_from_to(side_of(ASIDE, (2, -1.0), [1.0, 1.5, 0.5]), RED);

    // The correction comes before: upright first, then as wide as is said.
    let piece = studio.set.set_pieces.last_mut().unwrap();
    piece.piece.transform.rotation = Transform::default().rotation;
    piece.correction = Correction {
        rotation: millionths([half, 0.0, 0.0, half]),
        scale: Millionths::new(0.5).unwrap(),
    };
    let shown = studio.filmed(ASIDE, (2, 1.0), 3.0);
    shown.is_from_to(side_of(ASIDE, (2, 1.0), [0.25, 0.75, 0.5]), GREEN);
}

#[test]
fn what_is_behind_shows_through_what_is_see_through() {
    let [x, y, z] = ASIDE;
    let glass = |color: [f32; 3]| {
        let [r, g, b] = color;
        plain([r, g, b, 0.5], json!({ "alphaMode": "BLEND" }))
    };
    let mut studio = Studio::new();
    studio.place(&glass([1.0, 0.0, 0.0]), ASIDE);
    studio.place(&plain([0.0, 1.0, 0.0, 1.0], json!({})), [x, y, z - 2.0]);
    let shown = studio.filmed(ASIDE, (2, 1.0), 4.0);
    // Half of each in linear light, which sRGB writes as 188.
    assert!(is_near(shown.at(ASIDE), [188, 188, 0], 1));

    // Another before it covers half of that again, in whatever order they are.
    studio.place(&glass([0.0, 0.0, 1.0]), [x, y, z + 1.5]);
    for _ in 0..2 {
        let shown = studio.filmed(ASIDE, (2, 1.0), 4.0);
        assert!(is_near(shown.at(ASIDE), [137, 137, 188], 1));
        studio.set.set_pieces.reverse();
    }
}

#[test]
fn holes_and_backs_are_seen_as_the_material_says() {
    let [x, y, z] = ASIDE;
    let front = (2, 1.0);
    let holes = |cutoff: f32| {
        let more = json!({ "alphaMode": "MASK", "alphaCutoff": cutoff });
        plain([1.0, 0.0, 0.0, 0.4], more)
    };
    for (cutoff, seen) in [(0.3, RED), (0.5, GREEN)] {
        let mut studio = Studio::new();
        studio.place(&holes(cutoff), ASIDE);
        studio.place(&plain([0.0, 1.0, 0.0, 1.0], json!({})), [x, y, z - 2.0]);
        assert_eq!(studio.filmed(ASIDE, front, 4.0).at(ASIDE), seen, "{cutoff}");
    }
    // From within, a side that has one face isn't there.
    for (two_sided, is_there) in [(true, true), (false, false)] {
        let mut studio = Studio::new();
        let red = plain([1.0, 0.0, 0.0, 1.0], json!({ "doubleSided": two_sided }));
        studio.place(&red, ASIDE);
        let shown = studio.filmed(ASIDE, front, 0.0);
        assert_eq!(shown.at([x, y, z - 0.5]) == RED, is_there);
    }
}

#[test]
fn a_picture_covers_a_side_upright() {
    let picture = four_by([RED, GREEN, BLUE, YELLOW]);
    let covered = |info: Value| {
        let mut material = unlit(json!({}));
        material["pbrMetallicRoughness"] = json!({ "baseColorTexture": info });
        a_box(&material, WHITE, std::slice::from_ref(&picture))
    };
    let quarters = |studio: &mut Studio| {
        let shown = studio.filmed(ASIDE, (2, 1.0), 3.0);
        let [x, y, z] = ASIDE;
        [(-0.25, 0.25), (0.25, 0.25), (-0.25, -0.25), (0.25, -0.25)]
            .map(|(right, up)| shown.at([x + right, y + up, z + 0.5]))
    };
    let mut studio = Studio::new();
    studio.place(&covered(json!({ "index": 0 })), ASIDE);
    assert_eq!(quarters(&mut studio), [RED, GREEN, BLUE, YELLOW]);

    // Moved by half a picture, which repeats.
    let moved = json!({ "offset": [0.5, 0.0] });
    let moved = json!({ "index": 0, "extensions": { "KHR_texture_transform": moved } });
    let mut studio = Studio::new();
    studio.place(&covered(moved), ASIDE);
    assert_eq!(quarters(&mut studio), [GREEN, RED, YELLOW, BLUE]);
}

/// Without lights, everything is lit by white from all sides.
#[test]
fn what_is_lit_evenly_gives_back_its_own_share() {
    let lit = |color: f32, metallic: f32, roughness: f32| {
        let material = json!({ "pbrMetallicRoughness": {
            "baseColorFactor": [color, color, color, 1.0],
            "metallicFactor": metallic,
            "roughnessFactor": roughness,
        }});
        let mut studio = Studio::new();
        studio.place(&a_box(&material, WHITE, &[]), ASIDE);
        studio.filmed(ASIDE, (2, 1.0), 3.0).at(ASIDE)
    };
    // What is white gives all of it back, whatever it is made of.
    for (metallic, roughness) in [(0.0, 1.0), (0.0, 0.2), (1.0, 1.0), (1.0, 0.3)] {
        let found = lit(1.0, metallic, roughness);
        assert!(
            is_near(found, [255; 3], 1),
            "{metallic} {roughness}: {found:?}"
        );
    }
    // Half, and the little that isn't metal mirrors: 0.508, which is 188.9.
    let found = lit(0.5, 0.0, 1.0);
    assert!(is_near(found, [189; 3], 1), "{found:?}");
    // A metal mirrors its own colour, and more than once in what is rough.
    let found = lit(0.5, 1.0, 0.0);
    assert!(is_near(found, [188; 3], 3), "{found:?}");
}

#[test]
fn a_box_stands_in_for_what_is_read_or_cannot_be() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    studio.filmed(ASIDE, (2, 1.0), 3.0);
    // Nobody has said yet where it is.
    let files = std::mem::take(&mut studio.files);
    let view = studio.view(Eye::Lens);
    studio.draw(&view);
    assert_eq!(studio.state(), PieceState::Waiting);
    let camera = studio.as_drawn(&view);
    let corner = [ASIDE[0] + 0.5, ASIDE[1] + 0.5, ASIDE[2] + 0.5];
    let waiting = camera.at(corner);
    assert!(waiting[2] > waiting[0] && waiting[2] > 80, "{waiting:?}");
    assert_ne!(camera.at(ASIDE), BLUE);

    // Nor will anybody.
    let view = studio.view(Eye::Lens);
    let nobody = |_: &BlobHash| Some(Err("it isn't there".to_owned()));
    studio.renderer.draw(&view, SIZE, nobody).unwrap();
    let why = PieceState::Refused("it isn't there".to_owned());
    assert_eq!(studio.state(), why);

    studio.files = files;
    let shown = studio.filmed(ASIDE, (2, 1.0), 3.0);
    assert_eq!(shown.at(ASIDE), BLUE);
    assert_eq!(studio.state(), PieceState::Drawn);

    studio.set.set_pieces.clear();
    studio.place(b"glTF, or so it says", ASIDE);
    let shown = studio.filmed(ASIDE, (2, 1.0), 3.0);
    let refused = shown.at(corner);
    assert!(
        refused[0] > 120 && refused[0] > refused[2] + 40,
        "{refused:?}"
    );
    let PieceState::Refused(why) = studio.state() else {
        panic!("it is no glTF");
    };
    assert!(why.contains("glTF"), "{why}");
}

/// Whoever shows it may ask for it as often as the window is drawn.
#[test]
fn it_is_drawn_again_only_when_something_changed() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    let first = studio.filmed(ASIDE, (2, 1.0), 3.0);
    let mut view = studio.view(Eye::Lens);
    // Whatever is drawn now covers this.
    let texture = studio.draw(&view);
    let gpu = shared_device().unwrap();
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &texture.create_view(&Default::default()),
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    gpu.queue.submit([encoder.finish()]);

    studio.draw(&view);
    let same = studio.renderer.read_back().unwrap();
    assert!(same.data.iter().all(|byte| *byte == 255));

    let piece = &mut view.set.set_pieces[0].piece;
    piece.transform.position[0] = Millionths::new(ASIDE[0] + 0.01).unwrap();
    studio.draw(&view);
    let moved = studio.renderer.read_back().unwrap();
    assert!(moved.data != same.data && moved.data != first.frame.data);
}

#[test]
fn meshes_are_seen_from_outside_too() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    let orbit = Orbit {
        target: ASIDE,
        distance: 5.0,
        around: 0.0,
        above: 0.0,
    };
    let shown = studio.shown(Eye::Outside(orbit));
    assert_eq!(shown.at(ASIDE), BLUE);
    shown.is_from_to(side_of(ASIDE, (2, 1.0), [1.0; 3]), BLUE);
}

/// The ground lies where a floor does, and is seen on it unbroken.
#[test]
fn the_grid_is_seen_on_a_floor() {
    let mut studio = Studio::new();
    let floor = studio.place(&plain([1.0, 0.0, 0.0, 1.0], json!({})), [0.0, -0.5, 0.0]);
    floor.piece.transform.scale = millionths([60.0, 1.0, 60.0]);
    for (around, above) in [(0.9, 0.35), (0.3, 0.1), (-0.6, 0.8)] {
        let orbit = Orbit {
            around,
            above,
            ..Orbit::default()
        };
        let shown = studio.shown(Eye::Outside(orbit));
        let mut seen = 0;
        for step in 0..200 {
            let at = [-5.0 + f64::from(step) / 20.0, 0.0, -3.0];
            let is_in = |at: [f64; 2]| at.iter().all(|x| x.abs() < 0.98);
            if shown.view.seen(at).is_some_and(is_in) {
                assert_ne!(shown.at(at), RED, "{at:?} from {around}, {above}");
                seen += 1;
            }
        }
        assert!(seen > 30, "{seen}");
        // And between its lines there is the floor.
        assert_eq!(shown.at([0.5, 0.0, -2.5]), RED);
    }
}

#[test]
fn pictures_say_what_shines_and_what_is_in_the_shade() {
    let pictures = [
        four_by([RED, GREEN, BLUE, YELLOW]),
        // Of which only the first counts.
        four_by([[0, 255, 255], [255, 0, 0], [128, 0, 0], [255, 255, 255]]),
    ];
    let corners = |material: Value| {
        let mut studio = Studio::new();
        studio.place(&a_box(&material, WHITE, &pictures), ASIDE);
        let shown = studio.filmed(ASIDE, (2, 1.0), 3.0);
        let [x, y, z] = ASIDE;
        [(-0.25, 0.25), (0.25, 0.25), (-0.25, -0.25), (0.25, -0.25)]
            .map(|(right, up)| shown.at([x + right, y + up, z + 0.5]))
    };
    let black = json!({ "baseColorFactor": [0.0, 0.0, 0.0, 1.0], "metallicFactor": 1.0 });
    let shines = corners(json!({
        "pbrMetallicRoughness": black,
        "emissiveFactor": [1.0, 1.0, 1.0],
        "emissiveTexture": { "index": 0 },
    }));
    for (found, wanted) in shines.into_iter().zip([RED, GREEN, BLUE, YELLOW]) {
        assert!(is_near(found, wanted, 2), "{found:?} for {wanted:?}");
    }
    // Half of the light there is, which sRGB writes as 188.
    let shaded = corners(json!({ "occlusionTexture": { "index": 1 } }));
    for (found, wanted) in shaded.into_iter().zip([0, 255, 188, 255]) {
        assert!(is_near(found, [wanted; 3], 2), "{found:?} for {wanted}");
    }
}

/// A file may say of the way its pictures grow that there is none, or that it is
/// straight up from the surface.
#[test]
fn bumps_without_a_way_to_lie_leave_a_surface_as_it_is() {
    let level = four_by([[128, 128, 255]; 4]);
    let material = json!({ "normalTexture": { "index": 0 } });
    for tangent in [[0.0; 4], [0.0, 0.0, 1.0, 1.0], [1.0, 0.0, 0.0, 0.0]] {
        let mut studio = Studio::new();
        let pictures = std::slice::from_ref(&level);
        let glb = a_box_along(Some(tangent), &material, WHITE, pictures);
        studio.place(&glb, ASIDE);
        let found = studio.filmed(ASIDE, (2, 1.0), 3.0).at(ASIDE);
        assert!(is_near(found, [255; 3], 1), "{tangent:?}: {found:?}");
    }
}

/// Whoever shows it may go away, and comes back to the same picture.
#[test]
fn a_cleared_picture_is_drawn_again() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    let before = studio.filmed(ASIDE, (2, 1.0), 3.0);
    studio.renderer.clear();
    assert_eq!(studio.renderer.drawn().count(), 0);
    assert!(studio.renderer.read_back().is_none());
    let after = studio.filmed(ASIDE, (2, 1.0), 3.0);
    assert!(after.frame.data == before.frame.data);
}
