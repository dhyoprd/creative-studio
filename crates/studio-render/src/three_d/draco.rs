//! Triangles packed by Draco (`KHR_draco_mesh_compression`).

use draco_core::{DataType as Packed, DecodeLimits, ErrorKind, Mesh, MeshDecoder};
use gltf::accessor::DataType;
use gltf::{Accessor, Primitive};
use serde_json::Value;
use studio_core::MediaError;

use super::document::{Document, number, numbers};
use super::{MAX_TRIANGLES, MAX_VERTICES, damaged, unsupported};

const NAME: &str = "KHR_draco_mesh_compression";

/// What Draco packed of one primitive, unpacked.
pub(super) struct Unpacked {
    mesh: Mesh,
    /// The id that each attribute has in there, by its name in glTF.
    attributes: Value,
}

/// The buffer view that Draco packed the triangles of `primitive` in, if it
/// did.
pub(super) fn packed(primitive: &Primitive<'_>) -> Option<u64> {
    number(primitive.extension_value(NAME)?, "bufferView")
}

/// Unpacks what [`packed`] says of `primitive`.
pub(super) fn unpack(
    document: &Document<'_>,
    primitive: &Primitive<'_>,
) -> Result<Unpacked, MediaError> {
    let wrong = |why: &str| damaged(format!("what Draco packed can't be unpacked: {why}"));
    let extension = primitive.extension_value(NAME);
    let attributes = extension.and_then(|extension| extension.get("attributes"));
    let attributes = attributes.ok_or_else(|| wrong("it has no attributes"))?;
    let view = packed(primitive).and_then(|view| document.gltf.views().nth(view as usize));
    let view = view.ok_or_else(|| wrong("it is nowhere"))?;
    let (bytes, _) = document.view(&view)?;
    // What it says that it holds is checked by the decoder as it goes.
    let limits = DecodeLimits::default()
        .with_max_points(MAX_VERTICES)
        .with_max_faces(MAX_TRIANGLES)
        .with_max_decoded_bytes(document.left());
    let mesh = MeshDecoder::new()
        .decode_bytes(bytes, limits)
        .map_err(|error| match error.kind() {
            ErrorKind::LimitExceeded => unsupported(format!(
                "what Draco packed unpacks to more than {} million triangles or vertices, or to \
                 more memory than is left to it",
                MAX_TRIANGLES / 1_000_000
            )),
            _ => wrong(&error.to_string()),
        })?;
    document.spend(mesh.num_faces() as u64 * size_of::<[u32; 3]>() as u64)?;
    Ok(Unpacked {
        mesh,
        attributes: attributes.clone(),
    })
}

impl Unpacked {
    pub(super) fn indices(&self) -> Vec<u32> {
        let faces = self.mesh.faces().iter();
        faces
            .flat_map(|face| face.iter().map(|point| point.0))
            .collect()
    }

    /// The attribute `name`, as [`Document::vectors`] reads `accessor`, which
    /// says how its numbers are meant. `None` if Draco didn't pack it.
    pub(super) fn vectors<const N: usize>(
        &self,
        document: &Document<'_>,
        name: &str,
        accessor: &Accessor<'_>,
        least: usize,
        fill: f32,
    ) -> Result<Option<Vec<[f32; N]>>, MediaError> {
        let Some(id) = number(&self.attributes, name) else {
            return Ok(None);
        };
        let wrong = || damaged(format!("what Draco packed has no good {name}"));
        let id = u32::try_from(id).map_err(|_| wrong())?;
        let attribute = self.mesh.attribute_by_unique_id(id).ok_or_else(wrong)?;
        let (width, kind) = (
            usize::from(attribute.num_components()),
            attribute.data_type(),
        );
        let kind = match kind {
            Packed::Int8 => DataType::I8,
            Packed::Uint8 => DataType::U8,
            Packed::Int16 => DataType::I16,
            Packed::Uint16 => DataType::U16,
            Packed::Uint32 => DataType::U32,
            Packed::Float32 => DataType::F32,
            _ => return Err(wrong()),
        };
        if !(least..=N).contains(&width) {
            return Err(wrong());
        }
        let count = self.mesh.num_points();
        document.spend(count as u64 * size_of::<[f32; N]>() as u64)?;
        let bytes = attribute.read_packed_bytes(count).map_err(|_| wrong())?;
        let size = width * kind.size();
        if bytes.len() != count * size {
            return Err(wrong());
        }
        let read = |element: &[u8]| numbers(element, kind, accessor.normalized(), fill);
        Ok(Some(bytes.chunks_exact(size).map(read).collect()))
    }
}
