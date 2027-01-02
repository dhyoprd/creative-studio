//! Splats made up of a few Gaussians, and what each should cover, worked out from
//! where its middle and its ends come to be.

use serde_json::json;
use studio_core::{BoundingBox, Correction, MediaSpec, ResolvedSetPiece, SplatSpec};
use studio_render::View;

use super::studio::{Rgb, SIZE, Studio, millionths, packed_glb};

/// What the constant one of the spherical harmonics is.
const CONSTANT: f32 = 0.282_094_8;

#[derive(Debug, Clone)]
pub struct Ball {
    pub at: [f32; 3],
    pub scale: [f32; 3],
    /// A quaternion x, y, z, w.
    pub turn: [f32; 4],
    /// As sRGB encodes it.
    pub colour: [f32; 3],
    pub opacity: f32,
    /// Three numbers to each. All of a splat have as many.
    pub harmonics: Vec<[f32; 3]>,
}

impl Default for Ball {
    fn default() -> Ball {
        Ball {
            at: [0.0; 3],
            scale: [0.25; 3],
            turn: [0.0, 0.0, 0.0, 1.0],
            colour: [1.0; 3],
            opacity: 1.0,
            harmonics: Vec::new(),
        }
    }
}

/// `balls` as training writes them.
pub fn ply(balls: &[Ball]) -> Vec<u8> {
    let names = ["x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2"].map(str::to_owned);
    let each = balls[0].harmonics.len();
    let rest = (0..each * 3).map(|nth| format!("f_rest_{nth}"));
    let others = "opacity scale_0 scale_1 scale_2 rot_0 rot_1 rot_2 rot_3".split(' ');
    let names = names.into_iter().chain(rest);
    let names = names.chain(others.map(str::to_owned));
    let mut header = format!(
        "ply\nformat binary_little_endian 1.0\nelement vertex {}\n",
        balls.len()
    );
    names.for_each(|name| header.push_str(&format!("property float {name}\n")));
    header.push_str("end_header\n");
    let mut bytes = header.into_bytes();
    for ball in balls {
        let [x, y, z, w] = ball.turn;
        // No sigmoid gives a whole 1.
        let opacity = ball.opacity.clamp(1e-6, 1.0 - 1e-6);
        let numbers = (ball.at.into_iter())
            .chain(ball.colour.map(|part| (part - 0.5) / CONSTANT))
            .chain((0..3).flat_map(|part| ball.harmonics.iter().map(move |all| all[part])))
            .chain([(opacity / (1.0 - opacity)).ln()])
            .chain(ball.scale.map(f32::ln))
            .chain([w, x, y, z]);
        bytes.extend(numbers.flat_map(f32::to_le_bytes));
    }
    bytes
}

impl Studio {
    /// Puts the splat in `bytes` at `position`, and returns it to be changed. Its own
    /// axes are taken for glTF's.
    pub fn place_splat(&mut self, bytes: &[u8], position: [f64; 3]) -> &mut ResolvedSetPiece {
        let piece = self.place(bytes, position);
        piece.media.spec = MediaSpec::Splat(SplatSpec {
            gaussians: 1,
            degree: 0,
            bounds: BoundingBox {
                from: millionths([-0.5; 3]),
                to: millionths([0.5; 3]),
            },
            upright: Correction::NONE,
        });
        piece
    }
}

/// How much of the pixel at `x`, `y` is covered by `ball`, of which `put` says
/// where each of its points comes to be.
pub fn covers(
    view: &View,
    ball: &Ball,
    put: impl Fn([f64; 3]) -> [f64; 3],
    pixel: [u32; 2],
) -> f64 {
    let seen = |at| {
        let [x, y] = view.seen(put(at)).unwrap();
        let [wide, high] = [SIZE.0, SIZE.1].map(f64::from);
        [(x + 1.0) / 2.0 * wide, (1.0 - y) / 2.0 * high]
    };
    let at = ball.at.map(f64::from);
    let middle = seen(at);
    let (mut xx, mut xy, mut yy) = (0.3, 0.0, 0.3);
    for axis in 0..3 {
        let mut end = [0.0; 3];
        end[axis] = 1e-4;
        let end = turned(ball.turn.map(f64::from), end);
        let end = seen([0, 1, 2].map(|i| at[i] + end[i]));
        let long = f64::from(ball.scale[axis]) / 1e-4;
        let [dx, dy] = [0, 1].map(|i| (end[i] - middle[i]) * long);
        (xx, xy, yy) = (xx + dx * dx, xy + dx * dy, yy + dy * dy);
    }
    let [dx, dy] = [0, 1].map(|i| f64::from(pixel[i]) + 0.5 - middle[i]);
    let away = (yy * dx * dx - 2.0 * xy * dx * dy + xx * dy * dy) / (xx * yy - xy * xy);
    match away <= 9.0 {
        true => f64::from(ball.opacity) * (-0.5 * away).exp(),
        false => 0.0,
    }
}

/// `v` turned by the quaternion x, y, z, w.
pub fn turned([x, y, z, w]: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    let cross = |a: [f64; 3], b: [f64; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let across = cross([x, y, z], v).map(|n| n * 2.0);
    let again = cross([x, y, z], across);
    [0, 1, 2].map(|i| v[i] + w * across[i] + again[i])
}

pub fn light(encoded: f64) -> f64 {
    match encoded <= 0.04045 {
        true => encoded / 12.92,
        false => ((encoded + 0.055) / 1.055).powf(2.4),
    }
}

pub fn encoded(light: f64) -> f64 {
    match light <= 0.003_130_8 {
        true => light * 12.92,
        false => 1.055 * light.powf(1.0 / 2.4) - 0.055,
    }
}

/// What is to be seen where `layer` covers so much of `behind`, all but the amount
/// as sRGB encodes it.
pub fn over(layer: [f64; 3], covers: f64, behind: [f64; 3]) -> Rgb {
    [0, 1, 2].map(|i| {
        let light = light(layer[i]) * covers + light(behind[i]) * (1.0 - covers);
        (encoded(light) * 255.0).round() as u8
    })
}

/// A `.glb` of one Gaussian with the constant harmonic alone, whose colour is in the
/// colour space that glTF calls `space`.
pub fn glb(space: &str, colour: [f32; 3]) -> Vec<u8> {
    let ball = Ball::default();
    let numbers: Vec<f32> = (ball.at.into_iter())
        .chain(ball.turn)
        .chain([0.5; 3])
        .chain([1.0])
        .chain(colour.map(|part| (part - 0.5) / CONSTANT))
        .collect();
    let bin: Vec<u8> = numbers.iter().flat_map(|x| x.to_le_bytes()).collect();
    let own = |name: &str| format!("KHR_gaussian_splatting:{name}");
    let parts = [
        ("POSITION".to_owned(), "VEC3", 0, 12),
        (own("ROTATION"), "VEC4", 12, 16),
        (own("SCALE"), "VEC3", 28, 12),
        (own("OPACITY"), "SCALAR", 40, 4),
        (own("SH_DEGREE_0_COEF_0"), "VEC3", 44, 12),
    ];
    let attributes = parts.iter().enumerate();
    let attributes = attributes.map(|(at, (name, ..))| (name.clone(), json!(at)));
    let views = parts.iter();
    let views =
        views.map(|(.., at, length)| json!({"buffer": 0, "byteOffset": at, "byteLength": length}));
    let accessors = parts.iter().enumerate();
    let accessors = accessors.map(|(at, (name, kind, ..))| {
        let mut accessor =
            json!({"bufferView": at, "componentType": 5126, "count": 1, "type": kind});
        if name == "POSITION" {
            accessor["min"] = json!(ball.at);
            accessor["max"] = json!(ball.at);
        }
        accessor
    });
    let splatting = json!({
        "kernel": "ellipse",
        "colorSpace": space,
        "projection": "perspective",
        "sortingMethod": "cameraDistance",
    });
    let gltf = json!({
        "asset": {"version": "2.0"},
        "extensionsUsed": ["KHR_gaussian_splatting"],
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{
            "mode": 0,
            "attributes": attributes.collect::<serde_json::Map<_, _>>(),
            "extensions": {"KHR_gaussian_splatting": splatting},
        }]}],
        "accessors": accessors.collect::<Vec<_>>(),
        "bufferViews": views.collect::<Vec<_>>(),
        "buffers": [{"byteLength": bin.len()}],
    });
    packed_glb(&gltf, &bin)
}
