//! Ticket #340: how near what the virtual camera of a Set films is, pixel by pixel.
//! Every distance here is worked out by hand.

mod common;

use common::splats::{Ball, ply};
use common::studio::*;
use serde_json::json;
use studio_core::{
    Camera, CameraKey, CameraPath, Color, Environment, EnvironmentKind, Format, Light, LightKind,
    LightSettings, MediaSpec, Millionths, Rational, ResolvedEnvironment, SetItemId, SplatSpec,
};
use studio_render::{Eye, FilmError, FilmPasses, SetFilm, View, set_piece_id_color};

/// From the front.
const FRONT: (usize, f64) = (2, 1.0);

/// A map, and where it was taken from.
struct Map {
    view: View,
    size: (u32, u32),
    nearness: Vec<f32>,
}

impl Map {
    /// How near what covers the pixel is in which the point `at` of the world lies,
    /// `off` pixels to the right of it and down.
    fn beside(&self, at: [f64; 3], off: [f64; 2]) -> f32 {
        let (width, height) = self.size;
        let [x, y] = self.view.seen(at).expect("it is in front of the camera");
        let x = (x + 1.0) / 2.0 * f64::from(width) + off[0];
        let y = (1.0 - y) / 2.0 * f64::from(height) + off[1];
        self.nearness[(y as u32 * width + x as u32) as usize]
    }

    fn at(&self, at: [f64; 3]) -> f32 {
        self.beside(at, [0.0; 2])
    }
}

fn opened(studio: &Studio) -> Result<SetFilm, FilmError> {
    let file = |blob: &_| studio.files[blob].clone();
    SetFilm::open(
        &studio.set,
        studio.format,
        FilmPasses::ALL,
        None,
        file,
        || true,
    )
}

fn mapped(studio: &Studio, time: Rational) -> Map {
    let size = (studio.format.width(), studio.format.height());
    let mut view = studio.view(Eye::Lens);
    view.time = time;
    Map {
        view: view.view(f64::from(size.0) / f64::from(size.1)),
        size,
        nearness: opened(studio).unwrap().nearness(time).unwrap(),
    }
}

/// Checks that something is as near as what is `metres` away.
fn assert_away(nearness: f32, metres: f64) {
    let error = f64::from(nearness) * metres - 1.0;
    assert!(error.abs() < 1e-4, "{} isn't {metres} away", 1.0 / nearness);
}

#[test]
fn a_box_is_as_near_as_it_stands_from_each_side_and_around_it_is_nothing() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    for side in SIDES {
        for distance in [2.0, 3.5] {
            studio.film_with(before(ASIDE, side, distance));
            let map = mapped(&studio, Rational::ZERO);
            assert_away(map.at(ASIDE), distance - 0.5);
            // The corners of its front, to the pixel.
            let [from, to] = side_of(ASIDE, side, [1.0; 3]);
            let [a, b] = [from, to].map(|at| map.view.seen(at).unwrap());
            for (corner, other, seen) in [(from, b, a), (to, a, b)] {
                let inward = [(other[0] - seen[0]).signum(), (seen[1] - other[1]).signum()];
                let inside = map.beside(corner, inward.map(|way| way * 1.5));
                assert_away(inside, distance - 0.5);
                let outside = map.beside(corner, inward.map(|way| way * -1.5));
                assert_eq!(outside, 0.0, "beside {corner:?}");
            }
        }
    }
}

/// What is measured is how far ahead something is, and not how far from the lens.
#[test]
fn a_wall_across_the_view_is_as_near_everywhere_and_a_floor_comes_closer() {
    let [x, y, z] = ASIDE;
    let mut studio = Studio::new();
    let wall = studio.place(&painted(), [x, y, z - 4.5]);
    wall.piece.transform.scale = millionths([50.0, 50.0, 1.0]);
    let floor = studio.place(&painted(), [x, y - 1.5, z]);
    floor.piece.transform.scale = millionths([50.0, 1.0, 50.0]);
    studio.film_with(Camera {
        // Wide, so that the corners are much farther from it than the middle.
        focal_length: Millionths::new(12.0).unwrap(),
        ..before(ASIDE, FRONT, 0.0)
    });
    let map = mapped(&studio, Rational::ZERO);
    for right in [-3.5, 0.0, 3.5] {
        for up in [0.0, 1.0, 3.5] {
            assert_away(map.at([x + right, y + up, z - 4.0]), 4.0);
        }
    }
    // A pixel is of more than one distance there.
    for ahead in [2.0, 3.0] {
        let seen = 1.0 / f64::from(map.at([x, y - 1.0, z - ahead]));
        assert!((seen - ahead).abs() < 0.05, "{seen} and not {ahead}");
    }
}

#[test]
fn what_is_nearer_hides_what_is_behind_it_whichever_was_placed_first() {
    let [x, y, z] = ASIDE;
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    studio.place(&painted(), [x, y, z + 2.0]);
    studio.film_with(before(ASIDE, FRONT, 5.0));
    for _ in 0..2 {
        assert_away(mapped(&studio, Rational::ZERO).at(ASIDE), 2.5);
        studio.set.set_pieces.reverse();
    }
}

#[test]
fn only_what_is_more_than_half_solid_covers_what_is_behind_it() {
    let [x, y, z] = ASIDE;
    let of = |mode: &str, alpha: f32| plain([1.0, 0.0, 0.0, alpha], json!({ "alphaMode": mode }));
    for (glb, away) in [
        (of("BLEND", 0.5), 5.5),
        (of("BLEND", 0.6), 3.5),
        // Holes are where it is less than half solid, and the rest is there.
        (of("MASK", 0.4), 5.5),
        (of("MASK", 0.5), 3.5),
        (of("OPAQUE", 0.1), 3.5),
    ] {
        let mut studio = Studio::new();
        studio.place(&glb, ASIDE);
        studio.place(&painted(), [x, y, z - 2.0]);
        studio.film_with(before(ASIDE, FRONT, 4.0));
        assert_away(mapped(&studio, Rational::ZERO).at(ASIDE), away);
    }
}

/// Without the grid, the lights and all else that only helps whoever arranges it.
#[test]
fn nothing_is_in_it_but_what_stands_in_the_set() {
    let mut studio = Studio::new();
    studio.film_with(Camera::default());
    let map = mapped(&studio, Rational::ZERO);
    assert!(map.nearness.iter().all(|&near| near == 0.0));
}

#[test]
fn it_is_filmed_along_the_camera_path_in_the_size_that_is_asked_for() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    studio.format = Format::new(320, 90).unwrap();
    let [start, end] = [6.5, 2.5].map(|distance| before(ASIDE, FRONT, distance));
    let keys = [(0, start), (4, end)].map(|(at, camera)| CameraKey {
        time: Rational::whole(at),
        camera,
    });
    studio.set.camera = CameraPath::new(keys.into()).unwrap();
    for time in [0, 1, 2, 4, 9] {
        let time = Rational::whole(time);
        let map = mapped(&studio, time);
        assert_eq!(map.nearness.len(), 320 * 90);
        let front = ASIDE[2] + 0.5;
        let camera = studio.set.camera.at(time).position[2].value();
        assert_away(map.at(ASIDE), camera - front);
    }
}

#[test]
fn a_set_is_filmed_whole_or_not_at_all() {
    let refused = |studio: &Studio| match opened(studio) {
        Err(FilmError::SetPiece { name, reason }) => (name, reason),
        Err(other) => panic!("{other}"),
        Ok(_) => panic!("it is filmed"),
    };
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    studio.place(b"no box", [0.0; 3]).piece.name = "Chair".to_owned();
    assert_eq!(refused(&studio).0, "Chair");

    let piece = &mut studio.set.set_pieces[1];
    let MediaSpec::Mesh(mesh) = &piece.media.spec else {
        unreachable!("a box is a mesh");
    };
    piece.media.spec = MediaSpec::Splat(SplatSpec {
        gaussians: 1,
        degree: 0,
        bounds: mesh.bounds,
        upright: Default::default(),
    });
    let (name, reason) = refused(&studio);
    assert_eq!(name.as_str(), "Chair");
    assert_eq!(reason, "it isn't what it was imported as");
}

#[test]
fn whoever_gives_up_waits_for_nothing() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE).piece.id = SetItemId(7);
    let file = |blob: &_| studio.files[blob].clone();
    let opened = SetFilm::open(
        &studio.set,
        studio.format,
        FilmPasses::DEPTH,
        None,
        file,
        || false,
    );
    assert_eq!(opened.err(), Some(FilmError::Cancelled));
}

/// An RGB8 pass picture, with helpers to sample at world points.
struct RgbMap {
    view: View,
    size: (u32, u32),
    rgb: Vec<u8>,
}

impl RgbMap {
    fn beside(&self, at: [f64; 3], off: [f64; 2]) -> [u8; 3] {
        let (width, height) = self.size;
        let [x, y] = self.view.seen(at).expect("it is in front of the camera");
        let x = ((x + 1.0) / 2.0 * f64::from(width) + off[0]) as u32;
        let y = ((1.0 - y) / 2.0 * f64::from(height) + off[1]) as u32;
        let i = ((y * width + x) * 3) as usize;
        [self.rgb[i], self.rgb[i + 1], self.rgb[i + 2]]
    }

    fn at(&self, at: [f64; 3]) -> [u8; 3] {
        self.beside(at, [0.0; 2])
    }
}

fn rgb_map(studio: &Studio, draw: impl FnOnce(&SetFilm, Rational) -> Vec<u8>) -> RgbMap {
    let size = (studio.format.width(), studio.format.height());
    let view = studio
        .view(Eye::Lens)
        .view(f64::from(size.0) / f64::from(size.1));
    let film = opened(studio).unwrap();
    RgbMap {
        view,
        size,
        rgb: draw(&film, Rational::ZERO),
    }
}

fn assert_rgb_near(got: [u8; 3], want: [u8; 3], tol: u8, label: &str) {
    for c in 0..3 {
        assert!(
            got[c].abs_diff(want[c]) <= tol,
            "{label}: got {got:?}, want {want:?} (tol {tol})"
        );
    }
}

/// Ticket #341: normals, IDs and guide on a box seen from each of its six sides.
#[test]
fn normals_ids_and_guide_agree_with_worked_out_values_from_every_side() {
    let mut studio = Studio::new();
    let piece = studio.place(&painted(), ASIDE);
    piece.piece.id = SetItemId(42);
    let expected_id = set_piece_id_color(SetItemId(42));
    for side in SIDES {
        studio.film_with(before(ASIDE, side, 3.0));
        let normals = rgb_map(&studio, |f, t| f.normals(t).unwrap());
        let ids = rgb_map(&studio, |f, t| f.ids(t).unwrap());
        let guide = rgb_map(&studio, |f, t| f.guide(t).unwrap());
        // Front face points straight towards the camera: (0, 0, +1) -> (128, 128, 255).
        assert_rgb_near(normals.at(ASIDE), [128, 128, 255], 1, "front normal");
        assert_eq!(ids.at(ASIDE), expected_id, "box ID colour");
        // Corners: inside has normal & ID; outside is exact black (0, 0, 0).
        let [from, to] = side_of(ASIDE, side, [1.0; 3]);
        let [a, b] = [from, to].map(|at| normals.view.seen(at).unwrap());
        for (corner, other, seen) in [(from, b, a), (to, a, b)] {
            let inward = [(other[0] - seen[0]).signum(), (seen[1] - other[1]).signum()];
            let inside_off = inward.map(|w| w * 1.5);
            let outside_off = inward.map(|w| w * -1.5);
            assert_rgb_near(
                normals.beside(corner, inside_off),
                [128, 128, 255],
                1,
                "inside corner normal",
            );
            assert_eq!(normals.beside(corner, outside_off), [0, 0, 0]);
            assert_eq!(ids.beside(corner, inside_off), expected_id);
            assert_eq!(ids.beside(corner, outside_off), [0, 0, 0]);
        }
        // Guide matches the Set Viewport through the lens on the box face.
        let shown = studio.shown(Eye::Lens);
        assert_rgb_near(guide.at(ASIDE), shown.at(ASIDE), 1, "guide vs viewport");
    }
}

/// Ticket #341: a turned box, an unevenly scaled box, and an unevenly scaled
/// 45° slope give exact normals (cofactor scaling), flat IDs, and matching guide.
#[test]
fn all_three_passes_handle_rotation_and_uneven_scale() {
    let mut studio = Studio::new();
    let angle = std::f64::consts::FRAC_PI_4; // 45 degrees about Y
    let (sin, cos) = (angle / 2.0).sin_cos();
    let piece = studio.place(&painted(), ASIDE);
    piece.piece.id = SetItemId(31);
    piece.piece.transform.rotation = [0.0, sin, 0.0, cos].map(|v| Millionths::new(v).unwrap());
    studio.film_with(before(ASIDE, FRONT, 3.0));

    // A +Z face rotated +45° around Y points (+sin 45°, 0, +cos 45°), i.e. to
    // the camera's right (+X -> red) and towards it (+Z -> blue).
    let s45 = std::f64::consts::FRAC_1_SQRT_2;
    let enc = |v: f64| ((v * 0.5 + 0.5) * 255.0).round() as u8;
    let normals = rgb_map(&studio, |f, t| f.normals(t).unwrap());
    let ids = rgb_map(&studio, |f, t| f.ids(t).unwrap());
    let guide = rgb_map(&studio, |f, t| f.guide(t).unwrap());
    let shown = studio.shown(Eye::Lens);
    // Sample slightly to the right of centre, on the rotated +Z face.
    let face_pt = [ASIDE[0] + 0.35, ASIDE[1], ASIDE[2] + 0.35];
    assert_rgb_near(
        normals.at(face_pt),
        [enc(s45), 128, enc(s45)],
        2,
        "rotated +45° face normal",
    );
    assert_eq!(ids.at(face_pt), set_piece_id_color(SetItemId(31)));
    assert_rgb_near(guide.at(face_pt), shown.at(face_pt), 1, "rotated box guide");
    // And slightly to the left, on the rotated -X face pointing (-cos 45°, 0, +sin 45°).
    let left_pt = [ASIDE[0] - 0.35, ASIDE[1], ASIDE[2] + 0.35];
    assert_rgb_near(
        normals.at(left_pt),
        [enc(-s45), 128, enc(s45)],
        2,
        "rotated -X face normal",
    );
    assert_eq!(ids.at(left_pt), set_piece_id_color(SetItemId(31)));
    assert_rgb_near(
        guide.at(left_pt),
        shown.at(left_pt),
        1,
        "rotated box left guide",
    );

    // Unevenly scaled (2, 0.5, 1) and turned 45° box: check normals, ids, and guide.
    let mut scaled_box = Studio::new();
    let sb = scaled_box.place(&painted(), ASIDE);
    sb.piece.id = SetItemId(32);
    sb.piece.transform.rotation = [0.0, sin, 0.0, cos].map(|v| Millionths::new(v).unwrap());
    sb.piece.transform.scale = millionths([2.0, 0.5, 1.0]);
    scaled_box.film_with(before(ASIDE, FRONT, 4.0));
    let sb_normals = rgb_map(&scaled_box, |f, t| f.normals(t).unwrap());
    let sb_ids = rgb_map(&scaled_box, |f, t| f.ids(t).unwrap());
    let sb_guide = rgb_map(&scaled_box, |f, t| f.guide(t).unwrap());
    let sb_shown = scaled_box.shown(Eye::Lens);
    // Point on the scaled +Z face: local (0.0, 0.0, 0.5) scaled by (2,0.5,1) -> (0,0,0.5)
    // then rotated +45° around Y -> (+0.5*s45, 0, +0.5*s45); normal stays (+s45, 0, +s45)
    // because the face normal is along local +Z (scaled by 1).
    let sb_pt = [ASIDE[0] + 0.35, ASIDE[1], ASIDE[2] + 0.35];
    assert_rgb_near(
        sb_normals.at(sb_pt),
        [enc(s45), 128, enc(s45)],
        2,
        "unevenly scaled turned box normal",
    );
    assert_eq!(sb_ids.at(sb_pt), set_piece_id_color(SetItemId(32)));
    assert_rgb_near(
        sb_guide.at(sb_pt),
        sb_shown.at(sb_pt),
        1,
        "unevenly scaled turned box guide",
    );

    // Uneven scale (1, 3, 1) on a 45° sloped triangle (normal (0, 1/√2, 1/√2)):
    // cofactor scaling divides the Y normal component by 3 ->
    // normalize(0, 1/3, 1) = (0, 1/√10, 3/√10) ≈ (0, 0.3162, 0.9487),
    // whereas naive scaling would wrongly give (0, 3/√10, 1/√10).
    let mut studio2 = Studio::new();
    let slope = slope_glb();
    let p2 = studio2.place(&slope, ASIDE);
    p2.piece.id = SetItemId(33);
    p2.piece.transform.scale = millionths([1.0, 3.0, 1.0]);
    studio2.film_with(before(ASIDE, FRONT, 4.0));
    let normals2 = rgb_map(&studio2, |f, t| f.normals(t).unwrap());
    let ids2 = rgb_map(&studio2, |f, t| f.ids(t).unwrap());
    let guide2 = rgb_map(&studio2, |f, t| f.guide(t).unwrap());
    let shown2 = studio2.shown(Eye::Lens);
    let inv_sqrt10 = 1.0 / 10.0_f64.sqrt();
    assert_rgb_near(
        normals2.at(ASIDE),
        [128, enc(inv_sqrt10), enc(3.0 * inv_sqrt10)],
        2,
        "unevenly scaled 45° slope normal",
    );
    assert_eq!(ids2.at(ASIDE), set_piece_id_color(SetItemId(33)));
    assert_rgb_near(guide2.at(ASIDE), shown2.at(ASIDE), 1, "uneven slope guide");
}

/// A 2×2 quad centred at the origin, sloped 45° towards +Y and +Z.
fn slope_glb() -> Vec<u8> {
    let n = std::f32::consts::FRAC_1_SQRT_2;
    let positions: [[f32; 3]; 4] = [
        [-1.0, -1.0, 1.0],
        [1.0, -1.0, 1.0],
        [1.0, 1.0, -1.0],
        [-1.0, 1.0, -1.0],
    ];
    let normals: [[f32; 3]; 4] = [[0.0, n, n]; 4];
    let indices: [u16; 6] = [0, 1, 2, 0, 2, 3];
    let mut bin = Vec::new();
    for p in &positions {
        for v in p {
            bin.extend_from_slice(&v.to_le_bytes());
        }
    }
    let norm_off = bin.len();
    for v in normals.iter().flatten() {
        bin.extend_from_slice(&v.to_le_bytes());
    }
    let idx_off = bin.len();
    for i in indices {
        bin.extend_from_slice(&i.to_le_bytes());
    }
    let doc = json!({
        "asset": { "version": "2.0" },
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": norm_off },
            { "buffer": 0, "byteOffset": norm_off, "byteLength": idx_off - norm_off },
            { "buffer": 0, "byteOffset": idx_off, "byteLength": bin.len() - idx_off }
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [-1.0, -1.0, -1.0], "max": [1.0, 1.0, 1.0] },
            { "bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3" },
            { "bufferView": 2, "componentType": 5123, "count": 6, "type": "SCALAR" }
        ],
        "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0, "NORMAL": 1 }, "indices": 2 }] }],
        "nodes": [{ "mesh": 0 }],
        "scenes": [{ "nodes": [0] }],
        "scene": 0
    });
    let mut json_bytes = serde_json::to_vec(&doc).unwrap();
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut glb = Vec::with_capacity(total);
    glb.extend_from_slice(b"glTF");
    glb.extend_from_slice(&2u32.to_le_bytes());
    glb.extend_from_slice(&(total as u32).to_le_bytes());
    glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    glb.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
    glb.extend_from_slice(&json_bytes);
    glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    glb.extend_from_slice(&0x004E4942u32.to_le_bytes());
    glb.extend_from_slice(&bin);
    glb
}

/// Ticket #341: two overlapping Set Pieces get distinct flat IDs and a light +
/// flat environment light `guide` identically to the Set Viewport.
#[test]
fn ids_separate_pieces_and_guide_reflects_lights_and_environment() {
    let [x, y, z] = ASIDE;
    let mut studio = Studio::new();
    let matte_white = a_box(
        &json!({ "pbrMetallicRoughness": { "baseColorFactor": [0.8, 0.8, 0.8, 1.0], "metallicFactor": 0.0, "roughnessFactor": 1.0 } }),
        WHITE,
        &[],
    );
    let back = studio.place(&matte_white, ASIDE);
    back.piece.id = SetItemId(10);
    let front = studio.place(&matte_white, [x + 0.6, y, z + 1.5]);
    front.piece.id = SetItemId(11);
    studio.set.environment = Some(ResolvedEnvironment {
        environment: Environment {
            kind: EnvironmentKind::Color(Color([
                Millionths::new(0.05).unwrap(),
                Millionths::new(0.1).unwrap(),
                Millionths::new(0.3).unwrap(),
            ])),
            brightness: Millionths::new(0.4).unwrap(),
        },
        media: None,
    });
    let light_pos = [x - 1.2, y + 0.8, z + 1.0];
    studio.set.lights.push(Light {
        id: SetItemId(20),
        name: "Key".to_owned(),
        settings: LightSettings {
            color: Color([
                Millionths::ONE,
                Millionths::new(0.4).unwrap(),
                Millionths::new(0.1).unwrap(),
            ]),
            brightness: Millionths::new(1.5).unwrap(),
            kind: LightKind::Directional {
                direction: [0.0, 0.0, -1.0].map(|v| Millionths::new(v).unwrap()),
            },
        },
    });
    // Point light inside the camera frustum over empty sky: its handle must NOT
    // appear in guide, normals, or IDs.
    studio.set.lights.push(Light {
        id: SetItemId(21),
        name: "InFrameLamp".to_owned(),
        settings: LightSettings {
            color: Color([Millionths::ONE, Millionths::ONE, Millionths::ONE]),
            brightness: Millionths::new(10.0).unwrap(),
            kind: LightKind::Point {
                position: millionths(light_pos),
            },
        },
    });
    studio.film_with(before(ASIDE, FRONT, 5.0));

    let normals = rgb_map(&studio, |f, t| f.normals(t).unwrap());
    assert_rgb_near(
        normals.at([x + 0.6, y, z + 2.0]),
        [128, 128, 255],
        2,
        "lit front box normal",
    );
    assert_eq!(
        normals.at(light_pos),
        [0, 0, 0],
        "no light handle in normals"
    );

    let ids = rgb_map(&studio, |f, t| f.ids(t).unwrap());
    let c10 = set_piece_id_color(SetItemId(10));
    let c11 = set_piece_id_color(SetItemId(11));
    assert_ne!(c10, c11);
    assert_eq!(ids.at([x - 0.3, y, z + 0.5]), c10);
    assert_eq!(ids.at([x + 0.6, y, z + 2.0]), c11);
    assert_eq!(ids.at([x - 2.0, y + 1.5, z]), [0, 0, 0]);
    assert_eq!(ids.at(light_pos), [0, 0, 0], "no light handle in ids");

    let guide = rgb_map(&studio, |f, t| f.guide(t).unwrap());
    let shown = studio.shown(Eye::Lens);
    // Warm directional light on the front white box makes R > G > B, matching viewport.
    let box_rgb = guide.at([x + 0.6, y, z + 2.0]);
    assert!(
        box_rgb[0] > box_rgb[1] && box_rgb[1] > box_rgb[2],
        "{box_rgb:?}"
    );
    assert_rgb_near(
        box_rgb,
        shown.at([x + 0.6, y, z + 2.0]),
        1,
        "lit box guide vs viewport",
    );
    // Sky pixel (and the point-light position over sky) shows the blue environment
    // behind everything with no light handle drawn.
    let sky_rgb = guide.at([x - 2.0, y + 1.5, z]);
    assert!(sky_rgb[2] > sky_rgb[0], "sky should be blue: {sky_rgb:?}");
    assert_rgb_near(
        sky_rgb,
        shown.at([x - 2.0, y + 1.5, z]),
        1,
        "environment sky vs viewport",
    );
    assert_rgb_near(
        guide.at(light_pos),
        sky_rgb,
        2,
        "no light handle in guide at point light position",
    );
}

/// Ticket #341 + ADR-0025: a panorama environment is decoded via MediaReader and
/// rendered into `guide` (and cached across opens on the shared GPU sky cache).
#[test]
fn guide_renders_panorama_environment_via_shared_sky_cache() {
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use studio_core::{
        BlobHash, FrameRequest, FrameStream, ImageSpec, MediaError, MediaReader, MediaRef,
    };

    use common::panorama::{Panorama, Panoramas};

    struct CountingPanoramas(AtomicUsize);
    impl MediaReader for CountingPanoramas {
        fn probe(&self, path: &Path) -> Result<MediaSpec, MediaError> {
            Panoramas.probe(path)
        }
        fn open(
            &self,
            path: &Path,
            request: FrameRequest,
        ) -> Result<Box<dyn FrameStream>, MediaError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Panoramas.open(path, request)
        }
    }

    let mut studio = Studio::new();
    let pano = Panorama {
        width: 32,
        height: 16,
        even: 0.6,
        light: 0.6,
        bright: [[0, 0], [0, 0]],
    };
    let bytes = serde_json::to_vec(&pano).unwrap();
    let blob = BlobHash::of(&bytes);
    let pano_path = studio.dir.path().join("sky.json");
    std::fs::write(&pano_path, &bytes).unwrap();
    studio.files.insert(blob, pano_path);
    studio.set.environment = Some(ResolvedEnvironment {
        environment: Environment {
            kind: EnvironmentKind::Picture {
                asset: studio_core::AssetId(1),
                turn: Millionths::ZERO,
            },
            brightness: Millionths::ONE,
        },
        media: Some(MediaRef {
            blob,
            spec: MediaSpec::Image(ImageSpec {
                width: 32,
                height: 16,
                codec: "json".to_owned(),
            }),
        }),
    });
    studio.film_with(before(ASIDE, FRONT, 4.0));

    let guide_only = FilmPasses {
        guide: true,
        depth: false,
        normals: false,
        ids: false,
    };
    let reader = Arc::new(CountingPanoramas(AtomicUsize::new(0)));
    let file = |b: &BlobHash| studio.files[b].clone();
    let film1 = SetFilm::open(
        &studio.set,
        studio.format,
        guide_only,
        Some(reader.clone()),
        file,
        || true,
    )
    .unwrap();
    let px = film1.guide(Rational::ZERO).unwrap();
    let center = ((studio.format.height() / 2) * studio.format.width() + studio.format.width() / 2)
        as usize
        * 3;
    assert!(
        px[center] > 100 && px[center + 1] > 100 && px[center + 2] > 100,
        "bright panorama guide pixel should be bright neutral, got {:?}",
        &px[center..center + 3]
    );
    assert_eq!(reader.0.load(Ordering::Relaxed), 1);

    // Second open with the same panorama blob hits the shared GPU sky cache.
    let film2 = SetFilm::open(
        &studio.set,
        studio.format,
        guide_only,
        Some(reader.clone()),
        file,
        || true,
    )
    .unwrap();
    let px2 = film2.guide(Rational::ZERO).unwrap();
    assert_eq!(px, px2);
    assert_eq!(
        reader.0.load(Ordering::Relaxed),
        1,
        "shared GPU sky cache should avoid re-decoding the same panorama blob"
    );
}

/// From where the grid of the Set Viewport isn't seen, which no guide has.
const HIGH: [f64; 3] = [20.0, 300.0, -7.0];

/// What the camera of a Set films at first, in the maps.
struct Maps {
    near: Map,
    normals: RgbMap,
    ids: RgbMap,
}

/// Those of `studio`, whose guide is checked to be what the Set Viewport shows through
/// the lens.
fn maps(studio: &mut Studio) -> Maps {
    let guide = rgb_map(studio, |film, time| film.guide(time).unwrap());
    let shown = studio.shown(Eye::Lens).frame;
    assert_eq!(guide.rgb.len(), shown.data.len() / 4 * 3);
    let shown = shown.data.chunks_exact(4).flat_map(|pixel| &pixel[..3]);
    let apart = guide.rgb.iter().zip(shown).map(|(a, b)| a.abs_diff(*b));
    assert!(apart.max().unwrap() <= 1, "the guide isn't what is shown");
    Maps {
        near: mapped(studio, Rational::ZERO),
        normals: rgb_map(studio, |film, time| film.normals(time).unwrap()),
        ids: rgb_map(studio, |film, time| film.ids(time).unwrap()),
    }
}

/// Towards the camera, in a map of normals.
const FACING: [u8; 3] = [128, 128, 255];
const MESH: SetItemId = SetItemId(50);
const SPLAT: SetItemId = SetItemId(51);

impl Maps {
    /// Checks that `id` covers the pixel in which `at` lies, `metres` ahead and facing
    /// the camera.
    fn assert_faces(&self, at: [f64; 3], id: SetItemId, metres: f64) {
        assert_away(self.near.at(at), metres);
        assert_rgb_near(self.normals.at(at), FACING, 1, "normal");
        assert_eq!(self.ids.at(at), set_piece_id_color(id));
    }

    fn assert_nothing(&self, at: [f64; 3]) {
        assert_eq!(self.near.at(at), 0.0);
        assert_eq!([self.normals.at(at), self.ids.at(at)], [[0; 3]; 2]);
    }
}

/// `balls` as the one splat of the Set.
fn place_balls(studio: &mut Studio, balls: &[Ball]) {
    studio.place_splat(&ply(balls), HIGH).piece.id = SPLAT;
}

fn ball(at: [f32; 3], scale: f32, opacity: f32) -> Ball {
    Ball {
        at,
        scale: [scale; 3],
        colour: [0.2, 0.9, 0.3],
        opacity,
        ..Ball::default()
    }
}

#[test]
fn a_splat_covers_as_far_as_it_is_more_than_half_opaque() {
    let mut studio = Studio::new();
    place_balls(&mut studio, &[ball([0.0; 3], 0.4, 0.9)]);
    studio.film_with(before(HIGH, FRONT, 4.0));
    let maps = maps(&mut studio);
    // Its opacity falls from 0.9 to a half so many metres from its middle.
    let edge = 0.4 * (2.0 * (0.9_f64 / 0.5).ln()).sqrt();
    for off in [[1.0, 0.0], [-1.0, 0.0], [0.0, 1.0], [0.0, -1.0], [0.7, 0.7]] {
        let at = |share: f64| {
            let [x, y, z] = HIGH;
            [x + off[0] * edge * share, y + off[1] * edge * share, z]
        };
        maps.assert_faces(at(0.0), SPLAT, 4.0);
        maps.assert_faces(at(0.93), SPLAT, 4.0);
        maps.assert_nothing(at(1.07));
    }
}

/// None of the three is half opaque by itself. The second one makes them be that.
#[test]
fn splats_cover_together_where_the_one_is_that_makes_it_enough() {
    let mut studio = Studio::new();
    for (nth, ahead) in [(1, -0.5), (2, 0.5), (3, 0.0)] {
        let bytes = ply(&[ball([0.0; 3], 0.45, 0.4)]);
        let [x, y, z] = HIGH;
        studio.place_splat(&bytes, [x, y, z + ahead]).piece.id = SetItemId(nth);
    }
    studio.film_with(before(HIGH, FRONT, 4.0));
    let maps = maps(&mut studio);
    assert_away(maps.near.at(HIGH), 4.0);
    assert_eq!(maps.ids.at(HIGH), set_piece_id_color(SetItemId(3)));
}

/// Half turned from facing the camera to facing its right.
const HALF_RIGHT: [f32; 4] = [0.0, 0.382_683_43, 0.0, 0.923_879_5];

/// Checks that `balls` cover the plane through [`HIGH`] that faces half right, wherever
/// the camera of `studio` sees it up to `reach` metres to each side.
fn assert_half_right(studio: &mut Studio, balls: &[Ball], reach: f64, (off, turned): (f64, u8)) {
    place_balls(studio, balls);
    studio.film_with(before(HIGH, FRONT, 3.5));
    for (width, height) in [SIZE, (1920, 1080)] {
        studio.format = Format::new(width, height).unwrap();
        let near = mapped(studio, Rational::ZERO);
        let normals = rgb_map(studio, |film, time| film.normals(time).unwrap());
        let [x, y, z] = HIGH;
        for right in (-10..=10).map(|step| f64::from(step) / 10.0 * reach) {
            for up in [-0.61, 0.0, 0.37].map(|share| share * reach) {
                let at = [x + right, y + up, z - right];
                let away = 1.0 / f64::from(near.at(at));
                assert!((away - 3.5 - right).abs() < off, "{away} at {right}");
                // As far to the right as towards the camera.
                assert_rgb_near(normals.at(at), [218, 128, 218], turned, "normal");
            }
        }
    }
}

/// One large one, as the floors and walls of captures are made of.
#[test]
fn a_flat_gaussian_lies_in_its_plane() {
    let flat = Ball {
        scale: [0.5, 0.5, 0.001],
        turn: HALF_RIGHT,
        opacity: 0.99,
        ..Ball::default()
    };
    assert_half_right(&mut Studio::new(), &[flat], 0.3, (0.006, 3));
}

/// None of them says by itself which way they face.
#[test]
fn round_gaussians_in_a_plane_face_where_their_depth_says() {
    let steps = || (-20..=20).map(|step| step as f32 * 0.03);
    let balls = steps().flat_map(|x| steps().map(move |y| ball([x, y, -x], 0.025, 0.9)));
    let balls: Vec<_> = balls.collect();
    assert_half_right(&mut Studio::new(), &balls, 0.3, (0.05, 24));
}

#[test]
fn a_mesh_is_before_a_splat_in_every_pass() {
    let mut studio = Studio::new();
    studio.place(&painted(), HIGH).piece.id = MESH;
    place_balls(&mut studio, &[ball([0.0, 0.0, -1.5], 1.0, 0.95)]);
    studio.film_with(before(HIGH, FRONT, 4.0));
    let maps = maps(&mut studio);
    maps.assert_faces(HIGH, MESH, 3.5);
    // Past the side of the box.
    let [x, y, z] = HIGH;
    maps.assert_faces([x + 0.95, y, z - 1.5], SPLAT, 5.5);
}

#[test]
fn a_mesh_is_behind_a_splat_in_every_pass() {
    let mut studio = Studio::new();
    let mesh = &mut studio.place(&painted(), HIGH).piece;
    mesh.id = MESH;
    mesh.transform.scale = millionths([3.0, 3.0, 1.0]);
    place_balls(&mut studio, &[ball([0.0, 0.0, 1.5], 0.25, 0.95)]);
    studio.film_with(before(HIGH, FRONT, 4.0));
    let maps = maps(&mut studio);
    maps.assert_faces(HIGH, SPLAT, 2.5);
    let [x, y, z] = HIGH;
    maps.assert_faces([x + 0.9, y, z + 0.5], MESH, 3.5);
}

/// What is behind the mesh doesn't count: beside the middle, what is before it isn't
/// half opaque.
#[test]
fn a_mesh_is_inside_a_splat_in_every_pass() {
    let mut studio = Studio::new();
    let mesh = &mut studio.place(&painted(), HIGH).piece;
    mesh.id = MESH;
    mesh.transform.scale = millionths([2.0, 2.0, 1.0]);
    let balls = [
        ball([-0.6, 0.0, 1.5], 0.15, 0.35),
        ball([0.0, 0.0, 1.5], 0.15, 0.9),
        ball([0.0, 0.0, -1.0], 0.8, 0.9),
    ];
    place_balls(&mut studio, &balls);
    studio.film_with(before(HIGH, FRONT, 4.0));
    let maps = maps(&mut studio);
    let [x, y, z] = HIGH;
    maps.assert_faces([x - 0.6, y, z + 1.5], MESH, 3.5);
    maps.assert_faces(HIGH, SPLAT, 2.5);
}

#[test]
fn a_set_with_splats_is_filmed_the_same_every_time() {
    let mut studio = Studio::new();
    studio.place(&painted(), HIGH);
    let steps = || (-9..=9).map(|step| step as f32 * 0.1);
    let balls = steps().flat_map(|x| steps().map(move |y| ball([x, y, x * y], 0.1, 0.45)));
    place_balls(&mut studio, &balls.collect::<Vec<_>>());
    studio.film_with(before(HIGH, FRONT, 3.0));
    let passes = || {
        let film = opened(&studio).unwrap();
        let near = film.nearness(Rational::ZERO).unwrap();
        let pictures = [film.guide(Rational::ZERO), film.normals(Rational::ZERO)];
        let ids = film.ids(Rational::ZERO).unwrap();
        (near, pictures.map(Result::unwrap), ids)
    };
    assert!(passes() == passes());
}
