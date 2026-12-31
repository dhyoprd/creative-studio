//! The local Endpoints: for each build of a Model's weights, what it can do,
//! the manifest that pins its files and the network they go into (ADR-0023).

use studio_core::{
    Aspect, Capability, ConvertedFrom, DeviceNeed, DeviceTier, EndpointDescriptor, EndpointId,
    Licence, Limits, MediaKind, ModelId, OriginalFile, OutputRights, PoseTrack, Resolution,
    SamePerson, Similarity, UsageTerms, WeightFile, WeightFormat, WeightHash, WeightManifest,
};

use super::depth_anything::Shape;
use super::picture::{Working, ZImage};
use super::{
    DEPTH_ANYTHING_V2_SMALL, DWPOSE, PROVIDER, SFACE, YUNET, Z_IMAGE_TURBO_BF16,
    Z_IMAGE_TURBO_Q4_K, Z_IMAGE_TURBO_Q8_0, z_image,
};
#[cfg(feature = "test-provider")]
use crate::weights::fixtures;

/// One build of a Model, which is one Endpoint.
pub(super) struct Build {
    pub endpoint: EndpointDescriptor,
    pub manifest: WeightManifest,
    pub network: Network,
}

/// The network a build's weights go into, with its sizes.
pub(super) enum Network {
    Depth(Shape),
    ZImage(Box<ZImage>),
    /// On ONNX Runtime. The file says its sizes itself.
    YuNet,
    SFace,
    DwPose,
}

/// Every build this Provider can serve. Those of the fixture weights are among
/// them only with the `test-provider` feature.
pub(super) fn builds() -> Vec<Build> {
    let builds = vec![
        depth(depth_anything_v2_small(), Shape::SMALL),
        z_image_turbo(z_image_turbo_bf16(), BF16),
        z_image_turbo(z_image_turbo_q8_0(), Q8_0),
        z_image_turbo(z_image_turbo_q4_k(), Q4_K),
        face_detection(yunet()),
        face_embedding(sface()),
        pose_estimation(dwpose_l()),
    ];
    #[cfg(feature = "test-provider")]
    let builds = {
        let mut all = builds;
        all.push(depth(fixtures::depth_manifest(), fixtures::depth::SHAPE));
        all.extend(fixtures::z_image_manifests().map(z_image_noise));
        all.push(face_embedding(fixtures::face_manifest()));
        all.push(pose_estimation(fixtures::pose_manifest()));
        all
    };
    builds
}

/// The manifests of the builds users get.
pub(crate) fn manifests() -> Vec<WeightManifest> {
    vec![
        depth_anything_v2_small(),
        z_image_turbo_bf16(),
        z_image_turbo_q8_0(),
        z_image_turbo_q4_k(),
        yunet(),
        sface(),
        dwpose_l(),
    ]
}

/// The publisher's own safetensors file, as it is at the commit the URL names.
/// The size and the SHA-256 are those Hugging Face lists for it, read on
/// 2026-12-23 from
/// <https://huggingface.co/api/models/depth-anything/Depth-Anything-V2-Small-hf?blobs=true>.
/// The licence is the one its model card gives.
fn depth_anything_v2_small() -> WeightManifest {
    let sha256 = "3152477ce0d8d6978d76b995120de97cb5b928701fd0f817769f59e249a16b70";
    WeightManifest {
        endpoint: EndpointId(DEPTH_ANYTHING_V2_SMALL.to_owned()),
        model: ModelId("depth-anything-v2-small".to_owned()),
        files: vec![WeightFile {
            name: "model.safetensors".to_owned(),
            source: "https://huggingface.co/depth-anything/Depth-Anything-V2-Small-hf/resolve/\
                     5426e4f0f36572d16453bbda7a8389317b1bef99/model.safetensors"
                .to_owned(),
            size: 99_173_660,
            sha256: WeightHash::from_hex(sha256).expect("a hash"),
            format: WeightFormat::Safetensors,
            licence: apache(),
            output_rights: OutputRights::Commercial,
            converted_from: None,
        }],
    }
}

/// OpenCV's own ONNX file, from its model zoo at the commit the URL names. The
/// size and the SHA-256 are those the zoo's Git LFS pointer gives, read on
/// 2026-12-24 from
/// <https://raw.githubusercontent.com/opencv/opencv_zoo/48b10fa505aeb51fbd127fc60a5c660040e823b7/models/face_detection_yunet/face_detection_yunet_2026may.onnx>.
/// The licence is the one its folder gives, in `LICENSE` and `README.md`. Its
/// copy on Hugging Face has only the older file, of a fixed input size.
fn yunet() -> WeightManifest {
    WeightManifest {
        endpoint: EndpointId(YUNET.to_owned()),
        model: ModelId("yunet".to_owned()),
        files: vec![WeightFile {
            name: "face_detection_yunet_2026may.onnx".to_owned(),
            source: "https://media.githubusercontent.com/media/opencv/opencv_zoo/\
                     48b10fa505aeb51fbd127fc60a5c660040e823b7/models/face_detection_yunet/\
                     face_detection_yunet_2026may.onnx"
                .to_owned(),
            size: 229_738,
            sha256: WeightHash::from_hex(
                "ebafce4e3c118d6554634be5c27ab333b4c047a9a8c3faf1d7cf93101c22f0f0",
            )
            .expect("a hash"),
            format: WeightFormat::Onnx,
            licence: Licence {
                id: "MIT".to_owned(),
                name: "MIT License".to_owned(),
                url: "https://github.com/opencv/opencv_zoo/blob/\
                      48b10fa505aeb51fbd127fc60a5c660040e823b7/models/face_detection_yunet/LICENSE"
                    .to_owned(),
                permissive: true,
            },
            output_rights: OutputRights::Commercial,
            converted_from: None,
        }],
    }
}

/// OpenCV's own ONNX file too, with the facts from the same places on the same
/// day:
/// <https://raw.githubusercontent.com/opencv/opencv_zoo/48b10fa505aeb51fbd127fc60a5c660040e823b7/models/face_recognition_sface/face_recognition_sface_2021dec.onnx>.
fn sface() -> WeightManifest {
    WeightManifest {
        endpoint: EndpointId(SFACE.to_owned()),
        model: ModelId("sface".to_owned()),
        files: vec![WeightFile {
            name: "face_recognition_sface_2021dec.onnx".to_owned(),
            source: "https://media.githubusercontent.com/media/opencv/opencv_zoo/\
                     48b10fa505aeb51fbd127fc60a5c660040e823b7/models/face_recognition_sface/\
                     face_recognition_sface_2021dec.onnx"
                .to_owned(),
            size: 38_696_353,
            sha256: WeightHash::from_hex(
                "0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79",
            )
            .expect("a hash"),
            format: WeightFormat::Onnx,
            licence: apache(),
            output_rights: OutputRights::Commercial,
            converted_from: None,
        }],
    }
}

/// The files DWPose's own code names, for the people and for their poses, as
/// they are at the commit the URLs name in the repository its README links.
/// Their sizes and SHA-256 are those Hugging Face lists for them, read on
/// 2026-12-24 from <https://huggingface.co/api/models/yzd-v/DWPose?blobs=true>.
///
/// The licence is the one that repository gives for all of them, and
/// <https://github.com/IDEA-Research/DWPose> for its code. The detector is
/// YOLOX-L, which Megvii publishes under the same one:
/// <https://github.com/Megvii-BaseDetection/YOLOX/blob/main/LICENSE>. The file
/// is the same as `yolox_l.onnx` in Megvii's release 0.1.1rc0.
///
/// The pose Model learnt from COCO-WholeBody and UBody. The README of
/// <https://github.com/jin-s13/COCO-WholeBody> says that the dataset is "ONLY
/// for research and non-commercial use" (read on 2026-12-24). That of
/// <https://github.com/IDEA-Research/OSX>, from which UBody comes, gives no
/// terms for it. The publisher of the weights says nothing of either.
fn dwpose_l() -> WeightManifest {
    // What may be done with a Pose Track. The Endpoint says the same.
    let output_rights = OutputRights::Commercial;
    let file = |name: &str, size, sha256| WeightFile {
        name: name.to_owned(),
        source: format!(
            "https://huggingface.co/yzd-v/DWPose/resolve/\
             1a7144101628d69ee7a3768d1ee3a094070dc388/{name}"
        ),
        size,
        sha256: WeightHash::from_hex(sha256).expect("a hash"),
        format: WeightFormat::Onnx,
        licence: apache(),
        output_rights,
        converted_from: None,
    };
    WeightManifest {
        endpoint: EndpointId(DWPOSE.to_owned()),
        model: ModelId("dwpose-l".to_owned()),
        // In the order they are used.
        files: vec![
            file(
                "yolox_l.onnx",
                216_746_733,
                "7860ae79de6c89a3c1eb72ae9a2756c0ccfbe04b7791bb5880afabd97855a411",
            ),
            file(
                "dw-ll_ucoco_384.onnx",
                134_399_116,
                "724f4ff2439ed61afb86fb8a1951ec39c6220682803b4a8bd4f598cd913b1843",
            ),
        ],
    }
}

fn apache() -> Licence {
    Licence {
        id: "Apache-2.0".to_owned(),
        name: "Apache License 2.0".to_owned(),
        url: "https://www.apache.org/licenses/LICENSE-2.0".to_owned(),
        permissive: true,
    }
}

/// A file of the publisher's, as it is at the commit the URL names. Its size
/// and SHA-256 are those Hugging Face lists for it, read on 2026-12-24 from
/// <https://huggingface.co/api/models/Tongyi-MAI/Z-Image-Turbo?blobs=true>.
/// The licence is the one its model card gives, Apache-2.0, which sets no
/// conditions on what the Model makes.
fn z_image_file(path: &str, name: &str, size: u64, sha256: &str) -> WeightFile {
    WeightFile {
        name: name.to_owned(),
        source: format!(
            "https://huggingface.co/Tongyi-MAI/Z-Image-Turbo/resolve/\
             f332072aa78be7aecdf3ee76d5c247082da564a6/{path}"
        ),
        size,
        sha256: WeightHash::from_hex(sha256).expect("a hash"),
        format: match name {
            "tokenizer.json" => WeightFormat::Tokenizer,
            _ => WeightFormat::Safetensors,
        },
        licence: apache(),
        output_rights: OutputRights::Commercial,
        converted_from: None,
    }
}

fn z_image_tokenizer() -> WeightFile {
    z_image_file(
        "tokenizer/tokenizer.json",
        "tokenizer.json",
        11_422_654,
        "aeb13307a71acd8fe81861d94ad54ab689df773318809eed3cbe794b4492dae4",
    )
}

/// The transformer, in 32 bits. Every number of it that was looked at has no
/// more than bf16 holds (`reference/README.md`).
fn z_image_transformer() -> [WeightFile; 3] {
    let files = [
        (
            9_973_693_184,
            "95facd593e2549e8252acb571c653d57f7ddb7f1060d4e81712f152555a88804",
        ),
        (
            9_973_714_824,
            "a4bbe43ee184a1fb5af4b412d27555f532893bdc3165b1149e304ed82b5d7015",
        ),
        (
            4_672_282_880,
            "aba4e37a590e63210878160a718d916d80398f4e1f78ab6c9b2b2a00d92769fa",
        ),
    ];
    let mut number = 0;
    files.map(|(size, sha256)| {
        number += 1;
        let part = format!("0000{number}-of-00003.safetensors");
        z_image_file(
            &format!("transformer/diffusion_pytorch_model-{part}"),
            &format!("transformer-{part}"),
            size,
            sha256,
        )
    })
}

fn z_image_vae() -> WeightFile {
    z_image_file(
        "vae/diffusion_pytorch_model.safetensors",
        "vae.safetensors",
        167_666_902,
        "f5b59a26851551b67ae1fe58d32e76486e1e812def4696a4bea97f16604d40a3",
    )
}

fn z_image_turbo_manifest(endpoint: &str, parts: Vec<WeightFile>) -> WeightManifest {
    WeightManifest {
        endpoint: EndpointId(endpoint.to_owned()),
        model: ModelId("z-image-turbo".to_owned()),
        files: [vec![z_image_tokenizer()], parts, vec![z_image_vae()]].concat(),
    }
}

/// The publisher's own files.
///
/// It has the transformer in 32 bits only, twice what is used of it: it
/// becomes bf16 as it is loaded, just as the publisher's example does it. A
/// conversion to bf16 would save 12.3 GB of the download, once one is reviewed
/// or hosted by us (ADR-0035).
fn z_image_turbo_bf16() -> WeightManifest {
    let mut parts = vec![
        z_image_file(
            "text_encoder/model-00001-of-00003.safetensors",
            "text_encoder-00001-of-00003.safetensors",
            3_957_900_840,
            "328a91d3122359d5547f9d79521205bc0a46e1f79a792dfe650e99fc2d651223",
        ),
        z_image_file(
            "text_encoder/model-00002-of-00003.safetensors",
            "text_encoder-00002-of-00003.safetensors",
            3_987_450_520,
            "6cd087b316306a68c562436b5492edbcf6e16c6dba3a1308279caa5a58e21ca5",
        ),
        z_image_file(
            "text_encoder/model-00003-of-00003.safetensors",
            "text_encoder-00003-of-00003.safetensors",
            99_630_640,
            "7ca841ee75b9c61267c0c6148fd8d096d3d21b6d3e161256a9b878154f91fc52",
        ),
    ];
    parts.extend(z_image_transformer());
    z_image_turbo_manifest(Z_IMAGE_TURBO_BF16, parts)
}

/// The text encoder in a GGUF file of its own publisher's, which is Qwen's:
/// Z-Image-Turbo's is Qwen3-4B. Two of its three files are the very files of
/// Qwen3-4B, by their SHA-256. The third holds the last layer and the norm
/// after it, which Z-Image doesn't use.
///
/// Size and SHA-256 are those Hugging Face lists, read on 2026-12-24 from
/// <https://huggingface.co/api/models/Qwen/Qwen3-4B-GGUF?blobs=true>. The
/// licence is the one its model card gives.
fn qwen3_4b_gguf(file: &str, size: u64, sha256: &str) -> WeightFile {
    WeightFile {
        name: "text_encoder.gguf".to_owned(),
        source: format!(
            "https://huggingface.co/Qwen/Qwen3-4B-GGUF/resolve/\
             bc640142c66e1fdd12af0bd68f40445458f3869b/{file}"
        ),
        size,
        sha256: WeightHash::from_hex(sha256).expect("a hash"),
        format: WeightFormat::Gguf,
        licence: apache(),
        output_rights: OutputRights::Commercial,
        converted_from: None,
    }
}

/// The transformer in a GGUF file of the author of stable-diffusion.cpp's, as
/// its publisher has none. It was reviewed on 2026-12-24 with
/// `reference/z_image_gguf.py`: every tensor is there, and a sample of each
/// was byte for byte what ggml makes of the publisher's numbers.
///
/// Size and SHA-256 are those Hugging Face lists, read on 2026-12-24 from
/// <https://huggingface.co/api/models/leejet/Z-Image-Turbo-GGUF?blobs=true>.
/// The licence is the one its model card gives, the publisher's own.
fn z_image_transformer_gguf(file: &str, size: u64, sha256: &str) -> WeightFile {
    let original = |file: WeightFile| OriginalFile {
        source: file.source,
        sha256: file.sha256,
    };
    WeightFile {
        name: "transformer.gguf".to_owned(),
        source: format!(
            "https://huggingface.co/leejet/Z-Image-Turbo-GGUF/resolve/\
             c61c0e422dc8b541b7548cf33a4ef8302b0f8085/{file}"
        ),
        size,
        sha256: WeightHash::from_hex(sha256).expect("a hash"),
        format: WeightFormat::Gguf,
        licence: apache(),
        output_rights: OutputRights::Commercial,
        converted_from: Some(ConvertedFrom {
            by: "leejet with stable-diffusion.cpp".to_owned(),
            files: z_image_transformer().map(original).into(),
        }),
    }
}

/// About 8 bits for each number, in both. The text encoder isn't what decides
/// how much memory a build needs, so each has the one that was quantized as
/// much as its transformer: a better one would only be a longer download.
fn z_image_turbo_q8_0() -> WeightManifest {
    let parts = vec![
        qwen3_4b_gguf(
            "Qwen3-4B-Q8_0.gguf",
            4_280_404_704,
            "8c2f07f26af9747e41988551106f149b03eb9b5cb6df636027b6bf6278473300",
        ),
        z_image_transformer_gguf(
            "z_image_turbo-Q8_0.gguf",
            6_577_440_704,
            "df1c5baa86d1398c979495a6072dbcee79444fdb884a2445582ba0769c44e9a1",
        ),
    ];
    z_image_turbo_manifest(Z_IMAGE_TURBO_Q8_0, parts)
}

/// About 4 bits for each number of the 30 main blocks and of most of the text
/// encoder, and more for the rest.
fn z_image_turbo_q4_k() -> WeightManifest {
    let parts = vec![
        qwen3_4b_gguf(
            "Qwen3-4B-Q4_K_M.gguf",
            2_497_280_256,
            "7485fe6f11af29433bc51cab58009521f205840f5b4ae3a32fa7f92e8534fdf5",
        ),
        z_image_transformer_gguf(
            "z_image_turbo-Q4_K.gguf",
            3_864_250_304,
            "14b375ab4f226bc5378f68f37e899ef3c2242b8541e61e2bc1aff40976086fbd",
        ),
    ];
    z_image_turbo_manifest(Z_IMAGE_TURBO_Q4_K, parts)
}

/// What a build of Z-Image-Turbo takes of a device's memory: the bytes of its
/// parts, and what computing takes beside them for a picture of 1280 × 720.
///
/// On a Mac that was measured with candle 0.11.1 on an M4, as what Metal had
/// allocated at most, with a network of the real sizes and made up numbers.
/// With all 30 blocks Q8_0 had 6.59 GB of weights and took 1.74 GB for a step
/// and a preview. The table is with two, which took no less.
///
/// |                                | bf16    | quantized |
/// | ------------------------------ | ------- | --------- |
/// | a prompt of 512 tokens         | 0.10 GB | 0.19 GB   |
/// | all steps with their previews  | 1.57 GB | 1.81 GB   |
/// | decoding, in bf16 in any build | 5.33 GB | 5.33 GB   |
///
/// To each comes 2 GB for what isn't the Model's: the app's own Preview, other
/// programs, and the desktop, which all share what Metal says a Mac's GPU
/// should use at most.
///
/// Nobody has measured an NVIDIA GPU yet. For that it is reckoned from candle's
/// code, which gives back memory at once and rounds nothing:
///
/// - A step in bf16: attention without a kernel of its own keeps 30 heads ×
///   4128² × 2 bytes, 1.0 GB, up to three times, and all else takes less than
///   one more. Quantized, it takes 5 heads at a time in 32 bits, 0.34 GB each.
/// - Decoding: at most the 5.33 GB that it takes on a Mac, where candle rounds
///   the same buffers up to powers of two.
/// - 1 GB more for the driver, the kernels and the desktop.
struct Memory {
    text_encoder: u64,
    transformer: u64,
    on_metal: Working,
    on_cuda: Working,
}

/// The VAE of every build, in bf16: twice the numbers in its file.
const VAE: u64 = 83_819_683 * 2;

/// The `total_size` of the text encoder's index file, and half that of the
/// transformer's, which is in 32 bits.
const BF16: Memory = Memory {
    text_encoder: 8_044_936_192,
    transformer: 24_619_634_944 / 2,
    on_metal: Working {
        text: 2_200_000_000,
        steps: 3_600_000_000,
        decoding: 7_400_000_000,
    },
    on_cuda: Working {
        text: 2_000_000_000,
        steps: 5_100_000_000,
        decoding: 6_400_000_000,
    },
};

/// The sizes of all tensors that the headers of the files list.
const Q8_0: Memory = Memory {
    text_encoder: 4_274_448_384,
    transformer: 6_577_410_304,
    on_metal: Working {
        steps: 3_900_000_000,
        ..BF16.on_metal
    },
    on_cuda: Working {
        steps: 3_100_000_000,
        ..BF16.on_cuda
    },
};

/// The same work with smaller weights.
const Q4_K: Memory = Memory {
    text_encoder: 2_491_323_904,
    transformer: 3_864_219_904,
    ..Q8_0
};

/// An Endpoint of Z-Image-Turbo.
fn z_image_turbo(manifest: WeightManifest, memory: Memory) -> Build {
    let model = ZImage {
        shape: z_image::Shape::turbo(),
        largest: 1280 * 720,
        on_metal: memory.on_metal,
        on_cuda: memory.on_cuda,
    };
    let on = |tier, working: Working| {
        // The most that is ever there at once: if they must, the parts take
        // turns.
        let phases = [
            memory.text_encoder + working.text,
            memory.transformer + VAE + working.steps,
            VAE + working.decoding,
        ];
        DeviceNeed {
            tier,
            vram_bytes: phases.into_iter().max(),
        }
    };
    let sides = [
        (1, 1),
        (4, 5),
        (5, 4),
        (3, 4),
        (4, 3),
        (2, 3),
        (3, 2),
        (9, 16),
        (16, 9),
    ];
    let sides = sides.map(|(width, height)| Aspect::new(width, height).expect("no side of 0"));
    let limits = Limits {
        aspects: sides.into(),
        resolutions: [512, 720]
            .map(|side| Resolution::new(side).expect("not 0"))
            .into(),
        ..Limits::default()
    };
    let devices = vec![
        on(DeviceTier::Cuda, memory.on_cuda),
        on(DeviceTier::Metal, memory.on_metal),
    ];
    text_to_image(manifest, model, limits, devices)
}

/// An Endpoint of the noise, for tests: for the CPU every machine has, or the
/// GPU of a Mac if it is given nothing else.
#[cfg(feature = "test-provider")]
fn z_image_noise(manifest: WeightManifest) -> Build {
    let model = ZImage {
        shape: fixtures::z_image::shape(),
        largest: fixtures::z_image::LARGEST,
        on_metal: Working::default(),
        on_cuda: Working::default(),
    };
    let on = |tier| DeviceNeed {
        tier,
        vram_bytes: None,
    };
    let devices = vec![on(DeviceTier::Cpu), on(DeviceTier::Metal)];
    text_to_image(manifest, model, Limits::default(), devices)
}

/// The Endpoint of a Z-Image build: free, for stills from a prompt.
fn text_to_image(
    manifest: WeightManifest,
    model: ZImage,
    limits: Limits,
    devices: Vec<DeviceNeed>,
) -> Build {
    let endpoint = EndpointDescriptor {
        local: true,
        limits,
        // About what a picture of 1280 × 720 takes on the GPU of an M4 with 16
        // GB: 299 s in Q8_0, and 404 s and 444 s in Q4_K. Others with enough
        // memory are faster.
        typical_latency_secs: Some(300.0),
        // The rating is the Model's, so it is that of fal's Endpoint of it,
        // where the source is. Without it, a user would pay fal for what their
        // own machine makes for nothing. Nobody has rated the quantized builds
        // by themselves. That they make less of the Model is why Routing takes
        // the largest build that fits, whatever they score.
        quality: 0.41,
        output_rights: Some(OutputRights::Commercial),
        // It runs on the user's own machine, so there are no Provider's terms.
        usage_terms: Some(UsageTerms::Commercial),
        takes_seed: true,
        // Every device makes its picture of the same noise, but rounds in its
        // own way. The same machine repeats itself.
        reproducible: false,
        devices,
        ..EndpointDescriptor::new(
            &manifest.endpoint.0,
            PROVIDER,
            &manifest.model.0,
            &version(&manifest),
            &[Capability::TextToImage],
        )
    };
    Build {
        endpoint,
        manifest,
        network: Network::ZImage(Box::new(model)),
    }
}

/// The version of a build: its files.
fn version(manifest: &WeightManifest) -> String {
    let hashes = manifest.files.iter().map(|file| file.sha256.to_string());
    hashes.collect::<Vec<_>>().join("+")
}

/// The Endpoint of a Depth Anything V2 build: free, on any CPU, for images
/// and videos.
fn depth(manifest: WeightManifest, network: Shape) -> Build {
    let network = Network::Depth(network);
    // Measured on an M-series Mac: one image, loading included. A video takes
    // about as long for each Frame, which this can't say.
    let typical = 2.0;
    let media = vec![MediaKind::Image, MediaKind::Video];
    on_any_cpu(
        manifest,
        network,
        Capability::DepthEstimation,
        media,
        typical,
    )
}

/// The Endpoint of a YuNet build, for images and videos.
fn face_detection(manifest: WeightManifest) -> Build {
    // Measured on an M-series Mac: four seconds of HD video. An image takes a
    // twentieth of a second.
    let typical = 2.0;
    let media = vec![MediaKind::Image, MediaKind::Video];
    let capability = Capability::FaceDetection;
    on_any_cpu(manifest, Network::YuNet, capability, media, typical)
}

/// The Endpoint of an SFace build.
fn face_embedding(manifest: WeightManifest) -> Build {
    // Measured there too.
    let typical = 0.1;
    let crops = vec![MediaKind::Image];
    let capability = Capability::FaceEmbedding;
    let mut build = on_any_cpu(manifest, Network::SFace, capability, crops, typical);
    build.endpoint.same_person = Some(SamePerson {
        // What its publisher calls the same identity, on the LFW photos:
        // <https://github.com/opencv/opencv_zoo/blob/48b10fa505aeb51fbd127fc60a5c660040e823b7/models/face_recognition_sface/sface.py>.
        likely: Similarity::from_millionths(363_000).expect("in range"),
        // Ours, some way above that, to be checked on real Takes.
        sure: Similarity::from_millionths(500_000).expect("in range"),
    });
    build
}

/// The Endpoint of a DWPose build, for images and videos.
fn pose_estimation(manifest: WeightManifest) -> Build {
    // Measured there too: four seconds of HD video with two people, half a
    // second for each Frame.
    let typical = 60.0;
    let media = vec![MediaKind::Image, MediaKind::Video];
    let capability = Capability::PoseEstimation;
    let mut build = on_any_cpu(manifest, Network::DwPose, capability, media, typical);
    build.endpoint.limits.source_frames = Some(PoseTrack::MOST_FRAMES as u64);
    build
}

/// The Endpoint of a build that is free and runs on any CPU. A Job takes it
/// about `typical` seconds.
fn on_any_cpu(
    manifest: WeightManifest,
    network: Network,
    capability: Capability,
    inputs: Vec<MediaKind>,
    typical: f32,
) -> Build {
    let is_commercial = |file: &WeightFile| file.output_rights == OutputRights::Commercial;
    let output_rights = match manifest.files.iter().all(is_commercial) {
        true => OutputRights::Commercial,
        false => OutputRights::NonCommercial,
    };
    let endpoint = EndpointDescriptor {
        local: true,
        limits: Limits {
            inputs,
            ..Limits::default()
        },
        // No board rates such Models, and there is one of each here. The
        // depth Models on fal are rated against this, by what their papers
        // say of both.
        quality: 0.5,
        typical_latency_secs: Some(typical),
        output_rights: Some(output_rights),
        // It runs on the user's own machine, so there are no Provider's terms.
        usage_terms: Some(UsageTerms::Commercial),
        // Two CPUs round differently, so the last digit of a result may
        // differ between them. The same machine repeats itself.
        reproducible: false,
        devices: vec![DeviceNeed {
            tier: DeviceTier::Cpu,
            vram_bytes: None,
        }],
        ..EndpointDescriptor::new(
            &manifest.endpoint.0,
            PROVIDER,
            &manifest.model.0,
            &version(&manifest),
            &[capability],
        )
    };
    Build {
        endpoint,
        manifest,
        network,
    }
}
