//! Splats on the GPU, and how they are drawn, for everything that draws a Set
//! (ADR-0025).
//!
//! All Gaussians of a picture are sorted together and then mixed from the farthest
//! to the nearest, as the depth of the meshes lets them be seen. Their colours are
//! meant to be mixed as sRGB encodes them, so that happens in a [`Layer`] of their
//! own, which then goes over the meshes as light.

mod map;
mod sort;

use std::num::NonZero;
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

use half::f16;
use wgpu::{BufferUsages, ShaderStages};

use crate::compositor::{CANVAS, extent};
use crate::renderer::{Gpu, UNIFORM};
use crate::three_d::{Gaussian, Splat};
use crate::uploads::{Placed, RETRY, Strips, Taking, UploadError, made};
use crate::view::{View, after, apply, inverse};
pub(crate) use map::{MapPipelines, SplatMaps};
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

/// What the shaders have that draw Gaussians.
const SEEN: &str = include_str!("seen.wgsl");
/// What every shader that draws something among splats has too.
pub(crate) const AMONG_SPLATS: &str = include_str!("among.wgsl");

/// A splat that is ready to be drawn.
pub(crate) struct GpuSplat {
    parts: Vec<Part>,
    extent: [[f32; 3]; 2],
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
    /// The corners of the box that nearly all of it is in, in its own space. Captures
    /// have a few Gaussians far away from all else.
    pub(crate) fn extent(&self) -> [[f32; 3]; 2] {
        self.extent
    }

    fn length(&self) -> u64 {
        self.parts.iter().map(|part| u64::from(part.length)).sum()
    }
}

/// How many of a hundred Gaussians may be beyond each side of what nearly all are in,
/// and how many standard deviations of one are in there.
const BEYOND: usize = 1;
const WITHIN: f32 = 2.0;

fn extent_of(splat: &Splat) -> [[f32; 3]; 2] {
    let beyond = splat.gaussians.len() * BEYOND / 100;
    let side = |axis: usize, way: f32| {
        let sides = splat.gaussians.iter().map(|gaussian| {
            let largest = gaussian.scale.into_iter().fold(0.0, f32::max);
            way * gaussian.position[axis] + WITHIN * largest
        });
        let mut sides: Vec<f32> = sides.collect();
        // From the farthest on.
        let (_, side, _) = sides.select_nth_unstable_by(beyond, |a, b| b.total_cmp(a));
        way * *side
    };
    [-1.0, 1.0].map(|way| [0, 1, 2].map(|axis| side(axis, way)))
}

/// The most Gaussians that are drawn in one picture, as `device` has limits.
fn most(device: &wgpu::Device) -> u64 {
    (largest_buffer(device) / SHOWN).min(sort::MOST)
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
    let most = most(device);
    if splat.gaussians.len() as u64 > most {
        return Err(UploadError::TooMany { most });
    }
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
        extent: extent_of(splat),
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
    // What no half holds would be no number any more.
    let halved = |part: f32| f16::from_f32(part.clamp(f16::MIN.into(), f16::MAX.into()));
    let [r, g, b] = gaussian.color.map(halved);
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
    most: u64,
    /// What is in use for pictures. Another picture of as many Gaussians needs no other.
    scratches: Mutex<Scratches>,
}

#[derive(Default)]
struct Scratches {
    used: Vec<Weak<Scratch>>,
    /// The fewest Gaussians that there was no memory for, and when that was.
    refused: Option<(u32, Instant)>,
}

/// How things are bound.
#[derive(Clone)]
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
struct Scratch {
    length: u32,
    shown: wgpu::Buffer,
    order: wgpu::Buffer,
    sorting: Sorting,
}

/// The splats of one picture that are drawn together.
#[derive(Default)]
pub(crate) struct PlacedSplats {
    splats: Vec<Placed<GpuSplat>>,
    /// What is too much. It stays for as long as the picture, or it would be read for
    /// nothing again and again.
    left_out: Vec<Placed<GpuSplat>>,
    /// Unless there are none.
    scratch: Option<Arc<Scratch>>,
}

impl PlacedSplats {
    fn length(&self) -> u64 {
        self.splats.iter().map(|splat| splat.upload.length()).sum()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &Placed<GpuSplat>> {
        self.splats.iter()
    }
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

/// The same as they are seen in the picture.
pub(crate) struct SeenSplats<'a> {
    renderer: &'a SplatRenderer,
    placed: &'a PlacedSplats,
    scratch: &'a Scratch,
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

fn layout(
    device: &wgpu::Device,
    visibility: ShaderStages,
    types: &[wgpu::BindingType],
) -> wgpu::BindGroupLayout {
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
}

fn picture(sample_type: wgpu::TextureSampleType, multisampled: bool) -> wgpu::BindingType {
    wgpu::BindingType::Texture {
        sample_type,
        view_dimension: wgpu::TextureViewDimension::D2,
        multisampled,
    }
}

fn storage() -> wgpu::BindingType {
    wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Storage { read_only: true },
        has_dynamic_offset: false,
        min_binding_size: None,
    }
}

impl Layouts {
    fn new(device: &wgpu::Device) -> Layouts {
        let storage = storage();
        let layout = |visibility, types: &[_]| layout(device, visibility, types);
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

/// One that knows what is shown of a Gaussian.
fn shader(device: &wgpu::Device, own: &[&str]) -> wgpu::ShaderModule {
    let source = [&[include_str!("shown.wgsl")], own].concat().concat();
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("splats"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    })
}

/// What is special about a pipeline of `draw.wgsl` or `map.wgsl`.
struct Kind<'a> {
    /// Of vertices and of fragments.
    entries: [&'a str; 2],
    groups: &'a [&'a wgpu::BindGroupLayout],
    targets: &'a [Option<wgpu::ColorTargetState>],
    depth: Option<wgpu::DepthStencilState>,
    samples: u32,
}

fn pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    kind: Kind<'_>,
) -> wgpu::RenderPipeline {
    let [vertex, fragment] = kind.entries;
    let groups: Vec<_> = kind.groups.iter().copied().map(Some).collect();
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("splats"),
        bind_group_layouts: &groups,
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("splats"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(vertex),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: kind.depth,
        multisample: wgpu::MultisampleState {
            count: kind.samples,
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fragment),
            compilation_options: Default::default(),
            targets: kind.targets,
        }),
        multiview_mask: None,
        cache: None,
    })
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
        let project = shader(device, &[include_str!("project.wgsl")]);
        let shader = shader(device, &[SEEN, include_str!("draw.wgsl")]);
        let layouts = Layouts::new(device);
        let target = |format, write_mask| {
            Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask,
            })
        };
        let tested = |is_written, compare| {
            Some(wgpu::DepthStencilState {
                format: depth,
                depth_write_enabled: Some(is_written),
                depth_compare: Some(compare),
                stencil: Default::default(),
                bias: Default::default(),
            })
        };
        let pipeline = |kind| pipeline(device, &shader, kind);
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
            farthest: pipeline(Kind {
                entries: ["all_of_it", "farthest"],
                groups: &[&layouts.drawn, &layouts.depths],
                targets: &of_layer(none),
                depth: tested(true, wgpu::CompareFunction::Always),
                samples: 1,
            }),
            draw: pipeline(Kind {
                entries: ["corner", "paint"],
                groups: &[&layouts.drawn, &layouts.depths],
                targets: &of_layer(all),
                depth: tested(false, wgpu::CompareFunction::LessEqual),
                samples: 1,
            }),
            lay: pipeline(Kind {
                entries: ["all_of_it", "lay"],
                groups: &[&layouts.drawn, &layouts.whole],
                targets: &[target(CANVAS, all)],
                depth: None,
                samples,
            }),
            nothing: bound(device, &layouts.among, &nothing),
            layouts,
            depth,
            most: most(device),
            scratches: Mutex::default(),
        }
    }

    /// Another with the same pipelines, which take long to make. It has pictures of its
    /// own, so both can draw at once.
    pub(crate) fn another(&self) -> SplatRenderer {
        SplatRenderer {
            project: self.project.clone(),
            sort: self.sort.clone(),
            farthest: self.farthest.clone(),
            draw: self.draw.clone(),
            lay: self.lay.clone(),
            layouts: self.layouts.clone(),
            depth: self.depth,
            nothing: self.nothing.clone(),
            most: self.most,
            scratches: Mutex::default(),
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

    /// What of `splats` is drawn together in one picture, and of each in turn why not:
    /// those that come first are, as far as the GPU takes them.
    pub(crate) fn together(
        &self,
        gpu: &Gpu,
        splats: Vec<Placed<GpuSplat>>,
    ) -> (PlacedSplats, Vec<Option<UploadError>>) {
        let mut placed = PlacedSplats::default();
        let mut refusals = Vec::new();
        for splat in splats {
            let is_too_many = placed.length() + splat.upload.length() > self.most;
            let into = match is_too_many {
                true => &mut placed.left_out,
                false => &mut placed.splats,
            };
            into.push(splat);
            refusals.push(is_too_many.then_some(UploadError::TooMany { most: self.most }));
        }
        while let Some(length) = NonZero::new(placed.length() as u32) {
            match self.scratch(gpu, length.get()) {
                Ok(scratch) => {
                    placed.scratch = Some(scratch);
                    break;
                }
                Err(why) => {
                    placed.left_out.extend(placed.splats.pop());
                    let last = refusals.iter_mut().rfind(|refusal| refusal.is_none());
                    last.into_iter().for_each(|last| *last = Some(why.clone()));
                }
            }
        }
        (placed, refusals)
    }

    /// One for `length` Gaussians, which are more than none.
    fn scratch(&self, gpu: &Gpu, length: u32) -> Result<Arc<Scratch>, UploadError> {
        // Nothing in between can panic and leave it half done.
        let mut scratches = self.scratches.lock().unwrap_or_else(|e| e.into_inner());
        scratches.used.retain(|scratch| scratch.strong_count() > 0);
        let mut used = scratches.used.iter().filter_map(Weak::upgrade);
        if let Some(scratch) = used.find(|scratch| scratch.length == length) {
            return Ok(scratch);
        }
        let refused = scratches.refused;
        if refused.is_some_and(|(least, when)| length >= least && when.elapsed() < RETRY) {
            return Err(UploadError::NoRoom);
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
        // All that may be too large at first, as nothing is bound of what isn't there.
        let all = || (buffer(SHOWN), buffer(PAIR), Sort::buffers(device, length));
        let (shown, order, buffers) = made(device, all).inspect_err(|_| {
            scratches.refused = Some((length, Instant::now()));
        })?;
        let sorting = (self.sort).of(device, &gpu.queue, &order, length, &buffers);
        let scratch = Arc::new(Scratch {
            length,
            shown,
            order,
            sorting,
        });
        scratches.used.push(Arc::downgrade(&scratch));
        Ok(scratch)
    }

    /// Has it take no more than `most` Gaussians, as if the GPU had smaller limits.
    #[cfg(test)]
    pub(crate) fn limit(&mut self, most: u64) {
        self.most = most;
    }

    /// Gets `placed` ready to be drawn as `view` sees them in a picture of `size`
    /// pixels. `None` if there are none.
    pub(crate) fn prepare<'a>(
        &'a self,
        gpu: &Gpu,
        view: &View,
        size: (u32, u32),
        placed: &'a PlacedSplats,
    ) -> Option<SeenSplats<'a>> {
        let scratch = placed.scratch.as_deref()?;
        let half = [size.0, size.1].map(|side| f64::from(side) / 2.0);
        let mut first = 0;
        let mut parts = Vec::new();
        let layout = self.project.get_bind_group_layout(0);
        for splat in &placed.splats {
            for part in &splat.upload.parts {
                let uniform = uniform(view, half, splat, part, first);
                let uniform = gpu.buffer("a splat", uniform, BufferUsages::UNIFORM);
                let bindings = [
                    &uniform,
                    &part.gaussians,
                    &part.harmonics,
                    &scratch.shown,
                    &scratch.order,
                ];
                let bindings = bindings.map(wgpu::Buffer::as_entire_binding);
                let bindings = bound(&gpu.device, &layout, &bindings);
                parts.push((bindings, part.length.div_ceil(GROUP)));
                first += part.length;
            }
        }
        let eye = [half, depth_of(view), view.half_at(1.0), view.reach()];
        let eye = eye.as_flattened().iter().map(|&x| x as f32);
        let eye = gpu.buffer("splats", eye, BufferUsages::UNIFORM);
        let drawn = [&eye, &scratch.shown, &scratch.order].map(wgpu::Buffer::as_entire_binding);
        Some(SeenSplats {
            renderer: self,
            placed,
            scratch,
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

impl SeenSplats<'_> {
    /// Works out what the picture needs to know of each Gaussian.
    fn project(&self, pass: &mut wgpu::ComputePass<'_>) {
        pass.set_pipeline(&self.renderer.project);
        for (bindings, groups) in &self.parts {
            pass.set_bind_group(0, bindings, &[]);
            pass.dispatch_workgroups(*groups, 1, 1);
        }
    }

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
            self.project(&mut pass);
            self.scratch.sorting.run(&mut pass);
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
            pass.draw(0..4, 0..self.scratch.length);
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
