//! Changes to an ONNX graph that has to be read before ONNX Runtime gets it:
//! where its tensors are, what its random operators draw and what it gives.
//!
//! The store has checked the file by then ([`crate::weights`]). Where a graph
//! can have tensors is found by the list of messages that it goes by too.

use std::collections::HashSet;

use studio_core::JobFailure;

use crate::weights::onnx::{KEY, LOCATION, Message, VALUE, put, put_number};

/// The attribute of a random operator that says what numbers it draws.
const NUMBERS: &[u8] = b"dtype";

/// The bytes of an ONNX file that keeps its tensors in another.
pub(super) struct Graph(Vec<u8>);

/// What a random operator drew, which is an input of the graph now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Chance {
    pub input: String,
    /// Whether it is from the normal distribution, and not evenly from 0 to 1.
    pub normal: bool,
}

/// The file is no graph that this can read.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Malformed;

impl From<Malformed> for super::NoResult {
    fn from(_: Malformed) -> super::NoResult {
        JobFailure::other("the Model's graph can't be read").into()
    }
}

impl Graph {
    pub fn new(file: Vec<u8>) -> Graph {
        Graph(file)
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    /// Says that the tensors are in the file called `name`, whatever it was
    /// called where the graph was made.
    pub fn with_tensors_in(self, name: &str) -> Result<Graph, Malformed> {
        relocated(Message::Model, &self.0, name.as_bytes()).map(Graph)
    }

    /// Makes an output of `value`, which a node of the graph gives to others.
    pub fn with_output(self, value: &str) -> Result<Graph, Malformed> {
        let (mut named, mut found) = (Vec::new(), false);
        put(&mut named, VALUE_NAME, value.as_bytes());
        let mut model = Vec::new();
        for part in parts(&self.0)? {
            if part.number != MODEL_GRAPH {
                model.extend(part.whole);
                continue;
            }
            for node in parts(part.content)? {
                let gives = || text(node.content, NODE_OUTPUT);
                found |= node.number == GRAPH_NODE && gives()? == value.as_bytes();
            }
            let mut graph = part.content.to_vec();
            put(&mut graph, GRAPH_OUTPUT, &named);
            put(&mut model, MODEL_GRAPH, &graph);
        }
        found.then_some(Graph(model)).ok_or(Malformed)
    }

    /// Makes an input of the numbers of each random operator, in the order of
    /// the graph. ONNX Runtime draws others each time, and a seed is to give
    /// the same again.
    ///
    /// What only fed those operators goes too. By the names that the graph has
    /// for its sizes, ONNX Runtime would take it to be as large as something
    /// that it isn't.
    pub fn without_chance(self) -> Result<(Graph, Vec<Chance>), Malformed> {
        let (mut model, mut chances) = (Vec::new(), Vec::new());
        for part in parts(&self.0)? {
            match part.number {
                MODEL_GRAPH => put(&mut model, MODEL_GRAPH, &drawn(part.content, &mut chances)?),
                _ => model.extend(part.whole),
            }
        }
        Ok((Graph(model), chances))
    }
}

/// The fields that matter here, by their numbers in
/// <https://github.com/onnx/onnx/blob/v1.19.0/onnx/onnx.proto>.
const MODEL_GRAPH: u64 = 7;
const GRAPH_NODE: u64 = 1;
const GRAPH_INPUT: u64 = 11;
const GRAPH_OUTPUT: u64 = 12;
/// What a graph says of a value in between.
const GRAPH_VALUE: u64 = 13;
const NODE_INPUT: u64 = 1;
const NODE_OUTPUT: u64 = 2;
const NODE_OPERATOR: u64 = 4;
const NODE_ATTRIBUTE: u64 = 5;
const ATTRIBUTE_NAME: u64 = 1;
const ATTRIBUTE_INT: u64 = 3;
const ATTRIBUTE_GRAPHS: [u64; 2] = [6, 11];
/// The name of an input or an output, or of a value in between.
const VALUE_NAME: u64 = 1;

/// The `message` in `bytes`, with every tensor of it that is elsewhere in the
/// file called `name`.
fn relocated(message: Message, bytes: &[u8], name: &[u8]) -> Result<Vec<u8>, Malformed> {
    use crate::weights::onnx::Field;
    let mut all = Vec::with_capacity(bytes.len());
    for part in parts(bytes)? {
        match message.field(part.number) {
            Some(Field::Message(inner)) => {
                put(
                    &mut all,
                    part.number,
                    &relocated(inner, part.content, name)?,
                );
            }
            Some(Field::ExternalData) if text(part.content, KEY)? == LOCATION => {
                let mut entry = Vec::new();
                put(&mut entry, KEY, LOCATION);
                put(&mut entry, VALUE, name);
                put(&mut all, part.number, &entry);
            }
            _ => all.extend(part.whole),
        }
    }
    Ok(all)
}

/// The `graph` without its random operators, which are added to `chances`.
fn drawn(graph: &[u8], chances: &mut Vec<Chance>) -> Result<Vec<u8>, Malformed> {
    let (mut nodes, others): (Vec<_>, Vec<_>) =
        (parts(graph)?.into_iter()).partition(|part| part.number == GRAPH_NODE);
    let mut kinds = Vec::new();
    let mut kept = Vec::new();
    for node in nodes {
        let operator = text(node.content, NODE_OPERATOR)?;
        if !operator.starts_with(b"Random") {
            kept.push(node);
            continue;
        }
        let input = String::from_utf8(text(node.content, NODE_OUTPUT)?.to_vec());
        chances.push(Chance {
            input: input.map_err(|_| Malformed)?,
            normal: operator.starts_with(b"RandomNormal"),
        });
        kinds.push(drawn_as(node.content)?);
    }
    nodes = kept;
    let mut outputs = HashSet::new();
    for output in others.iter().filter(|part| part.number == GRAPH_OUTPUT) {
        outputs.insert(text(output.content, VALUE_NAME)?);
    }
    // One may have fed only another that goes.
    loop {
        let (mut read, before) = (outputs.clone(), nodes.len());
        for node in &nodes {
            reads(node.content, &mut read)?;
        }
        let mut used = Vec::new();
        for node in nodes {
            let given = parts(node.content)?;
            let mut given = given.iter().filter(|part| part.number == NODE_OUTPUT);
            if given.any(|output| read.contains(output.content)) {
                used.push(node);
            }
        }
        nodes = used;
        if nodes.len() == before {
            break;
        }
    }
    let mut all: Vec<u8> = nodes.iter().flat_map(|node| node.whole).copied().collect();
    for part in others {
        // What it said of a value that is an input now.
        let of_chance = part.number == GRAPH_VALUE && {
            let name = text(part.content, VALUE_NAME)?;
            (chances.iter()).any(|chance| chance.input.as_bytes() == name)
        };
        if !of_chance {
            all.extend(part.whole);
        }
    }
    for (chance, kind) in chances.iter().zip(kinds) {
        // Of any size: a tensor type with its kind of number and no shape.
        let mut tensor = vec![1 << 3];
        put_number(&mut tensor, kind);
        let (mut of, mut input) = (Vec::new(), Vec::new());
        put(&mut of, 1, &tensor);
        put(&mut input, VALUE_NAME, chance.input.as_bytes());
        put(&mut input, 2, &of);
        put(&mut all, GRAPH_INPUT, &input);
    }
    Ok(all)
}

/// The kind of number that a random operator draws, by ONNX's numbers for
/// them: 1 is 32-bit floats, 10 is 16-bit ones.
fn drawn_as(node: &[u8]) -> Result<u64, Malformed> {
    for attribute in parts(node)? {
        if attribute.number != NODE_ATTRIBUTE || text(attribute.content, ATTRIBUTE_NAME)? != NUMBERS
        {
            continue;
        }
        let parts = parts(attribute.content)?;
        let value = parts.iter().find(|part| part.number == ATTRIBUTE_INT);
        return Ok(value.ok_or(Malformed)?.value);
    }
    Ok(1)
}

/// Adds the names of all that `node` reads to `names`, also in graphs of its
/// own.
fn reads<'a>(node: &'a [u8], names: &mut HashSet<&'a [u8]>) -> Result<(), Malformed> {
    for part in parts(node)? {
        match part.number {
            NODE_INPUT => {
                names.insert(part.content);
            }
            NODE_ATTRIBUTE => {
                let graphs = parts(part.content)?.into_iter();
                for graph in graphs.filter(|part| ATTRIBUTE_GRAPHS.contains(&part.number)) {
                    for part in parts(graph.content)? {
                        match part.number {
                            GRAPH_NODE => reads(part.content, names)?,
                            // What it gives back may be from outside.
                            GRAPH_OUTPUT => {
                                names.insert(text(part.content, VALUE_NAME)?);
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// A field of a message.
struct Part<'a> {
    number: u64,
    /// What it holds, if it is text, bytes or another message.
    content: &'a [u8],
    /// What it is, if it is a whole number.
    value: u64,
    /// All of its bytes.
    whole: &'a [u8],
}

fn parts(message: &[u8]) -> Result<Vec<Part<'_>>, Malformed> {
    let (mut rest, mut found) = (message, Vec::new());
    while !rest.is_empty() {
        let start = rest;
        let tag = number(&mut rest)?;
        let (mut content, mut value) = (&rest[..0], 0);
        let length = match tag & 7 {
            0 => {
                value = number(&mut rest)?;
                0
            }
            1 => 8,
            5 => 4,
            2 => usize::try_from(number(&mut rest)?).map_err(|_| Malformed)?,
            _ => return Err(Malformed),
        };
        let (held, after) = rest.split_at_checked(length).ok_or(Malformed)?;
        if tag & 7 == 2 {
            content = held;
        }
        rest = after;
        found.push(Part {
            number: tag >> 3,
            content,
            value,
            whole: &start[..start.len() - rest.len()],
        });
    }
    Ok(found)
}

/// The text in the first field `number` of `message`, or none.
fn text(message: &[u8], number: u64) -> Result<&[u8], Malformed> {
    let found = parts(message)?
        .into_iter()
        .find(|part| part.number == number);
    Ok(found.map_or(&[], |part| part.content))
}

/// Takes a varint off the start of `bytes`.
fn number(bytes: &mut &[u8]) -> Result<u64, Malformed> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = bytes.split_first().ok_or(Malformed)?;
        *bytes = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(Malformed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(parts: &[(u64, &[u8])]) -> Vec<u8> {
        let mut all = Vec::new();
        for (number, content) in parts {
            put(&mut all, *number, content);
        }
        all
    }

    fn node(operator: &str, inputs: &[&str], output: &str) -> Vec<u8> {
        let mut node = Vec::new();
        for input in inputs {
            put(&mut node, NODE_INPUT, input.as_bytes());
        }
        put(&mut node, NODE_OUTPUT, output.as_bytes());
        put(&mut node, NODE_OPERATOR, operator.as_bytes());
        node
    }

    /// The names of the operators, and of the inputs, that `graph` has.
    fn summary(graph: &Graph) -> (Vec<String>, Vec<String>) {
        let named = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
        let graph = text(graph.bytes(), MODEL_GRAPH).unwrap();
        let (mut operators, mut inputs) = (Vec::new(), Vec::new());
        for part in parts(graph).unwrap() {
            match part.number {
                GRAPH_NODE => operators.push(named(text(part.content, NODE_OPERATOR).unwrap())),
                GRAPH_INPUT => inputs.push(named(text(part.content, VALUE_NAME).unwrap())),
                _ => {}
            }
        }
        (operators, inputs)
    }

    #[test]
    fn what_was_random_is_an_input_and_what_only_fed_it_is_gone() {
        let value = |name: &str| message(&[(VALUE_NAME, name.as_bytes())]);
        // What an inner graph gives back keeps what it came from.
        let inner = message(&[(GRAPH_OUTPUT, &value("kept"))]);
        let mut branches = node("If", &["flag"], "branched");
        put(
            &mut branches,
            NODE_ATTRIBUTE,
            &message(&[(ATTRIBUTE_GRAPHS[0], &inner)]),
        );
        let nodes = [
            node("Shape", &["x"], "size"),
            node("ConstantOfShape", &["size"], "like"),
            node("RandomNormalLike", &["like"], "noise"),
            node("RandomUniformLike", &["x"], "phase"),
            node("Neg", &["x"], "kept"),
            branches,
            node("Sum", &["noise", "phase", "x", "branched"], "y"),
        ];
        let mut graph: Vec<(u64, &[u8])> = nodes.iter().map(|n| (GRAPH_NODE, &n[..])).collect();
        let (x, noise, y) = (value("x"), value("noise"), value("y"));
        graph.extend([
            (GRAPH_INPUT, &x[..]),
            (GRAPH_VALUE, &noise),
            (GRAPH_OUTPUT, &y),
        ]);
        let model = Graph::new(message(&[(MODEL_GRAPH, &message(&graph))]));

        let (model, chances) = model.without_chance().unwrap();

        let drawn = |input: &str, normal| Chance {
            input: input.to_owned(),
            normal,
        };
        assert_eq!(chances, [drawn("noise", true), drawn("phase", false)]);
        let (operators, inputs) = summary(&model);
        assert_eq!(operators, ["Neg", "If", "Sum"]);
        assert_eq!(inputs, ["x", "noise", "phase"]);
    }

    #[test]
    fn what_goes_on_inside_can_be_an_output() {
        let value = message(&[(VALUE_NAME, b"y")]);
        let nodes = [node("Neg", &["x"], "inside"), node("Abs", &["inside"], "y")];
        let graph = message(&[
            (GRAPH_NODE, &nodes[0]),
            (GRAPH_NODE, &nodes[1]),
            (GRAPH_OUTPUT, &value),
        ]);
        let model = || Graph::new(message(&[(MODEL_GRAPH, &graph)]));

        let told = model().with_output("inside").unwrap();

        let graph = text(told.bytes(), MODEL_GRAPH).unwrap();
        let outputs = parts(graph).unwrap().into_iter();
        let outputs = outputs.filter(|part| part.number == GRAPH_OUTPUT);
        let names = outputs.map(|part| text(part.content, VALUE_NAME).unwrap());
        assert_eq!(Vec::from_iter(names), [&b"y"[..], b"inside"]);
        assert!(model().with_output("elsewhere").is_err());
    }

    #[test]
    fn every_tensor_that_is_elsewhere_is_looked_for_under_the_new_name() {
        let entry = |key: &[u8], value: &[u8]| message(&[(1, key), (2, value)]);
        let (place, offset) = (entry(LOCATION, b"lm.onnx_data"), entry(b"offset", b"64"));
        let tensor = message(&[(13, &place), (13, &offset)]);
        // In the graph, and in the attribute of a node of a graph in a node.
        let inner_node = message(&[(NODE_ATTRIBUTE, &message(&[(5, &tensor)]))]);
        let inner = message(&[(GRAPH_NODE, &inner_node)]);
        let outer_node = message(&[(NODE_ATTRIBUTE, &message(&[(6, &inner)]))]);
        let graph = message(&[(GRAPH_NODE, &outer_node), (5, &tensor)]);
        let model = Graph::new(message(&[(MODEL_GRAPH, &graph)]));

        let model = model.with_tensors_in("0123abcd").unwrap();

        let count = |wanted: &[u8]| {
            let windows = model.bytes().windows(wanted.len());
            windows.filter(|found| *found == wanted).count()
        };
        assert_eq!(count(b"lm.onnx_data"), 0);
        assert_eq!(count(&entry(LOCATION, b"0123abcd")), 2);
        assert_eq!(count(&offset), 2, "the rest is as it was");
    }

    #[test]
    fn what_is_cut_short_is_malformed() {
        let whole = message(&[(MODEL_GRAPH, &message(&[(GRAPH_NODE, b"\x22\x03Neg")]))]);
        assert!(Graph::new(whole.clone()).without_chance().is_ok());
        for end in 1..whole.len() {
            let cut = Graph::new(whole[..end].to_vec());
            assert!(cut.without_chance().is_err(), "{end}");
        }
    }
}
