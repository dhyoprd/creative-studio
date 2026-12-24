//! Two Models that take and give what those of DWPose do, by the same names,
//! and are far smaller. The detector takes what is very blue for a person. The
//! pose Model puts each keypoint somewhere that depends on the whole picture
//! it is shown, and a little elsewhere if that changes a little.

use super::Noise;
use super::onnx::{input, int, ints, model, node, output, sizes, tensor};

/// The side of the detector's picture, that of the cells it looks at, and how
/// many of those there are across.
const SIDE: usize = 640;
const CELL: usize = 32;
const CELLS: usize = SIDE / CELL;
/// Its anchors of smaller strides, which it finds nothing at.
const FINER: usize = (SIDE / 8) * (SIDE / 8) + (SIDE / 16) * (SIDE / 16);
/// The numbers it gives of each anchor.
const EACH: usize = 85;
/// How large the people it finds are, in cells across and down.
const PERSON: [f32; 2] = [4.0, 9.0];

/// The size of the pose Model's picture, the side of the squares it averages,
/// and how many keypoints it gives.
const WIDTH: usize = 288;
const HEIGHT: usize = 384;
const SQUARE: usize = 48;
const KEYPOINTS: usize = 133;

/// The detector's ONNX file, always the same.
pub(super) fn detector() -> Vec<u8> {
    // From the averages of blue, green and red: how blue a cell is, up to 1,
    // whatever its brightness; the rest is always the same.
    let mut weights = vec![0.0; EACH * 3];
    let mut always = vec![0.0; EACH];
    weights[4 * 3..][..3].copy_from_slice(&[1.0 / 200.0, -1.0 / 400.0, -1.0 / 400.0]);
    for (side, size) in PERSON.into_iter().enumerate() {
        always[side] = 0.5;
        always[2 + side] = size.ln();
    }
    // It is a person if it is anything.
    always[5] = 1.0;
    let cell = [CELL, CELL];
    let cell = [ints("kernel_shape", &cell), ints("strides", &cell)].concat();
    let nodes = [
        node("AveragePool", &["images"], "averages", &cell),
        node("Conv", &["averages", "weights", "always"], "cells", &[]),
        node("Reshape", &["cells", "in_a_row"], "row", &[]),
        node("Transpose", &["row"], "coarse", &ints("perm", &[0, 2, 1])),
        node("ConstantOfShape", &["finer"], "nothing", &[]),
        node("Concat", &["nothing", "coarse"], "output", &int("axis", 1)),
    ];
    let rest = [
        tensor("weights", &[EACH, 3, 1, 1], &weights),
        tensor("always", &[EACH], &always),
        sizes("in_a_row", &[1, EACH, CELLS * CELLS]),
        sizes("finer", &[1, FINER, EACH]),
        input("images", &[1, 3, SIDE, SIDE]),
        output("output", &[1, FINER + CELLS * CELLS, EACH]),
    ];
    model(&nodes, &rest)
}

/// The pose Model's ONNX file, always the same.
pub(super) fn pose() -> Vec<u8> {
    let averages = 3 * (WIDTH / SQUARE) * (HEIGHT / SQUARE);
    let mut noise = Noise(130);
    let mut mix = || -> Vec<f32> {
        let weights = (0..averages * KEYPOINTS).map(|_| noise.number() / 6.0);
        weights.collect()
    };
    // Every place across or down, as a share of the way.
    let places = |count: usize| -> Vec<f32> {
        (0..count)
            .map(|place| place as f32 / count as f32)
            .collect()
    };
    let (across, down) = (WIDTH * 2, HEIGHT * 2);
    let square = [SQUARE, SQUARE];
    let square = [ints("kernel_shape", &square), ints("strides", &square)].concat();
    let mut nodes = vec![
        node("AveragePool", &["input"], "averages", &square),
        node("Flatten", &["averages"], "flat", &[]),
    ];
    let mut rest = vec![input("input", &[1, 3, HEIGHT, WIDTH])];
    // How sure it is of each keypoint, and where that is: from 0 to 1.
    for name in ["sure", "x", "y"] {
        let part = |of: &str| format!("{name}_{of}");
        let (weights, mixed, single) = (part("weights"), part("mixed"), part("single"));
        nodes.extend([
            node("MatMul", &["flat", &weights], &mixed, &[]),
            node("Sigmoid", &[&mixed], &single, &[]),
            node("Unsqueeze", &[&single], name, &ints("axes", &[2])),
        ]);
        rest.push(tensor(&weights, &[averages, KEYPOINTS], &mix()));
    }
    // At each place: less sure by the square of how far that is from there.
    for (name, count) in [("x", across), ("y", down)] {
        let part = |of: &str| format!("{name}_{of}");
        let (places_of, off, square) = (part("places"), part("off"), part("square"));
        let simcc = format!("simcc_{name}");
        nodes.extend([
            node("Sub", &[&places_of, name], &off, &[]),
            node("Mul", &[&off, &off], &square, &[]),
            node("Sub", &["sure", &square], &simcc, &[]),
        ]);
        rest.extend([
            tensor(&places_of, &[1, 1, count], &places(count)),
            output(&simcc, &[1, KEYPOINTS, count]),
        ]);
    }
    model(&nodes, &rest)
}
