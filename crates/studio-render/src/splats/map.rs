//! Splats in maps, where every pixel is of one thing only: see `map.wgsl`.

use wgpu::{CompareFunction, ShaderStages};

use super::{
    Kind, PlacedSplats, SeenSplats, SplatRenderer, bound, layout, picture, pipeline, shader,
    tested, texture,
};
use crate::meshes::{FLAT_MAP, NEARNESS};
use crate::renderer::Gpu;
use crate::uploads::{UploadError, made};

/// What is added up in, and what was found so far.
const SUM: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
const FOUND: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Float;
/// How often what is between is halved. A camera sees less than eighteen octaves of
/// distance, so that comes down to a 20,000th of it. After an even number, what
/// was found is in the first of both pictures.
const HALVINGS: usize = 18;
const _: () = assert!(HALVINGS.is_multiple_of(2));

/// Lays splats over the maps of meshes, in pictures of one size.
pub(crate) struct SplatMaps {
    add: wgpu::RenderPipeline,
    begin: wgpu::RenderPipeline,
    add_nearer: wgpu::RenderPipeline,
    halve: wgpu::RenderPipeline,
    nearness: wgpu::RenderPipeline,
    normals: wgpu::RenderPipeline,
    ids: wgpu::RenderPipeline,
    id_color: wgpu::BindGroupLayout,
    sum: Read,
    found: [Read; 2],
    /// How near the meshes are.
    meshes: wgpu::BindGroup,
    /// Of the Gaussians alone, to tell which one is the farthest.
    depth: wgpu::TextureView,
}

/// A picture that is drawn and then read.
struct Read {
    view: wgpu::TextureView,
    bound: wgpu::BindGroup,
}

impl SplatMaps {
    /// For pictures of `size` in which the meshes are as near as `meshes` says, with a
    /// depth such as `renderer` has.
    pub(crate) fn new(
        gpu: &Gpu,
        renderer: &SplatRenderer,
        size: (u32, u32),
        meshes: &wgpu::TextureView,
    ) -> Result<SplatMaps, UploadError> {
        let device = &gpu.device;
        let numbers = picture(wgpu::TextureSampleType::Float { filterable: false }, false);
        let read = layout(device, ShaderStages::FRAGMENT, &[numbers]);
        let id_color = gpu.uniform_layout("the ID of a splat");
        let bind = |view: &_| bound(device, &read, &[wgpu::BindingResource::TextureView(view)]);
        let pictures = [SUM, FOUND, FOUND, renderer.depth];
        let pictures = made(device, || {
            pictures.map(|format| texture(device, format, size))
        })?;
        let [sum, found, other, depth] = pictures;
        let [sum, found, other] = [sum, found, other].map(|view| Read {
            bound: bind(&view),
            view,
        });

        let shader = shader(device, include_str!("map.wgsl"));
        let drawn = &renderer.layouts.drawn;
        let adds = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let adds = wgpu::BlendState {
            color: adds,
            alpha: adds,
        };
        // Of each Gaussian that `depth` lets be seen, or of every pixel.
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
        let of_gaussians = |fragment, target, depth, groups: &[_]| {
            let kind = Kind {
                entries: ["corner", fragment],
                groups,
                targets: &[Some(target)],
                depth: Some(depth),
                samples: 1,
            };
            pipeline(device, &shader, kind)
        };
        let sums = wgpu::ColorTargetState {
            format: SUM,
            blend: Some(adds),
            write_mask: wgpu::ColorWrites::ALL,
        };
        let before_meshes = tested(renderer.depth, false, CompareFunction::LessEqual);
        let farthest = tested(renderer.depth, true, CompareFunction::GreaterEqual);
        Ok(SplatMaps {
            add: of_gaussians("add", sums.clone(), before_meshes.clone(), &[drawn]),
            begin: of_pixels("begin", FOUND, &[drawn, &read, &read]),
            add_nearer: of_gaussians("add_nearer", sums, before_meshes, &[drawn, &read]),
            halve: of_pixels("halve", FOUND, &[drawn, &read, &read]),
            nearness: of_pixels("nearness", NEARNESS, &[drawn, &read]),
            normals: of_pixels("normals", FLAT_MAP, &[drawn, &read]),
            ids: of_gaussians("ids", FLAT_MAP.into(), farthest, &[drawn, &read, &id_color]),
            id_color,
            sum,
            found: [found, other],
            meshes: bind(meshes),
            depth,
        })
    }

    /// Finds where `seen` cover what, before meshes that have this `depth`. Every other
    /// map comes from that. It goes to the GPU bit by bit: no single one may take so
    /// long that the system takes the GPU for stuck.
    pub(crate) fn find(&self, gpu: &Gpu, seen: &SeenSplats<'_>, depth: &wgpu::TextureView) {
        let encoder = || gpu.device.create_command_encoder(&Default::default());
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        let add = |encoder: &mut _, pipeline, found: Option<&Read>| {
            // It is read again, and not written.
            let depth = (depth, wgpu::LoadOp::Load);
            let mut pass = pass(encoder, &self.sum.view, clear, Some(depth));
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &seen.drawn, &[]);
            if let Some(found) = found {
                pass.set_bind_group(1, &found.bound, &[]);
            }
            pass.draw(0..4, 0..seen.scratch.length);
        };
        let decide = |encoder: &mut _, pipeline, from: &wgpu::BindGroup, into: &Read| {
            let mut pass = pass(encoder, &into.view, clear, None);
            pass.set_pipeline(pipeline);
            for (at, group) in (0..).zip([&seen.drawn, from, &self.sum.bound]) {
                pass.set_bind_group(at, group, &[]);
            }
            pass.draw(0..3, 0..1);
        };
        let [mut from, mut into] = self.found.each_ref();
        let mut first = encoder();
        seen.project(&mut first.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("find splats"),
            timestamp_writes: None,
        }));
        add(&mut first, &self.add, None);
        decide(&mut first, &self.begin, &self.meshes, from);
        gpu.queue.submit([first.finish()]);
        for _ in 0..HALVINGS {
            let mut next = encoder();
            add(&mut next, &self.add_nearer, Some(from));
            decide(&mut next, &self.halve, &from.bound, into);
            gpu.queue.submit([next.finish()]);
            std::mem::swap(&mut from, &mut into);
        }
    }

    /// Lays how near they were found to be over `map`.
    pub(crate) fn lay_nearness(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        seen: &SeenSplats<'_>,
        map: &wgpu::TextureView,
    ) {
        self.lay(encoder, &self.nearness, seen, map);
    }

    /// Lays which way they face there over `map`.
    pub(crate) fn lay_normals(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        seen: &SeenSplats<'_>,
        map: &wgpu::TextureView,
    ) {
        self.lay(encoder, &self.normals, seen, map);
    }

    fn lay(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        seen: &SeenSplats<'_>,
        map: &wgpu::TextureView,
    ) {
        let mut pass = pass(encoder, map, wgpu::LoadOp::Load, None);
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &seen.drawn, &[]);
        pass.set_bind_group(1, &self.found[0].bound, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Lays over `map`, in the one of `colors` that each of `placed` has in turn, which
    /// of them was found there. `seen` are `placed`.
    pub(crate) fn lay_ids(
        &self,
        gpu: &Gpu,
        encoder: &mut wgpu::CommandEncoder,
        (seen, placed): (&SeenSplats<'_>, &PlacedSplats),
        colors: &[[f32; 4]],
        map: &wgpu::TextureView,
    ) {
        let depth = (&self.depth, wgpu::LoadOp::Clear(0.0));
        let mut pass = pass(encoder, map, wgpu::LoadOp::Load, Some(depth));
        pass.set_pipeline(&self.ids);
        pass.set_bind_group(0, &seen.drawn, &[]);
        pass.set_bind_group(1, &self.found[0].bound, &[]);
        let mut first = 0;
        for (splat, color) in placed.iter().zip(colors) {
            let color = gpu.uniform("the ID of a splat", &self.id_color, color.iter().copied());
            pass.set_bind_group(2, &color, &[]);
            // All that one picture has are fewer than a whole number goes.
            let last = first + splat.upload.length() as u32;
            pass.draw(0..4, first..last);
            first = last;
        }
    }
}

/// One into `view`, with the depth that there may be.
fn pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    depth: Option<(&wgpu::TextureView, wgpu::LoadOp<f32>)>,
) -> wgpu::RenderPass<'a> {
    let store = wgpu::StoreOp::Store;
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("splats in a map"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load, store },
        })],
        depth_stencil_attachment: depth.map(|(view, load)| {
            wgpu::RenderPassDepthStencilAttachment {
                view,
                depth_ops: Some(wgpu::Operations { load, store }),
                stencil_ops: None,
            }
        }),
        ..Default::default()
    })
}
