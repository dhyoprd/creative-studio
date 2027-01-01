//! Splats on the GPU, and how they are drawn, for everything that draws a Set
//! (ADR-0025).
//!
//! All Gaussians of a picture are sorted together and then mixed from the farthest
//! to the nearest, as the depth of the meshes lets them be seen. Their colours are
//! meant to be mixed as sRGB encodes them, so that happens in a [`Layer`] of their
//! own, which then goes over the meshes as light.

mod sort;

use std::num::NonZero;
use std::sync::{Arc, Mutex, Weak};

use half::f16;
use wgpu::{BufferUsages, ShaderStages};

use crate::compositor::{CANVAS, extent};
use crate::renderer::{Gpu, UNIFORM};
use crate::three_d::{Gaussian, Splat};
use crate::uploads::{Placed, Strips, Taking, UploadError, made};
use crate::view::{View, after, apply, inverse};
use sort::{PAIR, Sort, Sorting};

/// How many bytes a Gaussian takes without its harmonics, and what of it is shown in
/// a picture.
const GAUSSIAN: u64 = 32;
const SHOWN: u64 = 32;
/// How many are worked on at once, and how often that is at most.
const GROUP: u32 = 256;
const MAX_GROUPS: u32 = 65_535;
/// The smallest that one is, in metres, as its size is kept as a logarithm.
const SMALLEST: f32 = 1e-12;
/// How far ahead the splats of a layer are.
const AHEAD: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;

/// What every shader that draws something among splats has too.
pub(crate) const BESIDE: &str = include_str!("beside.wgsl");

/// A splat that is ready to be drawn.
pub(crate) struct GpuSplat {
    parts: Vec<Part>,
    degree: u8,
    is_linear: bool,
}

/// As many Gaussians as the GPU takes at once.
struct Part {
    gaussians: wgpu::Buffer,
    harmonics: wgpu::Buffer,
    length: u32,
}

impl GpuSplat {
    fn length(&self) -> u64 {
        self.parts.iter().map(|part| u64::from(part.length)).sum()
    }
}

/// How many bytes the largest buffer has that a shader reads.
fn largest_buffer(device: &wgpu::Device) -> u64 {
    let limits = device.limits();
    (limits.max_storage_buffer_binding_size).min(limits.max_buffer_size)
}

/// Puts `splat` on the GPU.
pub(crate) fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    splat: &Splat,
) -> Result<Taking<GpuSplat>, UploadError> {
    upload_in(device, queue, splat, largest_buffer(device))
}

/// The same with no buffer larger than `largest`.
pub(crate) fn upload_in(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    splat: &Splat,
    largest: u64,
) -> Result<Taking<GpuSplat>, UploadError> {
    let buffer = |size: u64| {
        made(device, || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("a splat"),
                // There is none without anything in it.
                size: size.max(4),
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        })
    };
    let numbers = splat.harmonics.len() / splat.gaussians.len().max(1);
    let words = numbers.div_ceil(2) as u64;
    let fits = largest / GAUSSIAN.max(words * 4);
    let fits = fits.min(u64::from(MAX_GROUPS * GROUP)) as usize;
    let mut strips = Strips::new(device, queue);
    let (mut parts, mut bytes) = (Vec::new(), 0);
    for (nth, gaussians) in splat.gaussians.chunks(fits).enumerate() {
        let length = gaussians.len();
        let part = Part {
            gaussians: buffer(length as u64 * GAUSSIAN)?,
            harmonics: buffer(length as u64 * words * 4)?,
            length: length as u32,
        };
        strips.fill(&part.gaussians, gaussians.iter().map(packed));
        if numbers > 0 {
            let harmonics = &splat.harmonics[nth * fits * numbers..][..length * numbers];
            // Each Gaussian begins a word.
            let pairs = harmonics
                .chunks(numbers)
                .flat_map(|of_one| of_one.chunks(2));
            let pairs =
                pairs.map(|pair| halves([pair[0], pair.get(1).copied().unwrap_or_default()]));
            strips.fill(&part.harmonics, pairs.map(u32::to_le_bytes));
        }
        bytes += part.gaussians.size() + part.harmonics.size();
        parts.push(part);
    }
    strips.end();
    let splat = GpuSplat {
        parts,
        degree: splat.degree,
        is_linear: splat.is_linear,
    };
    Ok((splat, bytes))
}

/// Two in a word.
fn halves([low, high]: [f16; 2]) -> u32 {
    u32::from(low.to_bits()) | u32::from(high.to_bits()) << 16
}

/// `gaussian` as `project.wgsl` reads it.
fn packed(gaussian: &Gaussian) -> [u8; GAUSSIAN as usize] {
    let [x, y, z] = gaussian.position.map(f32::to_bits);
    let [r, g, b] = gaussian.color.map(f16::from_f32);
    let [sx, sy, sz] = (gaussian.scale).map(|side| f16::from_f32(side.max(SMALLEST).ln()));
    let (largest, others) = smallest_three(gaussian.rotation);
    let words = [
        x,
        y,
        z,
        halves([r, g]),
        halves([b, f16::from_f32(gaussian.opacity)]),
        halves([sx, sy]),
        u32::from(sz.to_bits()) | (others[0] | (largest & 1) << 15) << 16,
        others[1] | (largest >> 1) << 15 | others[2] << 16,
    ];
    let mut bytes = [0; GAUSSIAN as usize];
    for (into, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *into = word.to_le_bytes();
    }
    bytes
}

/// Which part of a unit quaternion is the largest, and fifteen bits for each of the
/// others, which are at most the square root of a half. The largest counts as
/// above 0, as all of them the other way around are the same turn.
fn smallest_three(rotation: [f32; 4]) -> (u32, [u32; 3]) {
    let size = |part: &usize| rotation[*part].abs();
    let largest = (0..4)
        .max_by(|a, b| size(a).total_cmp(&size(b)))
        .unwrap_or(3);
    let sign = rotation[largest].signum();
    let mut others = (0..4).filter(|part| *part != largest).map(|part| {
        let share = rotation[part] * sign * std::f32::consts::SQRT_2;
        (16383.0 + (share * 16383.0).round()).clamp(0.0, 32766.0) as u32
    });
    let others = [0; 3].map(|_| others.next().unwrap_or_default());
    (largest as u32, others)
}

/// Draws splats among what has a depth already.
pub(crate) struct SplatRenderer {
    project: wgpu::ComputePipeline,
    sort: Sort,
    farthest: wgpu::RenderPipeline,
    draw: wgpu::RenderPipeline,
    lay: wgpu::RenderPipeline,
    layouts: Layouts,
    depth: wgpu::TextureFormat,
    /// The layer of a picture without splats, as what is drawn among them sees it.
    nothing: wgpu::BindGroup,
    /// The most Gaussians that are sorted at once.
    pub(crate) most: u64,
    /// What is held of these for pictures. Another picture of as many needs no other.
    rooms: Mutex<Vec<Weak<Room>>>,
}

/// How things are bound.
struct Layouts {
    /// What the Gaussians of a picture came to be.
    drawn: wgpu::BindGroupLayout,
    /// What the picture is so far.
    depths: wgpu::BindGroupLayout,
    /// That and a [`Layer`], and what of a layer it takes to draw among splats.
    whole: wgpu::BindGroupLayout,
    among: wgpu::BindGroupLayout,
}

/// What all Gaussians of a picture are worked out in, which has only to be as large
/// as they are many.
struct Room {
    length: u32,
    shown: wgpu::Buffer,
    order: wgpu::Buffer,
    sorting: Sorting,
}

/// All splats of one picture.
#[derive(Default)]
pub(crate) struct Crowd {
    splats: Vec<Placed<GpuSplat>>,
    length: u64,
    room: Option<Arc<Room>>,
}

/// What the splats of a picture come to be by themselves.
pub(crate) struct Layer {
    colour: wgpu::TextureView,
    ahead: wgpu::TextureView,
    depth: wgpu::TextureView,
    depths: wgpu::BindGroup,
    whole: wgpu::BindGroup,
    among: wgpu::BindGroup,
}

/// The splats of one picture.
pub(crate) struct Splats<'a> {
    renderer: &'a SplatRenderer,
    room: &'a Room,
    /// What is worked out of each part, and in how many groups.
    parts: Vec<(wgpu::BindGroup, u32)>,
    drawn: wgpu::BindGroup,
}

fn bound(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    resources: &[wgpu::BindingResource<'_>],
) -> wgpu::BindGroup {
    let entries: Vec<_> = (0..)
        .zip(resources)
        .map(|(binding, resource)| wgpu::BindGroupEntry {
            binding,
            resource: resource.clone(),
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("splats"),
        layout,
        entries: &entries,
    })
}

impl Layouts {
    fn new(device: &wgpu::Device) -> Layouts {
        let layout = |visibility, types: &[wgpu::BindingType]| {
            let entries: Vec<_> = (0..)
                .zip(types)
                .map(|(binding, ty)| wgpu::BindGroupLayoutEntry {
                    binding,
                    visibility,
                    ty: *ty,
                    count: None,
                })
                .collect();
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("splats"),
                entries: &entries,
            })
        };
        let storage = wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let picture = |sample_type, multisampled| wgpu::BindingType::Texture {
            sample_type,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled,
        };
        let layer = picture(wgpu::TextureSampleType::Float { filterable: false }, false);
        let depths = picture(wgpu::TextureSampleType::Depth, true);
        let both = ShaderStages::VERTEX_FRAGMENT;
        Layouts {
            drawn: layout(both, &[UNIFORM, storage, storage]),
            depths: layout(ShaderStages::FRAGMENT, &[depths]),
            whole: layout(ShaderStages::FRAGMENT, &[depths, layer, layer]),
            among: layout(ShaderStages::FRAGMENT, &[layer, layer]),
        }
    }
}

/// A picture as large as a [`Layer`] is.
fn texture(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    (width, height): (u32, u32),
) -> wgpu::TextureView {
    let usage = match format.is_depth_stencil_format() {
        true => wgpu::TextureUsages::empty(),
        false => wgpu::TextureUsages::TEXTURE_BINDING,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("a layer of splats"),
        size: extent(width, height),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | usage,
        view_formats: &[],
    });
    texture.create_view(&Default::default())
}

impl SplatRenderer {
    /// For pictures of `samples` to a pixel, which are more than one, with a `depth` of
    /// their own.
    pub(crate) fn new(gpu: &Gpu, samples: u32, depth: wgpu::TextureFormat) -> SplatRenderer {
        let device = &gpu.device;
        let project = device.create_shader_module(wgpu::include_wgsl!("project.wgsl"));
        let shader = device.create_shader_module(wgpu::include_wgsl!("draw.wgsl"));
        let layouts = Layouts::new(device);
        let pipeline = |[vertex, fragment]: [&str; 2],
                        groups: [&wgpu::BindGroupLayout; 2],
                        targets: &[Option<wgpu::ColorTargetState>],
                        depth: Option<(bool, wgpu::CompareFunction)>,
                        format,
                        samples| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("splats"),
                bind_group_layouts: &groups.map(Some),
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("splats"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                depth_stencil: depth.map(|(is_written, compare)| wgpu::DepthStencilState {
                    format,
                    depth_write_enabled: Some(is_written),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: samples,
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets,
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let target = |format, write_mask| {
            Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask,
            })
        };
        let of_layer = |write_mask| [CANVAS, AHEAD].map(|format| target(format, write_mask));
        let (all, none) = (wgpu::ColorWrites::ALL, wgpu::ColorWrites::empty());
        let nothing = [CANVAS, AHEAD].map(|format| texture(device, format, (1, 1)));
        let nothing = nothing.each_ref().map(wgpu::BindingResource::TextureView);
        SplatRenderer {
            project: device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("splats"),
                layout: None,
                module: &project,
                entry_point: Some("project"),
                compilation_options: Default::default(),
                cache: None,
            }),
            sort: Sort::new(device),
            farthest: pipeline(
                ["all_of_it", "farthest"],
                [&layouts.drawn, &layouts.depths],
                &of_layer(none),
                Some((true, wgpu::CompareFunction::Always)),
                depth,
                1,
            ),
            draw: pipeline(
                ["corner", "paint"],
                [&layouts.drawn, &layouts.depths],
                &of_layer(all),
                Some((false, wgpu::CompareFunction::LessEqual)),
                depth,
                1,
            ),
            lay: pipeline(
                ["all_of_it", "lay"],
                [&layouts.drawn, &layouts.whole],
                &[target(CANVAS, all)],
                None,
                depth,
                samples,
            ),
            nothing: bound(device, &layouts.among, &nothing),
            layouts,
            depth,
            most: (largest_buffer(device) / SHOWN).min(sort::MOST),
            rooms: Mutex::default(),
        }
    }

    /// How a [`Layer`] is bound, for the pipelines that draw something among splats.
    pub(crate) fn layout(&self) -> &wgpu::BindGroupLayout {
        &self.layouts.among
    }

    /// One for a picture of this size, which has these `depths` before.
    pub(crate) fn layer(&self, gpu: &Gpu, size: (u32, u32), depths: &wgpu::TextureView) -> Layer {
        let device = &gpu.device;
        let [colour, ahead, depth] =
            [CANVAS, AHEAD, self.depth].map(|format| texture(device, format, size));
        let [behind, of_colour, of_ahead] =
            [depths, &colour, &ahead].map(wgpu::BindingResource::TextureView);
        let layouts = &self.layouts;
        Layer {
            depths: bound(device, &layouts.depths, std::slice::from_ref(&behind)),
            whole: bound(
                device,
                &layouts.whole,
                &[behind, of_colour.clone(), of_ahead.clone()],
            ),
            among: bound(device, &layouts.among, &[of_colour, of_ahead]),
            colour,
            ahead,
            depth,
        }
    }

    /// What there is of splats in a picture without any, as [`Layer::among`] has it.
    pub(crate) fn nothing(&self) -> &wgpu::BindGroup {
        &self.nothing
    }

    /// Takes `splat` into `crowd`, if that isn't too many for the GPU then.
    pub(crate) fn join(
        &self,
        crowd: &mut Crowd,
        splat: Placed<GpuSplat>,
    ) -> Result<(), UploadError> {
        let length = crowd.length + splat.upload.length();
        if length > self.most {
            return Err(UploadError::TooMany { most: self.most });
        }
        crowd.length = length;
        crowd.splats.push(splat);
        Ok(())
    }

    /// Gets what `crowd` needs to be drawn. If the GPU hasn't that much left, how many
    /// of its splats have to go, which were the last to come.
    pub(crate) fn make_room(&self, gpu: &Gpu, crowd: &mut Crowd) -> usize {
        let mut gone = 0;
        while let Some(length) = NonZero::new(crowd.length as u32) {
            crowd.room = self.room(gpu, length).ok();
            if crowd.room.is_some() {
                break;
            }
            let last = crowd.splats.pop();
            crowd.length -= last.map_or(crowd.length, |splat| splat.upload.length());
            gone += 1;
        }
        gone
    }

    /// One for `length` Gaussians.
    fn room(&self, gpu: &Gpu, length: NonZero<u32>) -> Result<Arc<Room>, UploadError> {
        let length = length.get();
        // Only ever changed whole.
        let mut rooms = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
        rooms.retain(|room| room.strong_count() > 0);
        let mut held = rooms.iter().filter_map(Weak::upgrade);
        if let Some(room) = held.find(|room| room.length == length) {
            return Ok(room);
        }
        let device = &gpu.device;
        let buffer = |bytes: u64| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("the splats of a picture"),
                size: u64::from(length) * bytes,
                usage: BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        let room = made(device, || {
            let order = buffer(PAIR);
            Arc::new(Room {
                length,
                shown: buffer(SHOWN),
                sorting: self.sort.of(device, &gpu.queue, &order, length),
                order,
            })
        })?;
        rooms.push(Arc::downgrade(&room));
        Ok(room)
    }

    /// Gets `crowd` ready to be drawn as `view` sees it in a picture of `size` pixels.
    /// `None` if there is nobody.
    pub(crate) fn prepare<'a>(
        &'a self,
        gpu: &Gpu,
        view: &View,
        size: (u32, u32),
        crowd: &'a Crowd,
    ) -> Option<Splats<'a>> {
        let room = crowd.room.as_deref()?;
        let half = [size.0, size.1].map(|side| f64::from(side) / 2.0);
        let mut first = 0;
        let mut parts = Vec::new();
        let layout = self.project.get_bind_group_layout(0);
        for placed in &crowd.splats {
            for part in &placed.upload.parts {
                let uniform = uniform(view, half, placed, part, first);
                let uniform = gpu.buffer("a splat", uniform, BufferUsages::UNIFORM);
                let bindings = [
                    &uniform,
                    &part.gaussians,
                    &part.harmonics,
                    &room.shown,
                    &room.order,
                ];
                let bindings = bindings.map(wgpu::Buffer::as_entire_binding);
                let bindings = bound(&gpu.device, &layout, &bindings);
                parts.push((bindings, part.length.div_ceil(GROUP)));
                first += part.length;
            }
        }
        let eye = half.into_iter().chain(depth_of(view)).map(|x| x as f32);
        let eye = gpu.buffer("splats", eye, BufferUsages::UNIFORM);
        let drawn = [&eye, &room.shown, &room.order].map(wgpu::Buffer::as_entire_binding);
        Some(Splats {
            renderer: self,
            room,
            parts,
            drawn: bound(&gpu.device, &self.layouts.drawn, &drawn),
        })
    }
}

/// What the depth of something is that `view` shows, and how much that falls by one
/// over how far ahead it is.
fn depth_of(view: &View) -> [f64; 2] {
    let to_clip = view.to_clip();
    [-to_clip[2][2], -to_clip[3][2]]
}

/// `part` of `placed` as `project.wgsl` has it.
fn uniform(
    view: &View,
    half: [f64; 2],
    placed: &Placed<GpuSplat>,
    part: &Part,
    first: u32,
) -> impl Iterator<Item = f32> {
    let to_eye = after(&view.to_eye(), &placed.place);
    let to_clip = view.to_clip();
    let focal = [0, 1].map(|axis| to_clip[axis][axis] * half[axis]);
    let (eye, depth) = match inverse(&placed.place) {
        Some(back) => {
            let [x, y, z] = view.at;
            let [x, y, z, _] = apply(&back, [x, y, z, 1.0]);
            ([x, y, z], depth_of(view))
        }
        // Squeezed flat, it has no side that is seen: nearer than anything shown.
        None => ([0.0; 3], [-1.0, 0.0]),
    };
    // Whole numbers go as they are, and as no number that is counted with.
    let whole = |number: u32| f32::from_bits(number);
    let numbers = |numbers: &[f64]| -> Vec<f32> { numbers.iter().map(|x| *x as f32).collect() };
    let splat = &placed.upload;
    [
        numbers(to_eye.as_flattened()),
        numbers(&eye),
        vec![whole(first)],
        numbers(&focal),
        numbers(&half),
        numbers(&depth),
        vec![whole(part.length), whole(splat.degree.into())],
        vec![whole(splat.is_linear.into()), 0.0, 0.0, 0.0],
    ]
    .into_iter()
    .flatten()
}

impl Layer {
    /// How much of something is seen among the splats, for what is drawn next.
    pub(crate) fn among(&self) -> &wgpu::BindGroup {
        &self.among
    }
}

impl Splats<'_> {
    /// Draws them into `layer`, and that over what there is of the picture in
    /// `samples`.
    pub(crate) fn draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        layer: &Layer,
        samples: &wgpu::TextureView,
    ) {
        let renderer = self.renderer;
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("sort splats"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&renderer.project);
            for (bindings, groups) in &self.parts {
                pass.set_bind_group(0, bindings, &[]);
                pass.dispatch_workgroups(*groups, 1, 1);
            }
            self.room.sorting.run(&mut pass);
        }
        let attached = |view, load| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })
        };
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("draw splats"),
                color_attachments: &[
                    attached(&layer.colour, clear),
                    attached(&layer.ahead, clear),
                ],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &layer.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.drawn, &[]);
            pass.set_bind_group(1, &layer.depths, &[]);
            pass.set_pipeline(&renderer.farthest);
            pass.draw(0..3, 0..1);
            pass.set_pipeline(&renderer.draw);
            pass.draw(0..4, 0..self.room.length);
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("lay splats over a picture"),
            color_attachments: &[attached(samples, wgpu::LoadOp::Load)],
            ..Default::default()
        });
        pass.set_bind_group(0, &self.drawn, &[]);
        pass.set_bind_group(1, &layer.whole, &[]);
        pass.set_pipeline(&renderer.lay);
        pass.draw(0..3, 0..1);
    }
}
