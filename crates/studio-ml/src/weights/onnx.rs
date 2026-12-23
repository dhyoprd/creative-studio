//! Whether an ONNX file keeps to itself. ONNX lets a tensor's data be in
//! another file, at a path the model names, and lets a model use operators
//! that only a library of their maker's brings. ONNX Runtime adds an operator
//! that wraps a Model compiled for one device, which can be in another file
//! too. None of them is ever needed here: a model with any is refused, so ONNX
//! Runtime opens nothing but the file it is given.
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
/// The longest name of a domain worth reading.
const LONGEST_DOMAIN: u64 = 256;
/// How deep graphs may nest. Each level takes a few messages.
const DEEPEST: u32 = 100;

/// The messages that can lead to a tensor or an operator. Others are skipped.
#[derive(Clone, Copy, PartialEq)]
enum Message {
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
enum Field {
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
    fn field(self, number: u64) -> Option<Field> {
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

/// Checks the ONNX file of `size` bytes that `reader` is at the start of.
pub(super) fn check<R: Read + Seek>(reader: BufReader<R>, size: u64) -> Result<(), Flaw> {
    let mut walk = Walk {
        reader,
        at: 0,
        graphs: 0,
        operator_sets: 0,
    };
    walk.message(Message::Model, size, 0)?;
    if walk.graphs == 0 || walk.operator_sets == 0 {
        return Flaw::refused("it holds no model");
    }
    Ok(())
}

struct Walk<R> {
    reader: BufReader<R>,
    /// How far into the file the reader is.
    at: u64,
    graphs: u32,
    operator_sets: u32,
}

impl<R: Read + Seek> Walk<R> {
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
                        return external_data();
                    }
                }
                (Some(Field::ExternalData), 2) => return external_data(),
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

fn external_data<T>() -> Result<T, Flaw> {
    Flaw::refused("it keeps tensors in another file, and only complete files are taken")
}

fn malformed<T>() -> Result<T, Flaw> {
    Flaw::refused("it is no well-formed ONNX file")
}
