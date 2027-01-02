//! Meshes as maps show them: with hard edges and in no light.

use std::collections::BTreeMap;

use super::{GpuMesh, Painting, Standing, Unseen, eye_layout, pipeline_layout, shader, unseen};
use crate::renderer::Gpu;
use crate::uploads::Placed;
use crate::view::View;

/// What a map of how near things are is drawn into: for each pixel one over how many
/// metres ahead of the eye what covers it is, and 0 where nothing does.
pub(crate) const NEARNESS: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;

/// Draws meshes into a pass with [`NEARNESS`], a depth buffer and one sample to a
/// pixel.
pub(crate) struct MapRenderer {
    eye: wgpu::BindGroupLayout,
    /// By what isn't drawn.
    pipelines: BTreeMap<Unseen, wgpu::RenderPipeline>,
}

impl MapRenderer {
    /// For passes whose depth buffer is a `depth`.
    pub(crate) fn new(gpu: &Gpu, depth: wgpu::TextureFormat) -> MapRenderer {
        let device = &gpu.device;
        let eye = eye_layout(gpu);
        // No light falls into it.
        let groups = [None, Some(&eye), Some(gpu.mesh_uploader.layout())];
        let painting = Painting {
            shader: &shader(device),
            layout: &pipeline_layout(device, &groups),
            fragment: "nearness",
            target: NEARNESS.into(),
            depth: wgpu::DepthStencilState {
                format: depth,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            },
            samples: 1,
        };
        let pipelines = Unseen::ALL.map(|unseen| (unseen, painting.pipeline(device, unseen)));
        MapRenderer {
            pipelines: pipelines.into(),
            eye,
        }
    }

    /// Draws `placed` as `view` sees them.
    pub(crate) fn draw(
        &self,
        gpu: &Gpu,
        pass: &mut wgpu::RenderPass<'_>,
        view: &View,
        placed: &[Placed<GpuMesh>],
    ) {
        let standing = Standing::new(gpu, &self.eye, view, placed);
        for (at, placed) in placed.iter().enumerate() {
            for part in &placed.upload.parts {
                pass.set_pipeline(&self.pipelines[&unseen(part, &placed.place)]);
                standing.draw(pass, at, part);
            }
        }
    }
}
