//! Writes ONNX files, for Models small enough to be put together by hand. The
//! field numbers are from
//! <https://github.com/onnx/onnx/blob/v1.19.0/onnx/onnx.proto>.

/// The kinds of number, as ONNX counts them: 32-bit floats and 64-bit whole
/// numbers.
pub(super) const FLOAT: usize = 1;
pub(super) const WHOLE: usize = 7;

/// The file of a Model whose graph has `nodes`, and the tensors, inputs and
/// outputs in `rest`, as the functions below write them.
pub(super) fn model(nodes: &[Vec<u8>], rest: &[Vec<u8>]) -> Vec<u8> {
    let graph = [nodes.concat(), bytes(2, b"noise"), rest.concat()].concat();
    let operator_set = number(2, 11);
    [number(1, 6), bytes(7, &graph), bytes(8, &operator_set)].concat()
}

/// A node of a graph, with its `attributes` already written.
pub(super) fn node(operator: &str, inputs: &[&str], output: &str, attributes: &[u8]) -> Vec<u8> {
    let inputs = inputs.iter().flat_map(|input| bytes(1, input.as_bytes()));
    let mut node: Vec<u8> = inputs.collect();
    node.extend(bytes(2, output.as_bytes()));
    node.extend(bytes(4, operator.as_bytes()));
    node.extend(attributes);
    bytes(1, &node)
}

/// The attribute `name` of a node: the whole numbers `values`.
pub(super) fn ints(name: &str, values: &[usize]) -> Vec<u8> {
    let values: Vec<u8> = values.iter().flat_map(|&value| number(8, value)).collect();
    let attribute = [bytes(1, name.as_bytes()), values, number(20, 7)];
    bytes(5, &attribute.concat())
}

/// The attribute `name` of a node: the whole number `value`.
pub(super) fn int(name: &str, value: usize) -> Vec<u8> {
    let attribute = [bytes(1, name.as_bytes()), number(3, value), number(20, 2)];
    bytes(5, &attribute.concat())
}

/// A tensor of 32-bit floats that a graph has.
pub(super) fn tensor(name: &str, sizes: &[usize], values: &[f32]) -> Vec<u8> {
    let mut tensor: Vec<u8> = sizes.iter().flat_map(|&size| number(1, size)).collect();
    tensor.extend(number(2, FLOAT));
    tensor.extend(bytes(8, name.as_bytes()));
    let values: Vec<u8> = values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    tensor.extend(bytes(9, &values));
    bytes(5, &tensor)
}

/// A list of whole numbers, such as the sizes of another tensor.
pub(super) fn sizes(name: &str, values: &[usize]) -> Vec<u8> {
    let values: Vec<i64> = values.iter().map(|&value| value as i64).collect();
    whole(name, &[values.len()], &values)
}

/// A tensor of whole numbers, or a single one if it has no sizes.
pub(super) fn whole(name: &str, sizes: &[usize], values: &[i64]) -> Vec<u8> {
    let mut tensor: Vec<u8> = sizes.iter().flat_map(|&size| number(1, size)).collect();
    tensor.extend(number(2, WHOLE));
    tensor.extend(bytes(8, name.as_bytes()));
    let values: Vec<u8> = values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    tensor.extend(bytes(9, &values));
    bytes(5, &tensor)
}

/// The input of a graph, a tensor of 32-bit floats.
pub(super) fn input(name: &str, sizes: &[usize]) -> Vec<u8> {
    input_of(name, FLOAT, sizes)
}

/// The same of any `kind` of number. A size of 0 may be any.
pub(super) fn input_of(name: &str, kind: usize, sizes: &[usize]) -> Vec<u8> {
    bytes(11, &port(name, kind, sizes))
}

/// An output of a graph, the same.
pub(super) fn output(name: &str, sizes: &[usize]) -> Vec<u8> {
    output_of(name, FLOAT, sizes)
}

/// The same of any `kind` of number. A size of 0 may be any.
pub(super) fn output_of(name: &str, kind: usize, sizes: &[usize]) -> Vec<u8> {
    bytes(12, &port(name, kind, sizes))
}

fn port(name: &str, kind: usize, sizes: &[usize]) -> Vec<u8> {
    let sizes = sizes.iter().flat_map(|&size| match size {
        0 => bytes(1, &[]),
        size => bytes(1, &number(1, size)),
    });
    let shape: Vec<u8> = sizes.collect();
    let tensor = [number(1, kind), bytes(2, &shape)].concat();
    [bytes(1, name.as_bytes()), bytes(2, &bytes(1, &tensor))].concat()
}

/// A field of a message that is a whole number.
pub(super) fn number(field: usize, value: usize) -> Vec<u8> {
    [varint(field << 3), varint(value)].concat()
}

/// A field that is text, bytes or another message.
pub(super) fn bytes(field: usize, value: &[u8]) -> Vec<u8> {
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
