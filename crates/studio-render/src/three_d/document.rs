//! What the JSON of a glTF Asset says, and the numbers that it points at.
//!
//! Every count and every offset in it is checked against the bytes there are
//! before memory is set aside for them.

use std::borrow::Cow;
use std::cell::{Cell, OnceCell};
use std::collections::{BTreeMap, BTreeSet};

use base64::Engine;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use gltf::accessor::{DataType, sparse::IndexType};
use gltf::json::validation::{Error as Flaw, Validate};
use gltf::json::{Path, Root};
use gltf::{Accessor, Document as Gltf, buffer::View};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::Value;
use serde_json::value::RawValue;
use studio_core::MediaError;

use super::pack::picture_type;
use super::splat::{self, Splatting};
use super::{container, damaged, meshopt, of_version, unsupported};

/// The most of one thing, such as nodes or materials, that is read.
const MAX_LISTED: u64 = 200_000;
/// The most values that its description has. Each takes far more memory once it
/// is read than it has letters.
const MAX_VALUES: usize = 4_000_000;
/// The most that the description of its meshes has if they are splats. They are
/// few, and every value of them is taken apart.
const MAX_SPLAT_VALUES: usize = 400_000;
/// The most memory that what is unpacked may take, in bytes.
const MAX_UNPACKED: u64 = 2 << 30;

/// What it may insist on. What only changes how a surface looks is accepted
/// too: whatever isn't drawn of that leaves the surface as it is without.
const READ: [&str; 7] = [
    splat::NAME,
    WEBP,
    "KHR_draco_mesh_compression",
    "EXT_meshopt_compression",
    "KHR_meshopt_compression",
    "KHR_mesh_quantization",
    "KHR_texture_transform",
];
const PASSED_OVER: [&str; 2] = ["KHR_materials_", "KHR_lights_punctual"];
const BASIS: &str = "KHR_texture_basisu";
const WEBP: &str = "EXT_texture_webp";

type Splattings = BTreeMap<(usize, usize), Splatting>;

/// A glTF Asset that is complete in itself.
pub(super) struct Document<'a> {
    /// Without its animations.
    pub(super) gltf: Gltf,
    /// Whether it has any.
    pub(super) animated: bool,
    /// What the parts of its meshes that are splats say of that, by the mesh and
    /// the part.
    pub(super) splattings: Splattings,
    /// `None` for one without bytes of its own, as meshopt's have that only say
    /// how much is unpacked from elsewhere.
    buffers: Vec<Option<Cow<'a, [u8]>>>,
    /// Each buffer view that meshopt packed, once it is needed.
    unpacked: Vec<OnceCell<Vec<u8>>>,
    /// How many more bytes may be unpacked.
    left: Cell<u64>,
}

/// As much of the JSON as shows how large and what it is, without the memory
/// that the whole of it takes: a list of what is ignored takes none.
#[derive(Deserialize)]
pub(super) struct Outline {
    #[serde(default)]
    asset: OutlineAsset,
    #[serde(default, rename = "extensionsRequired")]
    required: Vec<String>,
    #[serde(default)]
    textures: Vec<OutlineTexture>,
    #[serde(default)]
    meshes: Vec<OutlineMesh>,
    #[serde(default)]
    nodes: Vec<IgnoredAny>,
    #[serde(default)]
    accessors: Vec<IgnoredAny>,
    #[serde(default, rename = "bufferViews")]
    views: Vec<IgnoredAny>,
    #[serde(default)]
    buffers: Vec<IgnoredAny>,
    #[serde(default)]
    materials: Vec<IgnoredAny>,
    #[serde(default)]
    images: Vec<IgnoredAny>,
    #[serde(default)]
    animations: Vec<IgnoredAny>,
    #[serde(default)]
    skins: Vec<IgnoredAny>,
    #[serde(default)]
    scenes: Vec<IgnoredAny>,
}

#[derive(Default, Deserialize)]
struct OutlineAsset {
    version: Option<String>,
}

#[derive(Deserialize)]
struct OutlineTexture {
    source: Option<IgnoredAny>,
    /// The pictures of other kinds that it has.
    #[serde(default)]
    extensions: BTreeMap<String, IgnoredAny>,
}

/// What the extensions of a texture say of its pictures.
#[derive(Deserialize)]
struct OtherPictures {
    #[serde(rename = "EXT_texture_webp")]
    webp: Option<OtherPicture>,
}

#[derive(Deserialize)]
struct OtherPicture {
    source: Option<Box<RawValue>>,
}

#[derive(Deserialize)]
struct OutlineMesh {
    #[serde(default)]
    primitives: Vec<OutlinePart>,
}

#[derive(Deserialize)]
struct OutlinePart {
    #[serde(default)]
    extensions: BTreeMap<String, IgnoredAny>,
}

impl OutlineTexture {
    /// Whether it has no picture but those that extensions name.
    fn is_bare(&self) -> bool {
        self.source.is_none() && !self.extensions.is_empty()
    }
}

impl Outline {
    /// `None` if `json` describes no glTF.
    pub(super) fn of(json: &[u8]) -> Result<Option<Outline>, MediaError> {
        // Every glTF says so under this name.
        if !json.windows(7).any(|part| part == b"\"asset\"") {
            return Ok(None);
        }
        if values(json) > MAX_VALUES {
            return Err(unsupported(format!(
                "its description has more than {} million values, which is the most that is read",
                MAX_VALUES / 1_000_000
            )));
        }
        let outline: Outline = serde_json::from_slice(json).map_err(unparsed)?;
        Ok(outline.asset.version.is_some().then_some(outline))
    }

    /// Whether a part of a mesh is a splat.
    fn has_splats(&self) -> bool {
        let mut parts = self.meshes.iter().flat_map(|mesh| &mesh.primitives);
        parts.any(|part| part.extensions.contains_key(splat::NAME))
    }

    /// Whether a texture has a WebP and no other picture that is read.
    fn has_webp_alone(&self) -> bool {
        self.textures.iter().any(OutlineTexture::is_bare)
    }

    /// Refuses what isn't read, and what is too much.
    pub(super) fn check(&self) -> Result<(), MediaError> {
        let version = self.asset.version.as_deref().unwrap_or_default();
        if !version.starts_with("2.") {
            return Err(of_version(version));
        }
        let is_read = |name: &&String| {
            READ.contains(&name.as_str()) || PASSED_OVER.iter().any(|known| name.starts_with(known))
        };
        // Basis and its like need a transcoder.
        let is_foreign =
            |texture: &OutlineTexture| texture.is_bare() && !texture.extensions.contains_key(WEBP);
        let basis = self.required.iter().any(|name| name == BASIS);
        if basis || self.textures.iter().any(is_foreign) {
            return Err(unsupported("its textures have to be PNG, JPEG or WebP"));
        }
        if let Some(name) = self.required.iter().find(|name| !is_read(name)) {
            return Err(unsupported(format!(
                "it can't be read without {name}, which isn't supported"
            )));
        }
        let parts = self
            .meshes
            .iter()
            .map(|mesh| mesh.primitives.len() as u64)
            .sum();
        let lists = [
            (self.meshes.len() as u64, "meshes"),
            (parts, "parts of meshes"),
            (self.textures.len() as u64, "textures"),
            (self.nodes.len() as u64, "nodes"),
            (self.accessors.len() as u64, "accessors"),
            (self.views.len() as u64, "buffer views"),
            (self.buffers.len() as u64, "buffers"),
            (self.materials.len() as u64, "materials"),
            (self.images.len() as u64, "images"),
            (self.animations.len() as u64, "animations"),
            (self.skins.len() as u64, "skins"),
            (self.scenes.len() as u64, "scenes"),
        ];
        match lists.into_iter().find(|(count, _)| *count > MAX_LISTED) {
            Some((count, what)) => Err(unsupported(format!(
                "it has {count} {what}, and at most {MAX_LISTED} are read"
            ))),
            None => Ok(()),
        }
    }
}

/// How many values `json` has, or a few more.
fn values(json: &[u8]) -> usize {
    let (mut count, mut quoted, mut escaped) = (0, false, false);
    for byte in json {
        match byte {
            _ if escaped => escaped = false,
            b'\\' => escaped = quoted,
            b'"' => quoted = !quoted,
            b',' | b'{' | b'[' if !quoted => count += 1,
            _ => {}
        }
    }
    count
}

pub(super) fn unparsed(why: serde_json::Error) -> MediaError {
    damaged(format!("its description can't be read: {why}"))
}

/// `json` as the crate that reads it knows all of it: without its animations, as
/// an extension may animate what nothing here knows of; without what makes splats
/// of the parts of its meshes, which is returned beside it; and with a WebP that is
/// a texture's only picture where any other picture would be.
fn readable(json: &[u8], outline: &Outline) -> Result<(Vec<u8>, Splattings), MediaError> {
    let mut fields: BTreeMap<String, &RawValue> = serde_json::from_slice(json).map_err(unparsed)?;
    let mut splattings = BTreeMap::new();
    fields.remove("animations");
    let meshes;
    if outline.has_splats()
        && let Some(raw) = fields.get("meshes")
    {
        if values(raw.get().as_bytes()) > MAX_SPLAT_VALUES {
            return Err(unsupported("its splats are in more parts than are read"));
        }
        let mut read: Vec<Value> = serde_json::from_str(raw.get()).map_err(unparsed)?;
        for (mesh, value) in read.iter_mut().enumerate() {
            let parts = value.get_mut("primitives").and_then(Value::as_array_mut);
            for (part, value) in parts.into_iter().flatten().enumerate() {
                if let Some(splatting) = Splatting::taken(value)? {
                    splattings.insert((mesh, part), splatting);
                }
            }
        }
        meshes = serde_json::value::to_raw_value(&read).map_err(unparsed)?;
        fields.insert("meshes".to_owned(), &meshes);
    }
    let textures;
    if outline.has_webp_alone()
        && let Some(raw) = fields.get("textures")
    {
        let mut read: Vec<BTreeMap<String, Box<RawValue>>> =
            serde_json::from_str(raw.get()).map_err(unparsed)?;
        for texture in &mut read {
            let Some(raw) = texture.get("extensions") else {
                continue;
            };
            let others: OtherPictures = serde_json::from_str(raw.get()).map_err(unparsed)?;
            if let Some(source) = others.webp.and_then(|webp| webp.source) {
                texture.entry("source".to_owned()).or_insert(source);
            }
        }
        textures = serde_json::value::to_raw_value(&read).map_err(unparsed)?;
        fields.insert("textures".to_owned(), &textures);
    }
    let json = serde_json::to_vec(&fields).map_err(unparsed)?;
    Ok((json, splattings))
}

impl<'a> Document<'a> {
    /// Opens `bytes`, a `.glb` or a `.gltf`.
    pub(super) fn open(bytes: &'a [u8]) -> Result<Document<'a>, MediaError> {
        let container = container::open(bytes)?;
        let outline = Outline::of(container.json)?
            .ok_or_else(|| damaged("its description is of no glTF, or is cut short"))?;
        outline.check()?;
        let animated = !outline.animations.is_empty();
        let (json, splattings) = match animated || outline.has_splats() || outline.has_webp_alone()
        {
            true => {
                let (json, splattings) = readable(container.json, &outline)?;
                (Cow::Owned(json), splattings)
            }
            false => (Cow::Borrowed(container.json), Splattings::new()),
        };
        let mut root: Root = serde_json::from_slice(&json).map_err(unparsed)?;
        // Checked above, against what is read here and not by the crate.
        root.extensions_required.clear();
        if let Some((at, flaw)) = first_flaw(&root) {
            return Err(damaged(format!("{at} is wrong: {flaw}")));
        }
        let gltf = Gltf::from_json_without_validation(root);
        let buffers = gltf.as_json().buffers.iter().enumerate();
        let buffers = buffers.map(|(index, buffer)| {
            let bytes = match &buffer.uri {
                Some(uri) => Some(Cow::Owned(embedded(uri)?)),
                None if index == 0 => container.bin.map(Cow::Borrowed),
                None => None,
            };
            if bytes
                .as_ref()
                .is_some_and(|b: &Cow<'_, [u8]>| (b.len() as u64) < buffer.byte_length.0)
            {
                return Err(damaged(format!("buffer {index} is cut short")));
            }
            Ok(bytes)
        });
        let buffers = buffers.collect::<Result<_, _>>()?;
        let unpacked = gltf.views().map(|_| OnceCell::new()).collect();
        let left = Cell::new(MAX_UNPACKED);
        Ok(Document {
            gltf,
            animated,
            splattings,
            buffers,
            unpacked,
            left,
        })
    }

    /// Checks that every picture that its textures show is of a kind that is
    /// read. It may have others beside them, for programs that read those.
    pub(super) fn check_pictures(&self) -> Result<(), MediaError> {
        let root = self.gltf.as_json();
        let textures = root.textures.iter().map(|texture| texture.source.value());
        let shown: BTreeSet<usize> = textures.collect();
        // A texture that lost its picture points past all of them.
        for index in shown.range(..root.images.len()).copied() {
            if picture_type(&self.picture(index)?).is_none() {
                return Err(unsupported(format!(
                    "picture {index} is neither PNG, JPEG nor WebP"
                )));
            }
        }
        Ok(())
    }

    /// The file that picture `index` is.
    pub(super) fn picture(&self, index: usize) -> Result<Cow<'_, [u8]>, MediaError> {
        let image = &self.gltf.as_json().images[index];
        let view = image.buffer_view.as_ref();
        let view = view.and_then(|view| self.gltf.views().nth(view.value()));
        match (view, &image.uri) {
            (Some(view), _) => Ok(Cow::Borrowed(self.view(&view)?.0)),
            (None, Some(uri)) => embedded(uri).map(Cow::Owned),
            (None, None) => Err(damaged(format!("picture {index} is nowhere"))),
        }
    }

    /// Takes `bytes` more off what may be unpacked, before they are.
    pub(super) fn spend(&self, bytes: u64) -> Result<(), MediaError> {
        let left = self.left.get().checked_sub(bytes).ok_or_else(|| {
            unsupported(format!(
                "unpacked it takes more than {} GB of memory",
                MAX_UNPACKED >> 30
            ))
        })?;
        self.left.set(left);
        Ok(())
    }

    /// How much may still be unpacked, in bytes.
    pub(super) fn left(&self) -> u64 {
        self.left.get()
    }

    /// `length` bytes of a buffer from `offset` on.
    pub(super) fn bytes(
        &self,
        buffer: usize,
        offset: u64,
        length: u64,
    ) -> Result<&[u8], MediaError> {
        let bytes = self.buffers.get(buffer).and_then(Option::as_deref);
        let bytes = bytes.ok_or_else(|| damaged(format!("buffer {buffer} has no bytes")))?;
        let end = offset.checked_add(length);
        let range =
            end.and_then(|end| Some(usize::try_from(offset).ok()?..usize::try_from(end).ok()?));
        range.and_then(|range| bytes.get(range)).ok_or_else(|| {
            damaged(format!(
                "it points at {length} bytes from byte {offset} of buffer {buffer}, which has {}",
                bytes.len()
            ))
        })
    }

    /// The bytes of `view`, unpacked, and how far its elements are apart if it
    /// says so.
    pub(super) fn view(&self, view: &View<'_>) -> Result<(&[u8], Option<usize>), MediaError> {
        let Some(packed) = meshopt::packed(view)? else {
            let bytes = self.bytes(
                view.buffer().index(),
                view.offset() as u64,
                view.length() as u64,
            )?;
            return Ok((bytes, view.stride()));
        };
        let unpacked = &self.unpacked[view.index()];
        if unpacked.get().is_none() {
            self.spend(packed.unpacked_length())?;
            let bytes = self.bytes(packed.buffer, packed.offset, packed.length)?;
            // Nobody else has filled it: this is the only thread that reads it.
            let _ = unpacked.set(packed.unpack(bytes)?);
        }
        let bytes = unpacked.get().map(Vec::as_slice).unwrap_or_default();
        Ok((bytes, Some(packed.stride)))
    }

    /// The elements of `accessor`, each of from `least` to `N` numbers and the
    /// rest `fill`. Whole numbers are as they are, or shares of their range if
    /// it says so.
    pub(super) fn vectors<const N: usize>(
        &self,
        accessor: &Accessor<'_>,
        least: usize,
        fill: f32,
    ) -> Result<Vec<[f32; N]>, MediaError> {
        let at = accessor.index();
        let width = accessor.dimensions().multiplicity();
        if !(least..=N).contains(&width) {
            return Err(damaged(format!(
                "accessor {at} has {width} numbers to each element, not {N}"
            )));
        }
        let (kind, normalized) = (accessor.data_type(), accessor.normalized());
        let (count, size) = (accessor.count(), accessor.size());
        self.spend((count as u64).saturating_mul(size_of::<[f32; N]>() as u64))?;
        let read = |element: &[u8]| numbers(element, kind, normalized, fill);
        let mut vectors = match accessor.view() {
            Some(view) => {
                let (bytes, stride) = self.view(&view)?;
                let elements = Elements::new(bytes, accessor.offset(), stride, size, count);
                let elements = elements.ok_or_else(|| too_few(at, count))?;
                elements.iter().map(read).collect()
            }
            // What no bytes are given for is zero.
            None => vec![read(&[0; 64][..size]); count],
        };
        let Some(sparse) = accessor.sparse() else {
            return Ok(vectors);
        };
        let (indices, values) = (sparse.indices(), sparse.values());
        let width = match indices.index_type() {
            IndexType::U8 => 1,
            IndexType::U16 => 2,
            IndexType::U32 => 4,
        };
        let (bytes, _) = self.view(&indices.view())?;
        let places = Elements::new(bytes, indices.offset(), None, width, sparse.count());
        let (bytes, _) = self.view(&values.view())?;
        let values = Elements::new(bytes, values.offset(), None, size, sparse.count());
        let (Some(places), Some(values)) = (places, values) else {
            return Err(too_few(at, sparse.count()));
        };
        for (place, value) in places.iter().zip(values.iter()) {
            let place = whole(place) as usize;
            let vector = vectors.get_mut(place).ok_or_else(|| {
                damaged(format!("accessor {at} changes element {place} of {count}"))
            })?;
            *vector = read(value);
        }
        Ok(vectors)
    }

    /// The whole numbers in `accessor`, each the index of a vertex.
    pub(super) fn indices(&self, accessor: &Accessor<'_>) -> Result<Vec<u32>, MediaError> {
        let (at, count) = (accessor.index(), accessor.count());
        let is_whole = matches!(
            accessor.data_type(),
            DataType::U8 | DataType::U16 | DataType::U32
        );
        if !is_whole || accessor.dimensions().multiplicity() != 1 || accessor.sparse().is_some() {
            return Err(damaged(format!("accessor {at} holds no indices")));
        }
        let view = accessor.view().ok_or_else(|| too_few(at, count))?;
        let (bytes, stride) = self.view(&view)?;
        let elements = Elements::new(bytes, accessor.offset(), stride, accessor.size(), count);
        let elements = elements.ok_or_else(|| too_few(at, count))?;
        self.spend(count as u64 * 4)?;
        Ok(elements.iter().map(whole).collect())
    }
}

/// Elements of `size` bytes, `stride` apart, that are all there.
struct Elements<'a> {
    bytes: &'a [u8],
    stride: usize,
    size: usize,
    count: usize,
}

impl<'a> Elements<'a> {
    /// `None` if `bytes` hold fewer than `count`.
    fn new(
        bytes: &'a [u8],
        offset: usize,
        stride: Option<usize>,
        size: usize,
        count: usize,
    ) -> Option<Elements<'a>> {
        let stride = stride.filter(|stride| *stride > 0).unwrap_or(size);
        let bytes = bytes.get(offset..)?;
        let needed = match count.checked_sub(1) {
            Some(gaps) => gaps.checked_mul(stride)?.checked_add(size)?,
            None => 0,
        };
        (stride >= size && needed <= bytes.len()).then_some(Elements {
            bytes,
            stride,
            size,
            count,
        })
    }

    fn iter(&self) -> impl ExactSizeIterator<Item = &'a [u8]> {
        let (bytes, stride, size) = (self.bytes, self.stride, self.size);
        (0..self.count).map(move |index| &bytes[index * stride..index * stride + size])
    }
}

/// The number in `bytes`, which hold a whole one of their length.
fn whole(bytes: &[u8]) -> u32 {
    match *bytes {
        [a] => a.into(),
        [a, b] => u16::from_le_bytes([a, b]).into(),
        [a, b, c, d] => u32::from_le_bytes([a, b, c, d]),
        _ => 0,
    }
}

/// The numbers of `kind` in `element`, and `fill` for those it doesn't have.
/// `normalized` makes a whole one the share of the largest there is.
pub(super) fn numbers<const N: usize>(
    element: &[u8],
    kind: DataType,
    normalized: bool,
    fill: f32,
) -> [f32; N] {
    let mut numbers = [fill; N];
    for (number, bytes) in numbers.iter_mut().zip(element.chunks_exact(kind.size())) {
        *number = component(bytes, kind, normalized);
    }
    numbers
}

/// The number in `bytes`, which are as many as one of `kind` has.
fn component(bytes: &[u8], kind: DataType, normalized: bool) -> f32 {
    let (value, most) = match kind {
        DataType::F32 => return f32::from_bits(whole(bytes)),
        DataType::U32 => (whole(bytes) as f32, u32::MAX as f32),
        DataType::U8 => (whole(bytes) as f32, 255.0),
        DataType::U16 => (whole(bytes) as f32, 65_535.0),
        DataType::I8 => (f32::from(whole(bytes) as u8 as i8), 127.0),
        DataType::I16 => (f32::from(whole(bytes) as u16 as i16), 32_767.0),
    };
    match normalized {
        true => (value / most).max(-1.0),
        false => value,
    }
}

fn too_few(accessor: usize, count: usize) -> MediaError {
    damaged(format!(
        "accessor {accessor} says that it has {count} elements, and there are fewer"
    ))
}

/// The bytes in `uri`, which has to hold them itself.
fn embedded(uri: &str) -> Result<Vec<u8>, MediaError> {
    let Some(data) = uri.strip_prefix("data:") else {
        return Err(unsupported(format!(
            "it needs {}, which isn't in it",
            shortened(uri)
        )));
    };
    let base64 = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    let (kind, data) = data.split_once(',').unwrap_or_default();
    let bytes = match kind.ends_with(";base64") {
        true => base64.decode(data).ok(),
        false => None,
    };
    bytes.ok_or_else(|| damaged("the bytes embedded in its description can't be read"))
}

/// As much of `name` as fits a message.
pub(super) fn shortened(name: &str) -> String {
    let mut short: String = name.chars().take(100).collect();
    if short.len() < name.len() {
        short.push('…');
    }
    short
}

/// What is wrong in `root` that reading it would trip over. What is only
/// missing is for whoever needs it to miss.
fn first_flaw(root: &Root) -> Option<(String, &'static str)> {
    let mut first = None;
    root.validate(root, Path::new, &mut |at, flaw| {
        let why = match flaw {
            Flaw::Missing => return,
            Flaw::IndexOutOfBounds => "it points at what isn't there",
            Flaw::Invalid => "it isn't one of the values it can have",
            Flaw::Oversize => "it is too large",
            Flaw::Unsupported => "it isn't supported",
        };
        first.get_or_insert_with(|| (at().to_string(), why));
    });
    first
}

/// The whole number that `extension` has under `name`.
pub(super) fn number(extension: &Value, name: &str) -> Option<u64> {
    extension.get(name)?.as_u64()
}
