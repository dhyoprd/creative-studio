//! Buffer views packed by meshopt (`EXT_meshopt_compression`, and the same with
//! a few more ways to pack as `KHR_meshopt_compression`).

use gltf::buffer::View;
use meshopt::encoding::{
    decode_filter_color, decode_filter_exp, decode_filter_oct, decode_filter_quat,
    decode_index_buffer, decode_index_sequence, decode_vertex_buffer,
};
use serde_json::Value;
use studio_core::MediaError;

use super::damaged;
use super::document::number;

const NAMES: [&str; 2] = ["EXT_meshopt_compression", "KHR_meshopt_compression"];

/// Where a packed buffer view has its bytes, and how they were packed.
pub(super) struct Packed {
    pub(super) buffer: usize,
    pub(super) offset: u64,
    pub(super) length: u64,
    /// How large one element is, unpacked.
    pub(super) stride: usize,
    count: usize,
    packing: Packing,
}

enum Packing {
    Attributes(Filter),
    Triangles,
    Indices,
}

enum Filter {
    None,
    Octahedral,
    Quaternion,
    Exponential,
    Color,
}

/// How `view` is packed, if it is.
pub(super) fn packed(view: &View<'_>) -> Result<Option<Packed>, MediaError> {
    let extension = NAMES.iter().find_map(|name| view.extension_value(name));
    let Some(extension) = extension else {
        return Ok(None);
    };
    let read = Packed::read(extension);
    let wrong = || damaged(format!("buffer view {} is packed wrongly", view.index()));
    read.map(Some).ok_or_else(wrong)
}

impl Packed {
    fn read(extension: &Value) -> Option<Packed> {
        let size = |name| usize::try_from(number(extension, name)?).ok();
        let word = |name| extension.get(name).and_then(Value::as_str);
        let (stride, count) = (size("byteStride")?, size("count")?);
        let filter = match word("filter") {
            None | Some("NONE") => Filter::None,
            Some("OCTAHEDRAL") => Filter::Octahedral,
            Some("QUATERNION") => Filter::Quaternion,
            Some("EXPONENTIAL") => Filter::Exponential,
            Some("COLOR") => Filter::Color,
            Some(_) => return None,
        };
        let fits = match (word("mode")?, &filter) {
            ("ATTRIBUTES", Filter::None | Filter::Exponential) => {
                stride.is_multiple_of(4) && (4..=256).contains(&stride)
            }
            ("ATTRIBUTES", Filter::Octahedral | Filter::Color) => matches!(stride, 4 | 8),
            ("ATTRIBUTES", Filter::Quaternion) => stride == 8,
            ("TRIANGLES", Filter::None) => matches!(stride, 2 | 4) && count.is_multiple_of(3),
            ("INDICES", Filter::None) => matches!(stride, 2 | 4),
            _ => false,
        };
        let packing = match word("mode")? {
            "TRIANGLES" => Packing::Triangles,
            "INDICES" => Packing::Indices,
            _ => Packing::Attributes(filter),
        };
        fits.then_some(Packed {
            buffer: size("buffer")?,
            offset: number(extension, "byteOffset").unwrap_or(0),
            length: number(extension, "byteLength")?,
            stride,
            count,
            packing,
        })
    }

    pub(super) fn unpacked_length(&self) -> u64 {
        (self.count as u64).saturating_mul(self.stride as u64)
    }

    pub(super) fn unpack(&self, bytes: &[u8]) -> Result<Vec<u8>, MediaError> {
        let unpacked = match (&self.packing, self.stride) {
            (Packing::Attributes(filter), _) => self.attributes(filter, bytes),
            (Packing::Triangles, 2) => decode_index_buffer::<u16>(bytes, self.count).map(shorts),
            (Packing::Triangles, _) => decode_index_buffer::<u32>(bytes, self.count).map(words),
            (Packing::Indices, 2) => decode_index_sequence::<u16>(bytes, self.count).map(shorts),
            (Packing::Indices, _) => decode_index_sequence::<u32>(bytes, self.count).map(words),
        };
        unpacked.map_err(|error| damaged(format!("what meshopt packed can't be unpacked: {error}")))
    }

    fn attributes(&self, filter: &Filter, bytes: &[u8]) -> meshopt::Result<Vec<u8>> {
        let count = self.count;
        Ok(match (filter, self.stride) {
            (Filter::Octahedral, 4) => {
                let mut elements: Vec<[i8; 4]> = decode_vertex_buffer(bytes, count)?;
                decode_filter_oct(&mut elements);
                elements
                    .into_flattened()
                    .into_iter()
                    .map(|b| b as u8)
                    .collect()
            }
            (Filter::Octahedral, _) => {
                let mut elements: Vec<[i16; 4]> = decode_vertex_buffer(bytes, count)?;
                decode_filter_oct(&mut elements);
                signed_shorts(elements)
            }
            (Filter::Quaternion, _) => {
                let mut elements: Vec<[i16; 4]> = decode_vertex_buffer(bytes, count)?;
                decode_filter_quat(&mut elements);
                signed_shorts(elements)
            }
            (Filter::Color, 4) => {
                let mut elements: Vec<[u8; 4]> = decode_vertex_buffer(bytes, count)?;
                decode_filter_color(&mut elements);
                elements.into_flattened()
            }
            (Filter::Color, _) => {
                let mut elements: Vec<[u16; 4]> = decode_vertex_buffer(bytes, count)?;
                decode_filter_color(&mut elements);
                shorts(elements.into_flattened())
            }
            (Filter::Exponential, _) => {
                let mut elements = self.words(bytes)?;
                let (each, _) = elements.as_chunks_mut::<1>();
                decode_filter_exp(each);
                words(elements)
            }
            (Filter::None, _) => words(self.words(bytes)?),
        })
    }

    /// The elements one after the other, each as whole words.
    fn words(&self, bytes: &[u8]) -> meshopt::Result<Vec<u32>> {
        /// An element of a length that only the Asset knows.
        #[derive(Clone)]
        struct Element<const N: usize>([u32; N]);
        impl<const N: usize> Default for Element<N> {
            fn default() -> Self {
                Element([0; N])
            }
        }
        fn read<const N: usize>(bytes: &[u8], count: usize) -> meshopt::Result<Vec<u32>> {
            let elements: Vec<Element<N>> = decode_vertex_buffer(bytes, count)?;
            Ok(elements.into_iter().flat_map(|element| element.0).collect())
        }
        macro_rules! of_length {
            ($($words:literal)*) => {
                match self.stride / 4 {
                    $($words => read::<$words>(bytes, self.count),)*
                    _ => unreachable!("no longer element is packed"),
                }
            };
        }
        of_length!(
            1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32
            33 34 35 36 37 38 39 40 41 42 43 44 45 46 47 48 49 50 51 52 53 54 55 56 57 58 59 60 61
            62 63 64
        )
    }
}

fn signed_shorts(elements: Vec<[i16; 4]>) -> Vec<u8> {
    let numbers = elements.into_flattened().into_iter();
    numbers.flat_map(i16::to_le_bytes).collect()
}

fn shorts(numbers: Vec<u16>) -> Vec<u8> {
    numbers.into_iter().flat_map(u16::to_le_bytes).collect()
}

fn words(numbers: Vec<u32>) -> Vec<u8> {
    numbers.into_iter().flat_map(u32::to_le_bytes).collect()
}
