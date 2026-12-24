//! The local Endpoints: for each build of a Model's weights, what it can do,
//! the manifest that pins its files and the network they go into (ADR-0023).

use studio_core::{
    Aspect, Capability, DeviceNeed, DeviceTier, EndpointDescriptor, EndpointId, Licence, Limits,
    MediaKind, ModelId, OutputRights, Resolution, UsageTerms, WeightFile, WeightFormat, WeightHash,
    WeightManifest,
};

use super::depth_anything::Shape;
use super::picture::{Working, ZImage};
use super::{DEPTH_ANYTHING_V2_SMALL, DWPOSE, PROVIDER, SFACE, YUNET, Z_IMAGE_TURBO_BF16, z_image};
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
    vec![
        depth(depth_anything_v2_small(), Shape::SMALL),
        z_image_turbo(),
        face_detection(yunet()),
        face_embedding(sface()),
        pose_estimation(dwpose_l()),
        #[cfg(feature = "test-provider")]
        depth(fixtures::depth_manifest(), fixtures::depth::SHAPE),
        #[cfg(feature = "test-provider")]
        z_image_noise(),
        #[cfg(feature = "test-provider")]
        face_embedding(fixtures::face_manifest()),
        #[cfg(feature = "test-provider")]
        pose_estimation(fixtures::pose_manifest()),
    ]
}

/// The manifests of the builds users get.
pub(crate) fn manifests() -> Vec<WeightManifest> {
    vec![
        depth_anything_v2_small(),
        z_image_turbo_bf16(),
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

/// The publisher's own files, as they are at the commit the URLs name. Their
/// sizes and SHA-256 are those Hugging Face lists for them, read on 2026-12-24
/// from <https://huggingface.co/api/models/Tongyi-MAI/Z-Image-Turbo?blobs=true>.
/// The licence is the one its model card gives, Apache-2.0, which sets no
/// conditions on what the Model makes.
///
/// The publisher has the transformer in 32 bits only, twice what is used of
/// it: it becomes bf16 as it is loaded, just as the publisher's example does
/// it. A conversion to bf16 would save 12.3 GB of the download, once one is
/// reviewed or hosted by us (ADR-0035).
fn z_image_turbo_bf16() -> WeightManifest {
    let file = |path: &str, name: &str, size, sha256| WeightFile {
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
    };
    WeightManifest {
        endpoint: EndpointId(Z_IMAGE_TURBO_BF16.to_owned()),
        model: ModelId("z-image-turbo".to_owned()),
        files: vec![
            file(
                "tokenizer/tokenizer.json",
                "tokenizer.json",
                11_422_654,
                "aeb13307a71acd8fe81861d94ad54ab689df773318809eed3cbe794b4492dae4",
            ),
            file(
                "text_encoder/model-00001-of-00003.safetensors",
                "text_encoder-00001-of-00003.safetensors",
                3_957_900_840,
                "328a91d3122359d5547f9d79521205bc0a46e1f79a792dfe650e99fc2d651223",
            ),
            file(
                "text_encoder/model-00002-of-00003.safetensors",
                "text_encoder-00002-of-00003.safetensors",
                3_987_450_520,
                "6cd087b316306a68c562436b5492edbcf6e16c6dba3a1308279caa5a58e21ca5",
            ),
            file(
                "text_encoder/model-00003-of-00003.safetensors",
                "text_encoder-00003-of-00003.safetensors",
                99_630_640,
                "7ca841ee75b9c61267c0c6148fd8d096d3d21b6d3e161256a9b878154f91fc52",
            ),
            file(
                "transformer/diffusion_pytorch_model-00001-of-00003.safetensors",
                "transformer-00001-of-00003.safetensors",
                9_973_693_184,
                "95facd593e2549e8252acb571c653d57f7ddb7f1060d4e81712f152555a88804",
            ),
            file(
                "transformer/diffusion_pytorch_model-00002-of-00003.safetensors",
                "transformer-00002-of-00003.safetensors",
                9_973_714_824,
                "a4bbe43ee184a1fb5af4b412d27555f532893bdc3165b1149e304ed82b5d7015",
            ),
            file(
                "transformer/diffusion_pytorch_model-00003-of-00003.safetensors",
                "transformer-00003-of-00003.safetensors",
                4_672_282_880,
                "aba4e37a590e63210878160a718d916d80398f4e1f78ab6c9b2b2a00d92769fa",
            ),
            file(
                "vae/diffusion_pytorch_model.safetensors",
                "vae.safetensors",
                167_666_902,
                "f5b59a26851551b67ae1fe58d32e76486e1e812def4696a4bea97f16604d40a3",
            ),
        ],
    }
}

/// The bytes of the parts of Z-Image-Turbo in bf16: the `total_size` of the
/// text encoder's index file, half that of the transformer's, which is in 32
/// bits, and twice the numbers in the VAE's file.
const TEXT_ENCODER: u64 = 8_044_936_192;
const TRANSFORMER: u64 = 24_619_634_944 / 2;
const VAE: u64 = 83_819_683 * 2;

/// What computing takes beside them on a Mac, for a picture of 1280 × 720.
/// It was measured with candle 0.11.1 on an M4, as what Metal had allocated at
/// most, with a network of the real sizes and random numbers whose blocks
/// shared their weights: 0.1 GB for a prompt of 512 tokens, 1.2 GB for a step
/// and 1.6 GB for the largest preview, which can come together. Decoding took
/// 6.42 GB for 896 × 512, and 1280 × 720 takes at most twice that: it has
/// twice the pixels, and no buffer grows by more than one power of two, to
/// which candle rounds them.
const ON_METAL: Working = Working {
    text: 1_000_000_000,
    steps: 3_500_000_000,
    decoding: 13_000_000_000,
};

/// The same on an NVIDIA GPU, which nobody has measured yet. It is reckoned
/// from candle's code, which gives back memory at once and rounds nothing.
///
/// - A step: attention without a kernel of its own keeps 30 heads × 4128² × 2
///   bytes, 1.0 GB, up to three times, and all else takes less than one more.
/// - Decoding: a convolution copies 9 numbers for each of 256 channels of each
///   pixel, 4.2 GB, beside at most four pictures of as many channels in 32
///   bits, 3.8 GB. The attention in the middle is small.
/// - 1 GB more for the driver, the kernels and the desktop.
const ON_CUDA: Working = Working {
    text: 2_000_000_000,
    steps: 5_100_000_000,
    decoding: 9_000_000_000,
};

/// The Endpoint of Z-Image-Turbo in bf16.
fn z_image_turbo() -> Build {
    let model = ZImage {
        shape: z_image::Shape::turbo(),
        largest: 1280 * 720,
        on_metal: ON_METAL,
        on_cuda: ON_CUDA,
    };
    let on = |tier, working: Working| {
        // The most that is ever there at once: if they must, the parts take
        // turns.
        let phases = [
            TEXT_ENCODER + working.text,
            TRANSFORMER + VAE + working.steps,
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
    text_to_image(
        z_image_turbo_bf16(),
        model,
        limits,
        vec![
            on(DeviceTier::Cuda, ON_CUDA),
            on(DeviceTier::Metal, ON_METAL),
        ],
    )
}

/// The Endpoint of the noise, for tests: for the CPU every machine has, or the
/// GPU of a Mac if it is given nothing else.
#[cfg(feature = "test-provider")]
fn z_image_noise() -> Build {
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
    text_to_image(
        fixtures::z_image_manifest(),
        model,
        Limits::default(),
        vec![on(DeviceTier::Cpu), on(DeviceTier::Metal)],
    )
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
        // Eight steps of 1280 × 720 took 290 s with random numbers on the GPU
        // of an M4, which is slower than any with enough memory for it.
        typical_latency_secs: Some(300.0),
        // The rating is the Model's, so it is that of fal's Endpoint of it,
        // where the source is. Without it, a user would pay fal for what their
        // own machine makes for nothing.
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

/// The Endpoint of a Depth Anything V2 build, for images.
fn depth(manifest: WeightManifest, network: Shape) -> Build {
    let network = Network::Depth(network);
    // Measured on an M-series Mac: one image, loading included.
    let typical = 2.0;
    let images = vec![MediaKind::Image];
    on_any_cpu(
        manifest,
        network,
        Capability::DepthEstimation,
        images,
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
    on_any_cpu(manifest, Network::SFace, capability, crops, typical)
}

/// The Endpoint of a DWPose build, for images and videos.
fn pose_estimation(manifest: WeightManifest) -> Build {
    // Measured there too: four seconds of HD video with two people, half a
    // second for each Frame.
    let typical = 60.0;
    let media = vec![MediaKind::Image, MediaKind::Video];
    let capability = Capability::PoseEstimation;
    on_any_cpu(manifest, Network::DwPose, capability, media, typical)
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
        // Nobody has rated these Models against others of their kind yet, and
        // with one of each nothing depends on it.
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
