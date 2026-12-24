//! The local Endpoints: for each build of a Model's weights, what it can do,
//! the manifest that pins its files and the network they go into (ADR-0023).

use studio_core::{
    Capability, DeviceNeed, DeviceTier, EndpointDescriptor, EndpointId, Licence, Limits, MediaKind,
    ModelId, OutputRights, UsageTerms, WeightFile, WeightFormat, WeightHash, WeightManifest,
};

use super::depth_anything::Shape;
use super::{DEPTH_ANYTHING_V2_SMALL, PROVIDER};
#[cfg(feature = "test-provider")]
use crate::weights::fixtures;

/// One build of a Model, which is one Endpoint.
pub(super) struct Build {
    pub endpoint: EndpointDescriptor,
    pub manifest: WeightManifest,
    pub network: Shape,
}

/// Every build this Provider serves. That of the fixture weights is among
/// them only with the `test-provider` feature.
pub(super) fn builds() -> Vec<Build> {
    let small = depth(depth_anything_v2_small(), Shape::SMALL);
    #[cfg(feature = "test-provider")]
    {
        vec![
            small,
            depth(fixtures::depth_manifest(), fixtures::depth::SHAPE),
        ]
    }
    #[cfg(not(feature = "test-provider"))]
    {
        vec![small]
    }
}

/// The manifests of the builds users get.
pub(crate) fn manifests() -> Vec<WeightManifest> {
    vec![depth_anything_v2_small()]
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
            licence: Licence {
                id: "Apache-2.0".to_owned(),
                name: "Apache License 2.0".to_owned(),
                url: "https://www.apache.org/licenses/LICENSE-2.0".to_owned(),
                permissive: true,
            },
            output_rights: OutputRights::Commercial,
            converted_from: None,
        }],
    }
}

/// The Endpoint of a Depth Anything V2 build: free, on any CPU, for images
/// and videos.
fn depth(manifest: WeightManifest, network: Shape) -> Build {
    let hashes: Vec<_> = manifest
        .files
        .iter()
        .map(|f| f.sha256.to_string())
        .collect();
    let endpoint = EndpointDescriptor {
        local: true,
        limits: Limits {
            inputs: vec![MediaKind::Image, MediaKind::Video],
            ..Limits::default()
        },
        // No board rates depth Models. Those on fal are rated against this,
        // by what their papers say of both.
        quality: 0.5,
        // Measured on an M-series Mac: one image, loading included. A video
        // takes about as long for each Frame, which this can't say.
        typical_latency_secs: Some(2.0),
        output_rights: Some(OutputRights::Commercial),
        // It runs on the user's own machine, so there are no Provider's terms.
        usage_terms: Some(UsageTerms::Commercial),
        // Two CPUs round differently, so a grey may differ by a level
        // between them. The same machine repeats itself.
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
            &[Capability::DepthEstimation],
        )
    };
    Build {
        endpoint,
        manifest,
        network,
    }
}
