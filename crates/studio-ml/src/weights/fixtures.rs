//! Made-up weights for tests, with the manifests that pin them. Only a build
//! with the `test-provider` feature has them, and the id of each of their
//! Endpoints begins with `test/`, by which CI's release gate looks for them.
//! No Model can be made of [`OPEN`] and [`RESTRICTED`]: they are sound files
//! that hold nothing. [`DEPTH`] and [`FACE`] run, on noise.

pub(crate) mod depth;
mod face;

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use studio_core::{
    EndpointId, Licence, ModelId, OutputRights, WeightFile, WeightFormat, WeightHash,
    WeightManifest,
};

use crate::loopback::{Asked, Body, Exchange, Recording, Reply, Source};

/// One permissively licensed safetensors file.
pub const OPEN: &str = "test/open-weights";
/// An ONNX and a GGUF file under a licence that must be accepted.
pub const RESTRICTED: &str = "test/restricted-weights";

/// Depth Anything V2 with few and random numbers, which the local Provider
/// serves.
pub const DEPTH: &str = "test/depth-anything-v2-noise";

/// A small Model that stands in for SFace, which the local Provider serves.
pub const FACE: &str = "test/sface-noise";

fn open_licence() -> Licence {
    Licence {
        id: "Apache-2.0".to_owned(),
        name: "Apache License 2.0".to_owned(),
        url: "https://www.apache.org/licenses/LICENSE-2.0".to_owned(),
        permissive: true,
    }
}

/// The manifest of [`DEPTH`].
pub fn depth_manifest() -> WeightManifest {
    WeightManifest {
        endpoint: EndpointId(DEPTH.to_owned()),
        model: ModelId("test-depth-anything-v2".to_owned()),
        files: vec![file(
            "depth.safetensors",
            WeightFormat::Safetensors,
            "3fba5fdedde4025d43dd2878a32555b6c64f4624e00f615ed446eef6af0079fa",
            &open_licence(),
            OutputRights::Commercial,
        )],
    }
}

/// The manifest of [`FACE`].
pub fn face_manifest() -> WeightManifest {
    WeightManifest {
        endpoint: EndpointId(FACE.to_owned()),
        model: ModelId("test-sface".to_owned()),
        files: vec![file(
            "face.onnx",
            WeightFormat::Onnx,
            "26dc9981aabb3d3b8faf525e6416dc17e265f55075745ee165f8bc56bb97779d",
            &open_licence(),
            OutputRights::Commercial,
        )],
    }
}

/// The manifests of [`OPEN`], [`RESTRICTED`], [`DEPTH`] and [`FACE`].
pub fn manifests() -> Vec<WeightManifest> {
    let open = open_licence();
    let restricted = Licence {
        id: "test-research-only".to_owned(),
        name: "Test Research-Only Licence".to_owned(),
        url: "https://weights.example/licence".to_owned(),
        permissive: false,
    };
    // The hashes were made once with `shasum -a 256` of the files' bytes, so
    // that they check both the bytes and the store's own hashing.
    vec![
        WeightManifest {
            endpoint: EndpointId(OPEN.to_owned()),
            model: ModelId("test-open-weights".to_owned()),
            files: vec![file(
                "noise.safetensors",
                WeightFormat::Safetensors,
                "22a4e56f5aabf9293a3900338d41255dc0ff9ac17a5bda88924aa2f9d00d52f0",
                &open,
                OutputRights::Commercial,
            )],
        },
        WeightManifest {
            endpoint: EndpointId(RESTRICTED.to_owned()),
            model: ModelId("test-restricted-weights".to_owned()),
            files: vec![
                file(
                    "identity.onnx",
                    WeightFormat::Onnx,
                    "123a2e05abaa4c3513f251c6267b7d4542071c804bcb0439e367e47997a00130",
                    &restricted,
                    OutputRights::NonCommercial,
                ),
                file(
                    "empty.gguf",
                    WeightFormat::Gguf,
                    "a4e5e156ddec27e286f75328784d7106b60a4eb1d246e950a001a3f944fbda99",
                    &restricted,
                    OutputRights::NonCommercial,
                ),
            ],
        },
        depth_manifest(),
        face_manifest(),
    ]
}

fn file(
    name: &str,
    format: WeightFormat,
    sha256: &str,
    licence: &Licence,
    output_rights: OutputRights,
) -> WeightFile {
    WeightFile {
        name: name.to_owned(),
        source: format!("https://weights.example/{name}"),
        size: bytes(name).len() as u64,
        sha256: WeightHash::from_hex(sha256).expect("a hash"),
        format,
        licence: licence.clone(),
        output_rights,
        converted_from: None,
    }
}

/// The bytes of the fixture file `name`.
pub fn bytes(name: &str) -> Vec<u8> {
    match name {
        "noise.safetensors" => safetensors(300_000),
        "identity.onnx" => onnx(),
        "empty.gguf" => gguf(),
        "depth.safetensors" => depth::file(&depth::SHAPE),
        "face.onnx" => face::file(),
        _ => panic!("no fixture weights are called {name}"),
    }
}

/// A safetensors file of one tensor, `size` bytes of noise long.
pub fn safetensors(size: usize) -> Vec<u8> {
    let header =
        format!(r#"{{"noise":{{"dtype":"U8","shape":[{size}],"data_offsets":[0,{size}]}}}}"#);
    let mut file = (header.len() as u64).to_le_bytes().to_vec();
    file.extend_from_slice(header.as_bytes());
    let mut noise = Noise(124);
    file.extend((0..size).map(|_| (noise.next() >> 56) as u8));
    file
}

/// Knuth's 64-bit linear congruential generator: the same everywhere.
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    /// A number from -1 to 1, exactly the same everywhere.
    fn number(&mut self) -> f32 {
        // As many bits as an `f32` holds.
        let steps = (self.next() >> 40) as f32;
        steps / (1 << 23) as f32 - 1.0
    }
}

/// A GGUF file with no tensors and no metadata.
pub fn gguf() -> Vec<u8> {
    [&b"GGUF"[..], &3_u32.to_le_bytes(), &[0; 16]].concat()
}

/// An ONNX model whose one Node hands its input on.
pub fn onnx() -> Vec<u8> {
    let node = [&b"\x0a\x01x\x12\x01y"[..], &b"\x22\x08Identity"[..]].concat();
    let graph = [
        &[0x0a, node.len() as u8][..],
        &node,
        &b"\x12\x08identity"[..],
        &b"\x5a\x0f\x0a\x01x\x12\x0a\x0a\x08\x08\x01\x12\x04\x0a\x02\x08\x01"[..],
        &b"\x62\x0f\x0a\x01y\x12\x0a\x0a\x08\x08\x01\x12\x04\x0a\x02\x08\x01"[..],
    ]
    .concat();
    let ir_version = [0x08, 8];
    let operator_set = b"\x42\x02\x10\x11";
    [
        &ir_version[..],
        &[0x3a, graph.len() as u8],
        &graph,
        operator_set,
    ]
    .concat()
}

/// The host of every fixture file, for the loopback server to stand in for.
/// It serves parts of them, as real ones do.
pub fn host() -> Recording {
    let files = manifests().into_iter().flat_map(|manifest| manifest.files);
    serving(files.map(|file| (file.source, bytes(&file.name))))
}

/// A host that serves each of `files`, by URL, and parts of them.
pub fn serving(files: impl IntoIterator<Item = (String, Vec<u8>)>) -> Recording {
    let exchange = |(url, bytes): (String, Vec<u8>)| Exchange {
        request: Asked {
            method: "GET".to_owned(),
            url,
            key_header: None,
            headers: BTreeMap::new(),
            body: None,
        },
        response: Reply {
            status: 200,
            headers: BTreeMap::from([
                ("accept-ranges".to_owned(), "bytes".to_owned()),
                ("etag".to_owned(), "\"fixture\"".to_owned()),
            ]),
            body: Some(Body::Bytes(BASE64.encode(bytes))),
        },
    };
    Recording {
        source: Source::Documentation {
            pages: vec!["https://www.rfc-editor.org/rfc/rfc9110#name-range-requests".to_owned()],
            read_on: "2026-12-23".to_owned(),
        },
        exchanges: files.into_iter().map(exchange).collect(),
    }
}
