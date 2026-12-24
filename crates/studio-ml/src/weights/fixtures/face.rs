//! A Model that takes and gives what SFace does, by the same names, with
//! noise for numbers and far fewer of them: the averages of small squares of
//! the picture, mixed at random. Another picture gives another result, and
//! the same face somewhere else in the picture does too.

use super::Noise;

/// The side of the picture, that of the squares, and how many numbers it
/// gives.
const SIDE: usize = 112;
const SQUARE: usize = 8;
const NUMBERS: usize = 128;

/// The ONNX file, always the same. The field numbers are from
/// <https://github.com/onnx/onnx/blob/v1.19.0/onnx/onnx.proto>.
pub(super) fn file() -> Vec<u8> {
    let averages = 3 * (SIDE / SQUARE).pow(2);
    let mut noise = Noise(131);
    let mut mix = || noise.number();
    let weights: Vec<f32> = (0..averages * NUMBERS).map(|_| mix()).collect();
    let square = [ints("kernel_shape", SQUARE), ints("strides", SQUARE)].concat();
    let graph = [
        node("Sub", &["data", "middle"], "centred", &[]),
        node("AveragePool", &["centred"], "averages", &square),
        node("Flatten", &["averages"], "flat", &[]),
        node("MatMul", &["flat", "weights"], "fc1", &[]),
        bytes(2, b"noise"),
        bytes(5, &tensor("middle", &[1], &[127.5])),
        bytes(5, &tensor("weights", &[averages, NUMBERS], &weights)),
        bytes(11, &port("data", &[1, 3, SIDE, SIDE])),
        bytes(12, &port("fc1", &[1, NUMBERS])),
    ];
    let operator_set = number(2, 11);
    [
        number(1, 6),
        bytes(7, &graph.concat()),
        bytes(8, &operator_set),
    ]
    .concat()
}

/// A node of a graph, with its `attributes` already written.
fn node(operator: &str, inputs: &[&str], output: &str, attributes: &[u8]) -> Vec<u8> {
    let inputs = inputs.iter().flat_map(|input| bytes(1, input.as_bytes()));
    let mut node: Vec<u8> = inputs.collect();
    node.extend(bytes(2, output.as_bytes()));
    node.extend(bytes(4, operator.as_bytes()));
    node.extend(attributes);
    bytes(1, &node)
}

/// The attribute `name` of a node: twice the whole number `value`.
fn ints(name: &str, value: usize) -> Vec<u8> {
    let attribute = [
        bytes(1, name.as_bytes()),
        number(8, value),
        number(8, value),
        number(20, 7),
    ];
    bytes(5, &attribute.concat())
}

/// A tensor of 32-bit floats.
fn tensor(name: &str, sizes: &[usize], values: &[f32]) -> Vec<u8> {
    let mut tensor: Vec<u8> = sizes.iter().flat_map(|&size| number(1, size)).collect();
    tensor.extend(number(2, 1));
    tensor.extend(bytes(8, name.as_bytes()));
    let values: Vec<u8> = values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    tensor.extend(bytes(9, &values));
    tensor
}

/// An input or output of the graph: a tensor of 32-bit floats.
fn port(name: &str, sizes: &[usize]) -> Vec<u8> {
    let sizes = sizes.iter().flat_map(|&size| bytes(1, &number(1, size)));
    let shape: Vec<u8> = sizes.collect();
    let tensor = [number(1, 1), bytes(2, &shape)].concat();
    [bytes(1, name.as_bytes()), bytes(2, &bytes(1, &tensor))].concat()
}

/// A field of a message that is a whole number.
fn number(field: usize, value: usize) -> Vec<u8> {
    [varint(field << 3), varint(value)].concat()
}

/// A field that is text, bytes or another message.
fn bytes(field: usize, value: &[u8]) -> Vec<u8> {
    [&varint(field << 3 | 2), &varint(value.len()), value].concat()
}

fn varint(mut value: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    while value >= 0x80 {
        bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
    bytes
}
