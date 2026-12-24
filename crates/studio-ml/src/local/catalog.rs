//! The local Endpoints: for each build of a Model's weights, what it can do,
//! the manifest that pins its files and the network they go into (ADR-0023).

use studio_core::{
    Capability, DeviceNeed, DeviceTier, EndpointDescriptor, EndpointId, Licence, Limits, MediaKind,
    ModelId, OutputRights, UsageTerms, WeightFile, WeightFormat, WeightHash, WeightManifest,
};

use super::depth_anything::Shape;
use super::{DEPTH_ANYTHING_V2_SMALL, PROVIDER, SFACE, YUNET};
#[cfg(feature = "test-provider")]
use crate::weights::fixtures;

/// One build of a Model, which is one Endpoint.
pub(super) struct Build {
    pub endpoint: EndpointDescriptor,
    pub manifest: WeightManifest,
    pub network: Network,
}

/// What runs a build's weights.
#[derive(Clone, Copy)]
pub(super) enum Network {
    /// On candle.
    DepthAnything(Shape),
    /// On ONNX Runtime, as the rest.
    YuNet,
    SFace,
}

/// Every build this Provider serves. Those of the fixture weights are among
/// them only with the `test-provider` feature.
pub(super) fn builds() -> Vec<Build> {
    vec![
        depth(depth_anything_v2_small(), Shape::SMALL),
        face_detection(yunet()),
        face_embedding(sface()),
        #[cfg(feature = "test-provider")]
        depth(fixtures::depth_manifest(), fixtures::depth::SHAPE),
        #[cfg(feature = "test-provider")]
        face_embedding(fixtures::face_manifest()),
    ]
}

/// The manifests of the builds users get.
pub(crate) fn manifests() -> Vec<WeightManifest> {
    vec![depth_anything_v2_small(), yunet(), sface()]
}

/// The publisher's own safetensors file, as it is at the commit the URL names.
/// The size and the SHA-256 are those Hugging Face lists for it, read on
/// 2026-12-23 from
/// <https://huggingface.co/api/models/depth-anything/Depth-Anything-V2-Small-hf?blobs=true>.
/// The licence is the one its model card gives.
fn depth_anything_v2_small() -> WeightManifest {
    WeightManifest {
        endpoint: EndpointId(DEPTH_ANYTHING_V2_SMALL.to_owned()),
        model: ModelId("depth-anything-v2-small".to_owned()),
        files: vec![WeightFile {
            name: "model.safetensors".to_owned(),
            source: "https://huggingface.co/depth-anything/Depth-Anything-V2-Small-hf/resolve/\
                     5426e4f0f36572d16453bbda7a8389317b1bef99/model.safetensors"
                .to_owned(),
            size: 99_173_660,
            sha256: hash("3152477ce0d8d6978d76b995120de97cb5b928701fd0f817769f59e249a16b70"),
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
            sha256: hash("ebafce4e3c118d6554634be5c27ab333b4c047a9a8c3faf1d7cf93101c22f0f0"),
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
            sha256: hash("0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79"),
            format: WeightFormat::Onnx,
            licence: apache(),
            output_rights: OutputRights::Commercial,
            converted_from: None,
        }],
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

fn hash(sha256: &str) -> WeightHash {
    WeightHash::from_hex(sha256).expect("a hash")
}

/// The Endpoint of a Depth Anything V2 build, for images.
fn depth(manifest: WeightManifest, network: Shape) -> Build {
    let network = Network::DepthAnything(network);
    // Measured on an M-series Mac: one image, loading included.
    let typical = 2.0;
    let images = vec![MediaKind::Image];
    build(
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
    build(manifest, Network::YuNet, capability, media, typical)
}

/// The Endpoint of an SFace build.
fn face_embedding(manifest: WeightManifest) -> Build {
    // Measured there too.
    let typical = 0.1;
    let crops = vec![MediaKind::Image];
    let capability = Capability::FaceEmbedding;
    build(manifest, Network::SFace, capability, crops, typical)
}

/// The Endpoint of a build that is free and runs on any CPU. A Job takes it
/// about `typical` seconds.
fn build(
    manifest: WeightManifest,
    network: Network,
    capability: Capability,
    inputs: Vec<MediaKind>,
    typical: f32,
) -> Build {
    let hashes: Vec<_> = manifest
        .files
        .iter()
        .map(|f| f.sha256.to_string())
        .collect();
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
        output_rights: Some(OutputRights::Commercial),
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
            &hashes.join("+"),
            &[capability],
        )
    };
    Build {
        endpoint,
        manifest,
        network,
    }
}
