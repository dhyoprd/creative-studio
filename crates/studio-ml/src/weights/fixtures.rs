//! Made-up weights for tests, with the manifests that pin them. Only a build
//! with the `test-provider` feature has them, and the id of each of their
//! Endpoints begins with `test/`, by which CI's release gate looks for them.
//! No Model can be made of [`OPEN`] and [`RESTRICTED`]: they are sound files
//! that hold nothing. [`DEPTH`], [`Z_IMAGES`], [`FACE`], [`POSE`] and
//! [`SPEECH`] run, on noise.

pub(crate) mod depth;
mod face;
mod onnx;
mod pose;
mod speech;
pub(crate) mod z_image;

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use studio_core::{
    EndpointId, Licence, ModelId, OutputRights, WeightFile, WeightFormat, WeightHash,
    WeightManifest,
};

use crate::local::speech_format;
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

/// Two small Models that stand in for those of DWPose, which the local
/// Provider serves.
pub const POSE: &str = "test/dwpose-noise";

/// Small networks that stand in for those of Chatterbox Turbo, which the local
/// Provider serves.
pub const SPEECH: &str = "test/chatterbox-noise";
/// Three other networks, and two of those, that stand in for Chatterbox
/// Multilingual's.
pub const MULTILINGUAL: &str = "test/chatterbox-multilingual-noise";
/// How many tokens of speech [`SPEECH`] says each token of a text with. Each is
/// a twenty-fifth of a second.
pub use speech::EACH as SPEECH_TOKENS;

/// Z-Image-Turbo with few and random numbers, which the local Provider
/// serves on a CPU.
pub const Z_IMAGE: &str = "test/z-image-noise";
/// The same Model with its numbers quantized to about 8 bits.
pub const Z_IMAGE_Q8: &str = "test/z-image-noise-q8";
/// The same with about 4 bits for some of them.
pub const Z_IMAGE_Q4: &str = "test/z-image-noise-q4";
/// The builds of that Model, the largest first.
pub const Z_IMAGES: [&str; 3] = [Z_IMAGE, Z_IMAGE_Q8, Z_IMAGE_Q4];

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
        note: None,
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
        note: None,
    }
}

/// The manifest of [`POSE`]: the detector, then the pose Model.
pub fn pose_manifest() -> WeightManifest {
    let file = |name, sha256| {
        let rights = OutputRights::Commercial;
        file(name, WeightFormat::Onnx, sha256, &open_licence(), rights)
    };
    WeightManifest {
        endpoint: EndpointId(POSE.to_owned()),
        model: ModelId("test-dwpose".to_owned()),
        files: vec![
            file(
                "people.onnx",
                "fece3c0b415a7f236591ac81de8af65b89610fdea7cd23c1b76b992728cafa38",
            ),
            file(
                "pose.onnx",
                "5f469509af5be7d4dd6fbd028c693c05f9630155feb608d953194ac47c14e36f",
            ),
        ],
        note: None,
    }
}

/// The manifest of [`SPEECH`]: how it reads, and then each network with the file
/// of its tensors.
pub fn speech_manifest() -> WeightManifest {
    let file = |name: &str, sha256| {
        let rights = OutputRights::Commercial;
        file(name, speech_format(name), sha256, &open_licence(), rights)
    };
    let files = [
        (
            "tokenizer.json",
            "a294c1e7a4684852edf86783c8a9ea472328be5f53ba5465ed62e259a05684e8",
        ),
        (
            "speech_encoder.onnx",
            "3fd626140dde1f7cdda47f36943544895989b1f913013ad8f63fb83889fe6ffb",
        ),
        (
            "speech_encoder.onnx_data",
            "674985c284e5175a37483bbd88ef12de934b20f227deaa5a9c0edf5039640497",
        ),
        (
            "embed_tokens.onnx",
            "505ee3a3b7caf755f6487b4e08051b637597858f61c10d4cf63da9ac8e0ab427",
        ),
        (
            "embed_tokens.onnx_data",
            "a1818d41d57c51bd2e75addd506d70f7ce29ea381549017139847bf7bc59ff01",
        ),
        (
            "language_model.onnx",
            "718c5889d20f5673ce8874c5522f7c6e78d46904436af0d7340409723983f880",
        ),
        (
            "language_model.onnx_data",
            "4d34127d1d095f0101a78ea8d853a1a94775ac670d06b14f1f561ca75ab4ed87",
        ),
        (
            "conditional_decoder.onnx",
            "9de375fb8e55ff599c09305698b1c1c8aa37f1f197dd7b4d355d8312fad34d52",
        ),
        (
            "conditional_decoder.onnx_data",
            "a48515f7515fbf58ce83c6affbd99904ba89214020ca4ce36e3c8509b4d6de31",
        ),
    ];
    WeightManifest {
        endpoint: EndpointId(SPEECH.to_owned()),
        model: ModelId("test-chatterbox".to_owned()),
        files: files.map(|(name, sha256)| file(name, sha256)).into(),
        note: Some("What it says is noise.".to_owned()),
    }
}

/// The manifest of [`MULTILINGUAL`]. It reads and hears with the files of
/// [`SPEECH`].
pub fn multilingual_manifest() -> WeightManifest {
    let file = |name: &str, sha256| {
        let rights = OutputRights::Commercial;
        file(name, speech_format(name), sha256, &open_licence(), rights)
    };
    let of_speech = speech_manifest().files.into_iter();
    let shared = of_speech.filter(|file| {
        file.name.starts_with("tokenizer") || file.name.starts_with("speech_encoder")
    });
    let own = [
        (
            "embed_tokens_multilingual.onnx",
            "061095dd222e70c7eed972beb9cf2bcdc8ff14790efe4d8ab61fd8a3cbbb3611",
        ),
        (
            "embed_tokens_multilingual.onnx_data",
            "0ae646c7e61484e93d7e7041f546aaad43d4eacddb63472542c16d6c507fb862",
        ),
        (
            "language_model_multilingual.onnx",
            "afefa1983218fd30bc62422b0222993ac99673c3cbfcddabf1f83403f688c8e3",
        ),
        (
            "language_model_multilingual.onnx_data",
            "6f4d10728d3442534272feea66d73e9f1c87a8d3118030ca4d0a2692f2eca3bb",
        ),
        (
            "conditional_decoder_multilingual.onnx",
            "aeca1c2a70f6679581807c3bec58bd9b3c1cc48a66303e41b3381b89a1e98ad1",
        ),
        (
            "conditional_decoder_multilingual.onnx_data",
            "a48515f7515fbf58ce83c6affbd99904ba89214020ca4ce36e3c8509b4d6de31",
        ),
    ];
    WeightManifest {
        endpoint: EndpointId(MULTILINGUAL.to_owned()),
        model: ModelId("test-chatterbox-multilingual".to_owned()),
        files: shared
            .chain(own.map(|(name, sha256)| file(name, sha256)))
            .collect(),
        note: None,
    }
}

/// The manifests of [`Z_IMAGES`], each with a file for each part of the
/// Model. Two of the parts are the same in all.
pub fn z_image_manifests() -> [WeightManifest; 3] {
    let file = |name, format, sha256| {
        let rights = OutputRights::Commercial;
        file(name, format, sha256, &open_licence(), rights)
    };
    let build = |endpoint: &str, text_encoder, transformer| WeightManifest {
        endpoint: EndpointId(endpoint.to_owned()),
        model: ModelId("test-z-image".to_owned()),
        files: vec![
            file(
                "tokenizer.json",
                WeightFormat::Tokenizer,
                "a294c1e7a4684852edf86783c8a9ea472328be5f53ba5465ed62e259a05684e8",
            ),
            text_encoder,
            transformer,
            file(
                "vae.safetensors",
                WeightFormat::Safetensors,
                "67ed92dc3fd26eba0f1d61804185c5f1b052c2c0df2f839e87c5d7736517f25d",
            ),
        ],
        note: None,
    };
    let [plain, gguf] = [WeightFormat::Safetensors, WeightFormat::Gguf];
    [
        build(
            Z_IMAGE,
            file(
                "text_encoder.safetensors",
                plain,
                "01b8e33514813c670c1771df22e3eec0368684ba1a33fe359fde6c12c563588d",
            ),
            file(
                "transformer.safetensors",
                plain,
                "b8483c48c4486c4d87bf1388490dc843d8c8f1b82d243ba430ea7e325365880e",
            ),
        ),
        build(
            Z_IMAGE_Q8,
            file(
                "text_encoder-q8.gguf",
                gguf,
                "349c181ac2bd4a70122bc7562197cc5fa6173235b3bd935a5be5dc4f408087d8",
            ),
            file(
                "transformer-q8.gguf",
                gguf,
                "170fff6c3c680763f628d3f2ee85e29fc37fc9c126fde16ff73d623727e00bbf",
            ),
        ),
        build(
            Z_IMAGE_Q4,
            file(
                "text_encoder-q4.gguf",
                gguf,
                "7190526993bb887027ffcda0387cda949d1ea50cf8f7493edfa633d74743ec66",
            ),
            file(
                "transformer-q4.gguf",
                gguf,
                "4a73d364d9b4317c86da5f8c569368e1ff391cbc50636e3dd5adad73492b3633",
            ),
        ),
    ]
}

/// The manifests of [`OPEN`], [`RESTRICTED`], [`DEPTH`], [`Z_IMAGES`], [`FACE`],
/// [`POSE`] and [`SPEECH`].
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
    let mut all = vec![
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
            note: None,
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
            note: None,
        },
        depth_manifest(),
        face_manifest(),
        pose_manifest(),
        speech_manifest(),
        multilingual_manifest(),
    ];
    all.extend(z_image_manifests());
    all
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

/// The bytes of the fixture file `name`. They are made once: a manifest asks
/// for them each time, for their number, and some take a while to make.
pub fn bytes(name: &str) -> Vec<u8> {
    static MADE: Mutex<BTreeMap<String, Vec<u8>>> = Mutex::new(BTreeMap::new());
    let mut made = MADE.lock().unwrap_or_else(PoisonError::into_inner);
    let bytes = made.entry(name.to_owned()).or_insert_with(|| make(name));
    bytes.clone()
}

fn make(name: &str) -> Vec<u8> {
    match name {
        "noise.safetensors" => safetensors(300_000),
        "identity.onnx" => onnx(),
        "empty.gguf" => gguf(),
        "depth.safetensors" => depth::file(&depth::SHAPE),
        "face.onnx" => face::file(),
        "people.onnx" => pose::detector(),
        "pose.onnx" => pose::pose(),
        "tokenizer.json" => z_image::tokenizer(),
        "text_encoder.safetensors" => z_image::text_encoder(&z_image::shape()),
        "transformer.safetensors" => z_image::transformer(&z_image::shape()),
        "text_encoder-q8.gguf" => z_image::TEXT_ENCODER_Q8.to_vec(),
        "transformer-q8.gguf" => z_image::TRANSFORMER_Q8.to_vec(),
        "text_encoder-q4.gguf" => z_image::TEXT_ENCODER_Q4.to_vec(),
        "transformer-q4.gguf" => z_image::TRANSFORMER_Q4.to_vec(),
        "vae.safetensors" => z_image::vae(&z_image::shape()),
        name if name.ends_with(".onnx_data") => speech::tensors(name.trim_end_matches("_data")),
        name if name.ends_with(".onnx") => speech::graph(name),
        _ => panic!("no fixture weights are called {name}"),
    }
}

/// The noise that the seed 7 makes a picture of 112 × 80 of with [`Z_IMAGE`],
/// as a safetensors file: other implementations make other noise of a seed.
pub fn latent_noise() -> Vec<u8> {
    latent_noise_of(7, (4, 10, 14))
}

/// The same for any `seed`, and a latent picture of channels × height × width.
pub fn latent_noise_of(seed: u64, size: (usize, usize, usize)) -> Vec<u8> {
    let noise = crate::local::noise(seed, size).expect("noise");
    let numbers = noise.flatten_all().and_then(|noise| noise.to_vec1::<f32>());
    let mut numbers = numbers.expect("numbers").into_iter();
    let tensor = [("noise".to_owned(), noise.dims().to_vec())];
    let next = |_: &str, _: &[usize], _: &mut Noise| numbers.next().expect("one each");
    network(&tensor, &mut Noise(0), next, false)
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

/// The safetensors file of a network with `tensors`, always the same: `number`
/// makes each number of `noise`. If they are `short` they are in bf16, which is
/// the upper half of 32 bits.
fn network(
    tensors: &[(String, Vec<usize>)],
    noise: &mut Noise,
    mut number: impl FnMut(&str, &[usize], &mut Noise) -> f32,
    short: bool,
) -> Vec<u8> {
    let (mut entries, mut numbers) = (Vec::new(), Vec::new());
    let dtype = if short { "BF16" } else { "F32" };
    for (name, sizes) in tensors {
        let from = numbers.len();
        for _ in 0..sizes.iter().product() {
            let bytes = number(name, sizes, noise).to_le_bytes();
            numbers.extend_from_slice(if short { &bytes[2..] } else { &bytes });
        }
        let to = numbers.len();
        entries.push(format!(
            r#""{name}":{{"dtype":"{dtype}","shape":{sizes:?},"data_offsets":[{from},{to}]}}"#
        ));
    }
    let mut header = format!("{{{}}}", entries.join(","));
    // The numbers begin at a multiple of 8, as the format wants them to.
    while !header.len().is_multiple_of(8) {
        header.push(' ');
    }
    let mut file = (header.len() as u64).to_le_bytes().to_vec();
    file.extend_from_slice(header.as_bytes());
    file.extend_from_slice(&numbers);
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
    // Builds of a Model share files.
    let files: BTreeMap<_, _> = files.map(|file| (file.source, bytes(&file.name))).collect();
    serving(files)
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
