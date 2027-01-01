//! Whether an ONNX file keeps to itself. ONNX lets a tensor's data be in
//! another file, at a path the model names, and lets a model use operators
//! that only a library of their maker's brings. ONNX Runtime adds an operator
//! that wraps a Model compiled for one device, which can be in another file
//! too. A model with any of them is refused, but for one thing: if its manifest
//! pins a file for its tensors, it may keep them there. So ONNX Runtime opens
//! nothing but what was checked.
//!
//! An ONNX file is a Protocol Buffers message. This walks through it without
//! keeping any of it, so a file of gigabytes costs no memory. The field
//! numbers are from
//! <https://github.com/onnx/onnx/blob/v1.19.0/onnx/onnx.proto>.

use std::io::{BufReader, Read, Seek};

use super::format::Flaw;

/// The operator sets every ONNX Runtime has: ONNX's own, under both of its
/// names, ONNX-ML's, and Microsoft's additions, which quantized models use.
const DOMAINS: [&str; 4] = ["", "ai.onnx", "ai.onnx.ml", "com.microsoft"];
/// The operator whose `ep_cache_context` is a compiled Model, or with
/// `embed_mode` 0 the path of its file. It is the only one in ONNX Runtime's
/// own set that names a file:
/// <https://github.com/microsoft/onnxruntime/blob/v1.32.0/onnxruntime/core/graph/contrib_ops/contrib_defs.cc#L4234>.
const COMPILED: &str = "EPContext";
/// Which file a tensor is in, among what a model says of one that is elsewhere.
pub(crate) const LOCATION: &[u8] = b"location";
/// The fields with the name and the value of each such thing.
pub(crate) const KEY: u64 = 1;
pub(crate) const VALUE: u64 = 2;
/// The longest name of a domain worth reading.
const LONGEST_DOMAIN: u64 = 256;
/// The longest thing worth reading that a model says of a tensor elsewhere.
const LONGEST_ENTRY: u64 = 1024;
/// How deep graphs may nest. Each level takes a few messages.
const DEEPEST: u32 = 100;

/// The messages that can lead to a tensor or an operator. Others are skipped.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Message {
    Model,
    Graph,
    Node,
    Attribute,
    Tensor,
    SparseTensor,
    Function,
    Training,
    OperatorSet,
}

/// What a field of a [`Message`] is to this walk.
pub(crate) enum Field {
    Message(Message),
    /// The name of an operator set.
    Domain,
    /// The name of an operator.
    Operator,
    /// A piece of where a tensor's data is outside this file.
    ExternalData,
    /// Whether a tensor's data is outside this file.
    DataLocation,
}

impl Message {
    pub(crate) fn field(self, number: u64) -> Option<Field> {
        use Message::*;
        Some(Field::Message(match (self, number) {
            (Model, 7) | (Training, 1 | 2) | (Attribute, 6 | 11) => Graph,
            (Model, 8) | (Function, 9) => OperatorSet,
            (Model, 20) => Training,
            (Model, 25) => Function,
            (Graph, 1) | (Function, 7) => Node,
            (Graph, 5) | (Attribute, 5 | 10) | (SparseTensor, 1 | 2) => Tensor,
            (Graph, 15) | (Attribute, 22 | 23) => SparseTensor,
            (Node, 5) | (Function, 11) => Attribute,
            (Node, 4) => return Some(Field::Operator),
            (Node, 7) | (OperatorSet, 1) => return Some(Field::Domain),
            (Tensor, 13) => return Some(Field::ExternalData),
            (Tensor, 14) => return Some(Field::DataLocation),
            _ => return None,
        }))
    }
}

/// What the file is called that holds the tensors of the graph called `graph`.
pub(crate) fn data_of(graph: &str) -> String {
    format!("{graph}_data")
}

/// Adds the field `number` to `message`, which is text, bytes or another
/// message.
pub(crate) fn put(message: &mut Vec<u8>, number: u64, content: &[u8]) {
    put_number(message, number << 3 | 2);
    put_number(message, content.len() as u64);
    message.extend(content);
}

/// Adds a varint.
pub(crate) fn put_number(message: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        message.push(value as u8 | 0x80);
        value >>= 7;
    }
    message.push(value as u8);
}

/// Checks the ONNX file of `size` bytes that `reader` is at the start of. It
/// keeps tensors in the file called `beside`, if there is one, and in no other.
pub(super) fn check<R: Read + Seek>(
    reader: BufReader<R>,
    size: u64,
    beside: Option<&str>,
) -> Result<(), Flaw> {
    let mut walk = Walk {
        reader,
        beside,
        at: 0,
        graphs: 0,
        operator_sets: 0,
        outside: 0,
        located: 0,
    };
    walk.message(Message::Model, size, 0)?;
    if walk.graphs == 0 || walk.operator_sets == 0 {
        return Flaw::refused("it holds no model");
    }
    if walk.located < walk.outside {
        return Flaw::refused("it doesn't say where all of its tensors are");
    }
    if beside.is_some() && walk.located == 0 {
        return Flaw::refused("it has all of its tensors inside");
    }
    Ok(())
}

struct Walk<'a, R> {
    reader: BufReader<R>,
    /// The one other file that tensors may be in.
    beside: Option<&'a str>,
    /// How far into the file the reader is.
    at: u64,
    graphs: u32,
    operator_sets: u32,
    /// How many tensors are said to be outside this file, and for how many it
    /// says where.
    outside: u64,
    located: u64,
}

impl<'a, R: Read + Seek> Walk<'a, R> {
    /// Walks through the `message` that ends at `end`.
    fn message(&mut self, message: Message, end: u64, depth: u32) -> Result<(), Flaw> {
        if depth > DEEPEST {
            return Flaw::refused("it is nested too deep");
        }
        match message {
            Message::Graph => self.graphs += 1,
            Message::OperatorSet => self.operator_sets += 1,
            _ => {}
        }
        while self.at < end {
            let tag = self.number(end)?;
            let (number, wire_type) = (tag >> 3, tag & 7);
            match (message.field(number), wire_type) {
                (Some(Field::Message(inner)), 2) => {
                    let inner_end = self.length(end)?;
                    self.message(inner, inner_end, depth + 1)?;
                }
                (Some(Field::Domain), 2) => self.domain(end)?,
                (Some(Field::Operator), 2) => self.operator(end)?,
                (Some(Field::DataLocation), 0) => {
                    if self.number(end)? != 0 {
                        self.elsewhere()?;
                        self.outside += 1;
                    }
                }
                (Some(Field::ExternalData), 2) => self.entry(end)?,
                (Some(_), _) => return malformed(),
                (None, 0) => {
                    self.number(end)?;
                }
                (None, 1) => self.skip_to(self.at + 8, end)?,
                (None, 5) => self.skip_to(self.at + 4, end)?,
                (None, 2) => {
                    let to = self.length(end)?;
                    self.skip_to(to, end)?;
                }
                (None, _) => return malformed(),
            }
        }
        Ok(())
    }

    /// Reads the name of an operator set, which must be a known one.
    fn domain(&mut self, end: u64) -> Result<(), Flaw> {
        let to = self.length(end)?;
        if to - self.at > LONGEST_DOMAIN {
            return malformed();
        }
        let name = self.read_to(to)?;
        let name = String::from_utf8_lossy(&name);
        if !DOMAINS.contains(&&*name) {
            return Flaw::refused(format!(
                "it needs the custom operators {name:?}, which only a library could bring"
            ));
        }
        Ok(())
    }

    /// Reads the name of an operator, which must not be [`COMPILED`].
    fn operator(&mut self, end: u64) -> Result<(), Flaw> {
        let to = self.length(end)?;
        if to - self.at != COMPILED.len() as u64 {
            return self.skip_to(to, end);
        }
        if self.read_to(to)? == COMPILED.as_bytes() {
            return Flaw::refused(format!(
                "it wraps a Model compiled for one device ({COMPILED}), which can be in another \
                 file"
            ));
        }
        Ok(())
    }

    /// The file that tensors outside this one may be in.
    fn elsewhere(&self) -> Result<&'a str, Flaw> {
        match self.beside {
            Some(beside) => Ok(beside),
            None => Flaw::refused(
                "it keeps tensors in another file, and its manifest pins none for them",
            ),
        }
    }

    /// Reads one thing it says of a tensor that is outside this file.
    fn entry(&mut self, end: u64) -> Result<(), Flaw> {
        let beside = self.elsewhere()?;
        let to = self.length(end)?;
        if to - self.at > LONGEST_ENTRY {
            return malformed();
        }
        let (mut key, mut value) = (Vec::new(), Vec::new());
        while self.at < to {
            let tag = self.number(to)?;
            let part_ends = self.length(to)?;
            match (tag >> 3, tag & 7) {
                (KEY, 2) => key = self.read_to(part_ends)?,
                (VALUE, 2) => value = self.read_to(part_ends)?,
                _ => return malformed(),
            }
        }
        if key != LOCATION {
            return Ok(());
        }
        if value != beside.as_bytes() {
            return Flaw::refused(format!(
                "it keeps tensors in another file than {beside}, which is the only one it may"
            ));
        }
        self.located += 1;
        Ok(())
    }

    /// Reads up to `to`, which the caller knows to be near.
    fn read_to(&mut self, to: u64) -> Result<Vec<u8>, Flaw> {
        let mut bytes = vec![0; (to - self.at) as usize];
        self.reader.read_exact(&mut bytes)?;
        self.at = to;
        Ok(bytes)
    }

    /// Reads a length, and returns where what is that long ends.
    fn length(&mut self, end: u64) -> Result<u64, Flaw> {
        let length = self.number(end)?;
        match self.at.checked_add(length) {
            Some(to) if to <= end => Ok(to),
            _ => malformed(),
        }
    }

    /// Reads a varint.
    fn number(&mut self, end: u64) -> Result<u64, Flaw> {
        let mut number = 0;
        for shift in (0..64).step_by(7) {
            if self.at >= end {
                return malformed();
            }
            let mut byte = [0];
            self.reader.read_exact(&mut byte)?;
            self.at += 1;
            number |= u64::from(byte[0] & 0x7f) << shift;
            if byte[0] & 0x80 == 0 {
                return Ok(number);
            }
        }
        malformed()
    }

    fn skip_to(&mut self, to: u64, end: u64) -> Result<(), Flaw> {
        let Ok(step) = i64::try_from(to - self.at) else {
            return malformed();
        };
        if to > end {
            return malformed();
        }
        self.reader.seek_relative(step)?;
        self.at = to;
        Ok(())
    }
}

fn malformed<T>() -> Result<T, Flaw> {
    Flaw::refused("it is no well-formed ONNX file")
}
