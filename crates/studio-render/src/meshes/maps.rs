//! Meshes as maps show them: with hard edges and in no light.

use std::collections::BTreeMap;

use studio_core::SetItemId;

use super::{GpuMesh, Painting, Standing, Unseen, eye_layout, pipeline_layout, shader, unseen};
use crate::renderer::Gpu;
use crate::uploads::Placed;
use crate::view::View;

/// What a map of how near things are is drawn into: for each pixel one over how many
/// metres ahead of the eye what covers it is, and 0 where nothing does.
pub(crate) const NEARNESS: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;

/// What normals and ID maps are drawn into: linear 8-bit RGBA with no sRGB curve,
/// so normal components and Set Piece ID colours round-trip byte for byte.
pub(crate) const FLAT_MAP: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// One deterministic, non-black RGB colour for a Set Piece's `id`.
///
/// Interleaves the low 24 bits of `id` from most-significant bit down across
/// R, G and B, forming a bijection on `1..=16_777_215` (so two Set Pieces in
/// one Set never share a colour, and adjacent small ids stand far apart in RGB).
pub fn set_piece_id_color(id: SetItemId) -> [u8; 3] {
    // Map every u64 into 1..=0xFF_FFFF without ever returning 0 (reserved for empty).
    let n = ((id.0.wrapping_sub(1)) % 0xFF_FFFF) as u32 + 1;
    let (mut r, mut g, mut b) = (0u8, 0u8, 0u8);
    for step in 0..8 {
        let shift = 7 - step;
        r |= (((n >> (step * 3)) & 1) as u8) << shift;
        g |= (((n >> (step * 3 + 1)) & 1) as u8) << shift;
        b |= (((n >> (step * 3 + 2)) & 1) as u8) << shift;
    }
    [r, g, b]
}

/// Draws meshes into hard-edge map passes (depth nearness, camera-space normals,
/// and per-Set-Piece flat IDs), one sample per pixel.
pub(crate) struct MapRenderer {
    eye: wgpu::BindGroupLayout,
    /// By what isn't drawn.
    nearness: BTreeMap<Unseen, wgpu::RenderPipeline>,
    normals: BTreeMap<Unseen, wgpu::RenderPipeline>,
    ids: BTreeMap<Unseen, wgpu::RenderPipeline>,
}

impl MapRenderer {
    /// For passes whose depth buffer is a `depth`.
    pub(crate) fn new(gpu: &Gpu, depth: wgpu::TextureFormat) -> MapRenderer {
        let device = &gpu.device;
        let eye = eye_layout(gpu);
        // No light falls into it.
        let groups = [None, Some(&eye), Some(gpu.mesh_uploader.layout())];
        let shader = shader(device);
        let layout = pipeline_layout(device, &groups);
        let depth_state = wgpu::DepthStencilState {
            format: depth,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };
        let build =
            |fragment, format: wgpu::TextureFormat| -> BTreeMap<Unseen, wgpu::RenderPipeline> {
                let painting = Painting {
                    shader: &shader,
                    layout: &layout,
                    fragment,
                    target: format.into(),
                    depth: depth_state.clone(),
                    samples: 1,
                };
                Unseen::ALL
                    .map(|unseen| (unseen, painting.pipeline(device, unseen)))
                    .into()
            };
        MapRenderer {
            nearness: build("nearness", NEARNESS),
            normals: build("normals", FLAT_MAP),
            ids: build("ids", FLAT_MAP),
            eye,
        }
    }

    /// Draws `placed` as `view` sees them for the inverse-depth pass.
    pub(crate) fn draw_nearness(
        &self,
        gpu: &Gpu,
        pass: &mut wgpu::RenderPass<'_>,
        view: &View,
        placed: &[Placed<GpuMesh>],
    ) {
        self.draw_with(gpu, pass, view, placed, None, &self.nearness);
    }

    /// Draws `placed` as `view` sees them for the camera-space normals pass.
    pub(crate) fn draw_normals(
        &self,
        gpu: &Gpu,
        pass: &mut wgpu::RenderPass<'_>,
        view: &View,
        placed: &[Placed<GpuMesh>],
    ) {
        self.draw_with(gpu, pass, view, placed, None, &self.normals);
    }

    /// Draws `placed` as `view` sees them for the per-Set-Piece ID pass.
    pub(crate) fn draw_ids(
        &self,
        gpu: &Gpu,
        pass: &mut wgpu::RenderPass<'_>,
        view: &View,
        placed: &[Placed<GpuMesh>],
        id_colors: &[[f32; 4]],
    ) {
        self.draw_with(gpu, pass, view, placed, Some(id_colors), &self.ids);
    }

    fn draw_with(
        &self,
        gpu: &Gpu,
        pass: &mut wgpu::RenderPass<'_>,
        view: &View,
        placed: &[Placed<GpuMesh>],
        id_colors: Option<&[[f32; 4]]>,
        pipelines: &BTreeMap<Unseen, wgpu::RenderPipeline>,
    ) {
        let standing = Standing::new(gpu, &self.eye, view, placed, id_colors);
        for (at, placed) in placed.iter().enumerate() {
            for part in &placed.upload.parts {
                pass.set_pipeline(&pipelines[&unseen(part, &placed.place)]);
                standing.draw(pass, at, part);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn id_colours_are_deterministic_non_black_and_unique() {
        let mut seen = HashSet::with_capacity(100_000);
        for i in 1..=100_000u64 {
            let color = set_piece_id_color(SetItemId(i));
            assert_ne!(color, [0, 0, 0], "id {i} mapped to black");
            assert_eq!(color, set_piece_id_color(SetItemId(i)));
            assert!(seen.insert(color), "collision at id {i}: {color:?}");
        }
    }
}
