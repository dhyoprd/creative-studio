//! Splats in maps, where every pixel is of one thing only: see `map.wgsl`.

use std::sync::Arc;

use wgpu::{BufferUsages, ShaderStages, TextureSampleType};

use super::{
    Kind, SEEN, SeenSplats, SplatRenderer, bound, layout, picture, pipeline, shader, storage,
    texture,
};
use crate::meshes::{FLAT_MAP, NEARNESS};
use crate::renderer::Gpu;
use crate::uploads::{UploadError, made};

/// What is added up in. Not every adapter adds up anything finer. What is less than a
/// 4000th opaque may be lost in it, as it is in what the guide mixes.
const SUM: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
/// Between what it was found to be so far, and which Gaussian that is in the end.
const FOUND: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Float;
const PICKED: wgpu::TextureFormat = wgpu::TextureFormat::R32Uint;
/// How often what is between is halved. A lens sees less than eighteen octaves of
/// distance, so that comes down to a 20,000th of it. After an even number, what was
/// found is in the first of both pictures.
const HALVINGS: usize = 18;
const _: () = assert!(HALVINGS.is_multiple_of(2));

/// Lays splats over the maps of meshes, in pictures of one size.
pub(crate) struct SplatMaps {
    pipelines: Arc<MapPipelines>,
    sum: Target,
    found: [Target; 2],
    picked: Target,
    /// Of the Gaussians alone, to tell which one is the farthest.
    depth: wgpu::TextureView,
}

/// Those of `map.wgsl`, by what they draw, and how their pictures are bound. They are
/// for pictures of any size.
pub(crate) struct MapPipelines {
    of_sum: wgpu::BindGroupLayout,
    of_found: wgpu::BindGroupLayout,
    of_picked: wgpu::BindGroupLayout,
    pieces: wgpu::BindGroupLayout,
    add: wgpu::RenderPipeline,
    begin: wgpu::RenderPipeline,
    add_nearer: wgpu::RenderPipeline,
    halve: wgpu::RenderPipeline,
    pick: wgpu::RenderPipeline,
    nearness: wgpu::RenderPipeline,
    normals: wgpu::RenderPipeline,
    ids: wgpu::RenderPipeline,
}

/// A picture that is drawn, and how the next pass reads it.
struct Target {
    view: wgpu::TextureView,
    bound: wgpu::BindGroup,
}

impl SplatMaps {
    /// For pictures of `size` in which the meshes are as near as `meshes` says.
    pub(crate) fn new(
        gpu: &Gpu,
        pipelines: &Arc<MapPipelines>,
        size: (u32, u32),
        meshes: &wgpu::TextureView,
    ) -> Result<SplatMaps, UploadError> {
        let device = &gpu.device;
        let formats = [SUM, FOUND, FOUND, PICKED, DEPTH];
        let [sum, found, other, picked, depth] = made(device, || {
            formats.map(|format| texture(device, format, size))
        })?;
        let target = |view, layout, before: Option<&wgpu::TextureView>| {
            let views = before.into_iter().chain([&view]);
            let views: Vec<_> = views.map(wgpu::BindingResource::TextureView).collect();
            let bound = bound(device, layout, &views);
            Target { view, bound }
        };
        Ok(SplatMaps {
            sum: target(sum, &pipelines.of_sum, None),
            found: [found, other].map(|view| target(view, &pipelines.of_found, Some(meshes))),
            picked: target(picked, &pipelines.of_picked, None),
            depth,
            pipelines: pipelines.clone(),
        })
    }

    /// Finds which of the Gaussians that are `seen` is what covers each pixel. Every
    /// map comes from that. It goes to the GPU bit by bit: none may take so long that
    /// the system takes the GPU for stuck.
    pub(crate) fn find(&self, gpu: &Gpu, seen: &SeenSplats<'_>) {
        let pipelines = &self.pipelines;
        let encoder = || gpu.device.create_command_encoder(&Default::default());
        let add = |encoder: &mut _, pipeline, found: &Target| {
            let mut pass = pass(encoder, &self.sum.view, true, None);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &seen.drawn, &[]);
            pass.set_bind_group(1, &found.bound, &[]);
            pass.draw(0..4, 0..seen.scratch.length);
        };
        let decide = |encoder: &mut _, pipeline, from: &Target, into: &Target| {
            let mut pass = pass(encoder, &into.view, true, None);
            pass.set_pipeline(pipeline);
            for (at, group) in (0..).zip([&seen.drawn, &from.bound, &self.sum.bound]) {
                pass.set_bind_group(at, group, &[]);
            }
            pass.draw(0..3, 0..1);
        };
        let [first, second] = &self.found;
        let mut begin = encoder();
        seen.project(&mut begin.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("find splats"),
            timestamp_writes: None,
        }));
        add(&mut begin, &pipelines.add, second);
        decide(&mut begin, &pipelines.begin, second, first);
        gpu.queue.submit([begin.finish()]);
        for nth in 0..HALVINGS {
            let (from, into) = match nth % 2 {
                0 => (first, second),
                _ => (second, first),
            };
            let mut next = encoder();
            add(&mut next, &pipelines.add_nearer, from);
            decide(&mut next, &pipelines.halve, from, into);
            gpu.queue.submit([next.finish()]);
        }
        let mut last = encoder();
        {
            let mut pass = pass(&mut last, &self.picked.view, true, Some(&self.depth));
            pass.set_pipeline(&pipelines.pick);
            pass.set_bind_group(0, &seen.drawn, &[]);
            pass.set_bind_group(1, &first.bound, &[]);
            pass.draw(0..4, 0..seen.scratch.length);
        }
        gpu.queue.submit([last.finish()]);
    }

    /// Lays how near what was found is over `map`.
    pub(crate) fn lay_nearness(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        seen: &SeenSplats<'_>,
        map: &wgpu::TextureView,
    ) {
        self.lay(encoder, &self.pipelines.nearness, seen, None, map);
    }

    /// Lays which way it faces over `map`.
    pub(crate) fn lay_normals(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        seen: &SeenSplats<'_>,
        map: &wgpu::TextureView,
    ) {
        self.lay(encoder, &self.pipelines.normals, seen, None, map);
    }

    /// Lays which splat it is of over `map`, each in its one of `colors`.
    pub(crate) fn lay_ids(
        &self,
        gpu: &Gpu,
        encoder: &mut wgpu::CommandEncoder,
        seen: &SeenSplats<'_>,
        colors: &[[f32; 3]],
        map: &wgpu::TextureView,
    ) {
        let mut end = 0;
        let pieces = seen.placed.splats.iter().zip(colors);
        let pieces = pieces.flat_map(|(splat, [r, g, b])| {
            // One picture has no more of them than that holds.
            end += splat.upload.length() as u32;
            [*r, *g, *b, f32::from_bits(end)]
        });
        let pieces = gpu.buffer("the splats of a map", pieces, BufferUsages::STORAGE);
        let pieces = bound(
            &gpu.device,
            &self.pipelines.pieces,
            &[pieces.as_entire_binding()],
        );
        self.lay(encoder, &self.pipelines.ids, seen, Some(&pieces), map);
    }

    fn lay(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        seen: &SeenSplats<'_>,
        pieces: Option<&wgpu::BindGroup>,
        map: &wgpu::TextureView,
    ) {
        let mut pass = pass(encoder, map, false, None);
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &seen.drawn, &[]);
        pass.set_bind_group(1, &self.picked.bound, &[]);
        if let Some(pieces) = pieces {
            pass.set_bind_group(2, pieces, &[]);
        }
        pass.draw(0..3, 0..1);
    }
}

/// Its numbers go from 0 to 1, and a 24-bit one is too coarse for them.
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

impl MapPipelines {
    /// For what `renderer` finds to be seen.
    pub(crate) fn new(gpu: &Gpu, renderer: &SplatRenderer) -> MapPipelines {
        let (device, drawn) = (&gpu.device, &renderer.layouts.drawn);
        let numbers = picture(TextureSampleType::Float { filterable: false }, false);
        let layout = |types: &[_]| layout(device, ShaderStages::FRAGMENT, types);
        let of_sum = layout(&[numbers]);
        let of_found = layout(&[numbers, numbers]);
        let of_picked = layout(&[picture(TextureSampleType::Uint, false)]);
        let pieces = layout(&[storage()]);
        let shader = shader(device, &[SEEN, include_str!("map.wgsl")]);
        // Of every pixel, or of each Gaussian.
        let of_pixels = |fragment, format: wgpu::TextureFormat, groups: &[_]| {
            let kind = Kind {
                entries: ["all_of_it", fragment],
                groups,
                targets: &[Some(format.into())],
                depth: None,
                samples: 1,
            };
            pipeline(device, &shader, kind)
        };
        let of_gaussians = |fragment, target, depth| {
            let kind = Kind {
                entries: ["corner", fragment],
                groups: &[drawn, &of_found],
                targets: &[Some(target)],
                depth,
                samples: 1,
            };
            pipeline(device, &shader, kind)
        };
        let adds = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let sum = wgpu::ColorTargetState {
            format: SUM,
            blend: Some(wgpu::BlendState {
                color: adds,
                alpha: adds,
            }),
            write_mask: wgpu::ColorWrites::ALL,
        };
        let farthest = wgpu::DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };
        let deciding = [drawn, &of_found, &of_sum];
        let laying = [drawn, &of_picked];
        MapPipelines {
            add: of_gaussians("add", sum.clone(), None),
            begin: of_pixels("begin", FOUND, &deciding),
            add_nearer: of_gaussians("add_nearer", sum, None),
            halve: of_pixels("halve", FOUND, &deciding),
            pick: of_gaussians("pick", PICKED.into(), Some(farthest)),
            nearness: of_pixels("nearness", NEARNESS, &laying),
            normals: of_pixels("normals", FLAT_MAP, &laying),
            ids: of_pixels("ids", FLAT_MAP, &[drawn, &of_picked, &pieces]),
            of_sum,
            of_found,
            of_picked,
            pieces,
        }
    }
}

/// One into `view`, which starts empty or with what there is, and with a `depth` that
/// starts empty if there is one.
fn pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    is_first: bool,
    depth: Option<&wgpu::TextureView>,
) -> wgpu::RenderPass<'a> {
    let load = match is_first {
        true => wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
        false => wgpu::LoadOp::Load,
    };
    let store = wgpu::StoreOp::Store;
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("splats in a map"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load, store },
        })],
        depth_stencil_attachment: depth.map(|view| wgpu::RenderPassDepthStencilAttachment {
            view,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(1.0),
                store: wgpu::StoreOp::Discard,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    })
}
