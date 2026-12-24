//! A Model that takes and gives what SFace does, by the same names, with
//! noise for numbers and far fewer of them: the averages of small squares of
//! the picture, mixed at random. Another picture gives another result, and
//! the same face somewhere else in the picture does too.

use super::Noise;
use super::onnx::{input, ints, model, node, output, tensor};

/// The side of the picture, that of the squares, and how many numbers it
/// gives.
const SIDE: usize = 112;
const SQUARE: usize = 8;
const NUMBERS: usize = 128;

/// The ONNX file, always the same.
pub(super) fn file() -> Vec<u8> {
    let averages = 3 * (SIDE / SQUARE).pow(2);
    let mut noise = Noise(131);
    let mut mix = || noise.number();
    let weights: Vec<f32> = (0..averages * NUMBERS).map(|_| mix()).collect();
    let square = [SQUARE, SQUARE];
    let square = [ints("kernel_shape", &square), ints("strides", &square)].concat();
    let nodes = [
        node("Sub", &["data", "middle"], "centred", &[]),
        node("AveragePool", &["centred"], "averages", &square),
        node("Flatten", &["averages"], "flat", &[]),
        node("MatMul", &["flat", "weights"], "fc1", &[]),
    ];
    let rest = [
        tensor("middle", &[1], &[127.5]),
        tensor("weights", &[averages, NUMBERS], &weights),
        input("data", &[1, 3, SIDE, SIDE]),
        output("fc1", &[1, NUMBERS]),
    ];
    model(&nodes, &rest)
}
