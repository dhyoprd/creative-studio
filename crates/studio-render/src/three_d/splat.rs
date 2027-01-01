//! Clouds of Gaussians, whatever they were written in.
//!
//! They are as training left them: in the axes of their file, and with the colour
//! that they are seen in, whatever light there is. The [`Correction`] beside them
//! turns them into glTF's axes, where x is to the left, y up and z to the front.
//! Whoever writes one splat in several formats turns them so, and so the same
//! splat stands the same way whatever it came in.

mod gltf;
mod harmonics;
mod ply;
mod spz;

use half::f16;
use studio_core::{Correction, MediaError};

use super::{REACH, unsupported};

pub(super) use gltf::{NAME, Splatting, read as of_gltf};
pub(super) use ply::{MAGIC as PLY, read as of_ply};
pub(super) use spz::{GZIP, MAGIC as SPZ, read as of_spz};

/// The most Gaussians that one is made of.
const MAX_GAUSSIANS: u64 = 10_000_000;
/// The highest degree of spherical harmonics that is kept.
const MAX_DEGREE: u8 = 3;
/// What the constant one of the spherical harmonics is.
const CONSTANT: f32 = 0.282_094_8;

/// Everything that is drawn of a splat.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Splat {
    pub gaussians: Vec<Gaussian>,
    /// How fine the spherical harmonics are, from 0 for none to 3.
    pub degree: u8,
    /// Of each Gaussian in turn, and from the lowest harmonic that isn't the
    /// constant one to the highest: how much red, green and blue it adds to the
    /// colour. They are seen along the splat's own axes.
    pub harmonics: Vec<f16>,
    /// Whether its colours are amounts of light. Else they are as sRGB encodes
    /// them, and that is how they are to be blended.
    pub is_linear: bool,
    /// What makes it upright.
    pub upright: Correction,
}

/// One Gaussian. Positions are in metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gaussian {
    pub position: [f32; 3],
    /// Its standard deviation along each of its own axes, in metres.
    pub scale: [f32; 3],
    /// How its axes are turned: a quaternion x, y, z, w of length 1.
    pub rotation: [f32; 4],
    /// Before its harmonics, and it may be outside 0 to 1.
    pub color: [f32; 3],
    /// From 0 to 1.
    pub opacity: f32,
}

/// How many numbers the harmonics of one Gaussian are at most.
const MOST_HARMONICS: usize = harmonic_count(MAX_DEGREE) * 3;

/// How many harmonics there are up to `degree`, without the constant one.
const fn harmonic_count(degree: u8) -> usize {
    let side = degree as usize + 1;
    side * side - 1
}

impl Splat {
    /// The corners with the least and the most x, y and z of where its Gaussians'
    /// middles are. `None` if there is nothing.
    pub fn bounds(&self) -> Option<[[f32; 3]; 2]> {
        super::bounds(self.gaussians.iter().map(|gaussian| gaussian.position))
    }

    /// An empty one with harmonics up to `degree`.
    fn new(degree: u8, upright: Correction) -> Splat {
        Splat {
            degree,
            upright,
            ..Splat::default()
        }
    }

    /// Takes the memory that `count` of them need.
    fn reserve(&mut self, count: usize) {
        self.gaussians.reserve_exact(count);
        self.harmonics
            .reserve_exact(count * harmonic_count(self.degree) * 3);
    }

    /// Adds `gaussian`, unless it makes no sense. Captures have a few of those,
    /// where training went astray.
    fn push(&mut self, mut gaussian: Gaussian, harmonics: impl Iterator<Item = f32>) {
        let rotation = gaussian.rotation.map(f64::from);
        let length = rotation.iter().map(|x| x * x).sum::<f64>().sqrt();
        gaussian.rotation = rotation.map(|x| (x / length) as f32);
        gaussian.opacity = gaussian.opacity.clamp(0.0, 1.0);
        let is_near = |x: &f32| x.abs() <= REACH;
        let is_size = |x: &f32| (0.0..=REACH).contains(x);
        let is_there = gaussian.position.iter().all(is_near)
            && gaussian.scale.iter().all(is_size)
            && gaussian.rotation.iter().all(|x| x.is_finite())
            && gaussian.color.iter().all(|x| x.is_finite())
            && gaussian.opacity.is_finite();
        if !is_there {
            return;
        }
        let from = self.harmonics.len();
        self.harmonics.extend(harmonics.map(f16::from_f32));
        if self.harmonics[from..].iter().all(|x| x.is_finite()) {
            self.gaussians.push(gaussian);
        } else {
            self.harmonics.truncate(from);
        }
    }

    /// Refuses one that nothing is left of.
    fn checked(self) -> Result<Splat, MediaError> {
        match self.gaussians.is_empty() {
            true => Err(unsupported("there is no Gaussian in it")),
            false => Ok(self),
        }
    }
}

/// The colour that the constant harmonic of `amount` gives.
fn color(amount: f32) -> f32 {
    0.5 + CONSTANT * amount
}

/// The Hamilton product: `b` first and then `a`.
fn turned(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

/// The quaternion x, y, z, w that turns as the matrix of these columns does,
/// which are of length 1 and at right angles.
fn quaternion([x, y, z]: [[f64; 3]; 3]) -> [f64; 4] {
    // Four times the square of each part, of which the largest is exact enough
    // to find the others by.
    let squares = [
        1.0 + x[0] - y[1] - z[2],
        1.0 - x[0] + y[1] - z[2],
        1.0 - x[0] - y[1] + z[2],
        1.0 + x[0] + y[1] + z[2],
    ];
    let largest = (0..4).max_by(|a, b| squares[*a].total_cmp(&squares[*b]));
    let parts = match largest.unwrap_or(3) {
        0 => [squares[0], x[1] + y[0], x[2] + z[0], y[2] - z[1]],
        1 => [x[1] + y[0], squares[1], y[2] + z[1], z[0] - x[2]],
        2 => [x[2] + z[0], y[2] + z[1], squares[2], x[1] - y[0]],
        _ => [y[2] - z[1], z[0] - x[2], x[1] - y[0], squares[3]],
    };
    let length = parts.iter().map(|part| part * part).sum::<f64>().sqrt();
    // As most write it, with w not below 0.
    let sign = if parts[3] < 0.0 { -1.0 } else { 1.0 };
    parts.map(|part| sign * part / length)
}

/// `count`, if that many are read.
fn checked_count(count: u64) -> Result<usize, MediaError> {
    match count <= MAX_GAUSSIANS {
        true => Ok(count as usize),
        false => Err(unsupported(format!(
            "it has {count} Gaussians, and at most {} million are read",
            MAX_GAUSSIANS / 1_000_000
        ))),
    }
}
