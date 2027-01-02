//! Meshes on the GPU, and how they are drawn, for everything that draws a Set.

mod maps;

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::compositor::CANVAS;
use crate::light::{Lighting, Lit, SHADER};
use crate::renderer::{Gpu, UNIFORM};
use crate::solid::Solid;
use crate::splats::{AMONG_SPLATS, SplatRenderer};
use crate::three_d::{
    Covers, Looks, Material, Mesh, Picture, Sampling, SeeThrough, Surface, Vertex, Wrap,
};
use crate::uploads::{Placed, Strips, Taking, UploadError, made};
use crate::view::{Matrix, View, after, apply, cross, dot};
pub use maps::set_piece_id_color;
pub(crate) use maps::{FLAT_MAP, MapRenderer, NEARNESS};

/// How many bytes a [`Vertex`] takes, and the place of a mesh.
const VERTEX: u64 = 72;
const PLACE: u64 = 64;
const CORNER_PARTS: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
    0 => Float32x3, 1 => Float32x3, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4
];
const PLACE_PARTS: [wgpu::VertexAttribute; 4] =
    wgpu::vertex_attr_array![5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4];
/// The most see-through surfaces of a mesh that are put in order, each by itself.
/// Of more, those of one material are drawn together, as all others are.
const MAX_SORTED: usize = 1000;
/// How many texels across a picture is smoothed where it is seen from the side.
const ANISOTROPY: u16 = 8;
/// How much farther away meshes count as than they are, so that a line that lies
/// on one is seen whole: as much as their depth changes over one and a half
/// pixels, which is about what half the width of a line needs.
const BEHIND_LINES: wgpu::DepthBiasState = wgpu::DepthBiasState {
    constant: 4,
    slope_scale: 1.5,
    clamp: 0.0,
};

/// A mesh that is ready to be drawn.
pub(crate) struct GpuMesh {
    parts: Vec<Part>,
}

impl GpuMesh {
    /// Its triangles, for whoever has to find one.
    pub(crate) fn solids(&self) -> impl Iterator<Item = &Solid> {
        self.parts.iter().map(|part| &part.solid)
    }
}

/// What is drawn at once of a [`GpuMesh`].
struct Part {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    corners: u32,
    look: Arc<Look>,
    solid: Solid,
}

/// A [`Material`] on the GPU.
struct Look {
    bindings: wgpu::BindGroup,
    is_see_through: bool,
    is_two_sided: bool,
}

/// Puts meshes on the GPU.
pub(crate) struct MeshUploader {
    device: wgpu::Device,
    queue: wgpu::Queue,
    look_layout: wgpu::BindGroupLayout,
    /// What covers a surface that nothing covers.
    white: wgpu::TextureView,
}

impl MeshUploader {
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> MeshUploader {
        let white = Picture {
            width: 1,
            height: 1,
            is_color: false,
            sizes: vec![vec![255; 4]],
        };
        let texture = texture(device, &white);
        write_picture(&mut Strips::new(device, queue), &texture, &white);
        MeshUploader {
            white: texture.create_view(&Default::default()),
            look_layout: look_layout(device),
            device: device.clone(),
            queue: queue.clone(),
        }
    }

    /// How a surface's look is bound, for the pipelines that draw it.
    pub(crate) fn layout(&self) -> &wgpu::BindGroupLayout {
        &self.look_layout
    }

    /// The largest picture that fits, in pixels to a side.
    pub(crate) fn max_side(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }

    pub(crate) fn upload(
        &self,
        mesh: &Mesh,
        looks: &Looks,
    ) -> Result<Taking<GpuMesh>, UploadError> {
        let plain = Material::default();
        let material_of = |material: Option<usize>| {
            let found = material.and_then(|index| looks.materials.get(index));
            found.unwrap_or(&plain)
        };
        let groups = grouped(mesh, self.device.limits().max_buffer_size, |material| {
            material_of(material).see_through == SeeThrough::Blend
        })?;
        let mut strips = Strips::new(&self.device, &self.queue);
        let mut bytes = 0;
        let mut views = Vec::new();
        for picture in &looks.pictures {
            let texture = made(&self.device, || texture(&self.device, picture))?;
            write_picture(&mut strips, &texture, picture);
            views.push(texture.create_view(&Default::default()));
            bytes += picture.bytes();
        }
        let mut samplers = BTreeMap::new();
        let mut bound: BTreeMap<Option<usize>, Arc<Look>> = BTreeMap::new();
        let mut parts = Vec::new();
        for (material, surfaces) in groups {
            let look = match bound.get(&material) {
                Some(look) => look.clone(),
                None => {
                    let look = self.look(material_of(material), &views, &mut samplers);
                    bound.entry(material).or_insert(Arc::new(look)).clone()
                }
            };
            let part = self.part(&surfaces, look, &mut strips)?;
            bytes += part.vertices.size() + part.indices.size();
            parts.push(part);
        }
        strips.end();
        Ok((GpuMesh { parts }, bytes))
    }

    /// `surfaces` in one piece.
    fn part(
        &self,
        surfaces: &[&Surface],
        look: Arc<Look>,
        strips: &mut Strips<'_>,
    ) -> Result<Part, UploadError> {
        let count = |list: fn(&Surface) -> usize| -> u64 {
            surfaces.iter().map(|surface| list(surface) as u64).sum()
        };
        let corners = count(|surface| surface.indices.len());
        let buffer = |size, usage| {
            made(&self.device, || {
                self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("a mesh"),
                    size,
                    usage: usage | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
        };
        let all = surfaces.iter().flat_map(|surface| &surface.vertices);
        let size = count(|surface| surface.vertices.len()) * VERTEX;
        let vertices = buffer(size, wgpu::BufferUsages::VERTEX)?;
        strips.fill(&vertices, all.map(vertex_bytes));
        let solid = Solid::new(surfaces, look.is_two_sided);
        let indices = buffer(corners * 4, wgpu::BufferUsages::INDEX)?;
        let of_solid = solid.indices().iter().map(|index| index.to_le_bytes());
        strips.fill(&indices, of_solid);
        Ok(Part {
            vertices,
            indices,
            corners: corners as u32,
            solid,
            look,
        })
    }

    fn look(
        &self,
        material: &Material,
        pictures: &[wgpu::TextureView],
        samplers: &mut BTreeMap<Sampling, wgpu::Sampler>,
    ) -> Look {
        let uniform = uniform_bytes(material);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("how a surface looks"),
            size: uniform.len() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&buffer, 0, &uniform);
        let plain = Sampling {
            repeats: [Wrap::Clamp; 2],
            smooth: [false; 3],
        };
        let covers = material.covers.in_order();
        let sampling = covers.map(|cover| cover.map_or(plain, |cover| cover.sampling));
        for sampling in sampling {
            let made = samplers.entry(sampling);
            made.or_insert_with(|| sampler(&self.device, sampling));
        }
        let covers = covers.iter().zip(&sampling).enumerate();
        let covers = covers.flat_map(|(at, (cover, sampling))| {
            let picture = cover.and_then(|cover| pictures.get(cover.picture));
            let view = wgpu::BindingResource::TextureView(picture.unwrap_or(&self.white));
            let sampler = wgpu::BindingResource::Sampler(&samplers[sampling]);
            let first = 1 + 2 * at as u32;
            [(first, view), (first + 1, sampler)]
        });
        let entries: Vec<_> = [(0, buffer.as_entire_binding())]
            .into_iter()
            .chain(covers)
            .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource })
            .collect();
        Look {
            bindings: self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("how a surface looks"),
                layout: &self.look_layout,
                entries: &entries,
            }),
            is_see_through: material.see_through == SeeThrough::Blend,
            is_two_sided: material.two_sided,
        }
    }
}

/// Surfaces of one material, by its index.
type Group<'a> = (Option<usize>, Vec<&'a Surface>);

/// What of `mesh` is drawn at once: the surfaces of each material together, as far
/// as `limit` bytes hold them, and by itself each that `is_see_through`, unless
/// there are very many.
fn grouped(
    mesh: &Mesh,
    limit: u64,
    is_see_through: impl Fn(Option<usize>) -> bool,
) -> Result<Vec<Group<'_>>, UploadError> {
    let see_through = |surface: &&Surface| is_see_through(surface.material);
    let is_sorted = mesh.surfaces.iter().filter(see_through).count() <= MAX_SORTED;
    // Of each material, where the last group of it is, and how large.
    let mut open: BTreeMap<Option<usize>, (usize, u64)> = BTreeMap::new();
    let mut groups: Vec<Group<'_>> = Vec::new();
    for surface in &mesh.surfaces {
        let vertices = surface.vertices.len() as u64 * VERTEX;
        let bytes = vertices.max(surface.indices.len() as u64 * 4);
        if bytes > limit {
            return Err(UploadError::TooLarge);
        }
        let is_alone = is_sorted && is_see_through(surface.material);
        match open.get_mut(&surface.material) {
            // No buffer is fuller than the sum of the larger of both.
            Some((group, taken)) if !is_alone && *taken + bytes <= limit => {
                groups[*group].1.push(surface);
                *taken += bytes;
            }
            _ => {
                open.insert(surface.material, (groups.len(), bytes));
                groups.push((surface.material, vec![surface]));
            }
        }
    }
    Ok(groups)
}

fn vertex_bytes(vertex: &Vertex) -> [u8; VERTEX as usize] {
    let mut bytes = [0; VERTEX as usize];
    let numbers = (vertex.position.iter())
        .chain(&vertex.normal)
        .chain(&vertex.tangent)
        .chain(vertex.uvs.as_flattened())
        .chain(&vertex.color);
    for (into, number) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(numbers) {
        *into = number.to_le_bytes();
    }
    bytes
}

/// `material` as the shader's `Material`.
fn uniform_bytes(material: &Material) -> Vec<u8> {
    let (holes, is_solid) = match material.see_through {
        SeeThrough::Nothing => (-1.0, true),
        SeeThrough::Holes(below) => (below, true),
        SeeThrough::Blend => (-1.0, false),
    };
    // Without a picture of them there are none, whatever height they are of.
    let bumps = material.covers.bumps.map_or(0.0, |_| material.bumps);
    let mut numbers = material.color.to_vec();
    numbers.extend(material.emissive);
    numbers.extend([
        holes,
        material.metallic,
        material.roughness,
        bumps,
        material.occlusion,
    ]);
    let mut bytes: Vec<u8> = numbers.into_iter().flat_map(f32::to_le_bytes).collect();
    for word in [u32::from(material.unlit), u32::from(is_solid), 0, 0] {
        bytes.extend(word.to_le_bytes());
    }
    let covers = material.covers.in_order();
    let turns = covers.map(|cover| {
        let turn = cover.map_or([[1.0, 0.0], [0.0, 1.0]], |cover| cover.turn);
        [turn[0][0], turn[0][1], turn[1][0], turn[1][1]]
    });
    let offsets = covers.map(|cover| match cover {
        Some(cover) => [cover.offset[0], cover.offset[1], cover.set as f32, 0.0],
        None => [0.0; 4],
    });
    let laid = turns.iter().chain(&offsets).flatten();
    bytes.extend(laid.flat_map(|number| number.to_le_bytes()));
    bytes
}

fn sampler(device: &wgpu::Device, sampling: Sampling) -> wgpu::Sampler {
    let [across, down] = sampling.repeats.map(|repeat| match repeat {
        Wrap::Repeat => wgpu::AddressMode::Repeat,
        Wrap::Mirror => wgpu::AddressMode::MirrorRepeat,
        Wrap::Clamp => wgpu::AddressMode::ClampToEdge,
    });
    let [near, afar, between] = sampling.smooth;
    let filter = |is_smooth| match is_smooth {
        true => wgpu::FilterMode::Linear,
        false => wgpu::FilterMode::Nearest,
    };
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("a picture on a surface"),
        address_mode_u: across,
        address_mode_v: down,
        mag_filter: filter(near),
        min_filter: filter(afar),
        mipmap_filter: match between {
            true => wgpu::MipmapFilterMode::Linear,
            false => wgpu::MipmapFilterMode::Nearest,
        },
        // Only what is smooth all over may be.
        anisotropy_clamp: if sampling.smooth == [true; 3] {
            ANISOTROPY
        } else {
            1
        },
        ..Default::default()
    })
}

/// How large `picture` is at `level`.
fn size_at(picture: &Picture, level: u32) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: (picture.width >> level).max(1),
        height: (picture.height >> level).max(1),
        depth_or_array_layers: 1,
    }
}

/// Room for `picture` on the GPU.
fn texture(device: &wgpu::Device, picture: &Picture) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("a picture on a surface"),
        size: size_at(picture, 0),
        mip_level_count: picture.sizes.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: match picture.is_color {
            true => wgpu::TextureFormat::Rgba8UnormSrgb,
            false => wgpu::TextureFormat::Rgba8Unorm,
        },
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn write_picture(strips: &mut Strips<'_>, texture: &wgpu::Texture, picture: &Picture) {
    for (level, pixels) in (0..).zip(&picture.sizes) {
        strips.paint(texture, level, size_at(picture, level), pixels);
    }
}

fn look_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty,
        count: None,
    };
    let covers = (0..Covers::COUNT as u32).flat_map(|cover| {
        let picture = wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        };
        let sampler = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
        [entry(1 + 2 * cover, picture), entry(2 + 2 * cover, sampler)]
    });
    let entries: Vec<_> = [entry(0, UNIFORM)].into_iter().chain(covers).collect();
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("how a surface looks"),
        entries: &entries,
    })
}

/// The sides of a surface that aren't drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Unseen {
    Neither,
    Back,
    Front,
}

impl Unseen {
    const ALL: [Unseen; 3] = [Unseen::Neither, Unseen::Back, Unseen::Front];
}

/// How meshes get onto something, whichever sides of them.
struct Painting<'a> {
    shader: &'a wgpu::ShaderModule,
    layout: &'a wgpu::PipelineLayout,
    fragment: &'a str,
    target: wgpu::ColorTargetState,
    depth: wgpu::DepthStencilState,
    samples: u32,
}

impl Painting<'_> {
    fn pipeline(&self, device: &wgpu::Device, unseen: Unseen) -> wgpu::RenderPipeline {
        let buffer = |array_stride, step_mode, attributes| {
            Some(wgpu::VertexBufferLayout {
                array_stride,
                step_mode,
                attributes,
            })
        };
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("meshes"),
            layout: Some(self.layout),
            vertex: wgpu::VertexState {
                module: self.shader,
                entry_point: Some("corner"),
                compilation_options: Default::default(),
                buffers: &[
                    buffer(VERTEX, wgpu::VertexStepMode::Vertex, &CORNER_PARTS),
                    buffer(PLACE, wgpu::VertexStepMode::Instance, &PLACE_PARTS),
                ],
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: match unseen {
                    Unseen::Neither => None,
                    Unseen::Back => Some(wgpu::Face::Back),
                    Unseen::Front => Some(wgpu::Face::Front),
                },
                ..Default::default()
            },
            depth_stencil: Some(self.depth.clone()),
            multisample: wgpu::MultisampleState {
                count: self.samples,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: self.shader,
                entry_point: Some(self.fragment),
                compilation_options: Default::default(),
                targets: &[Some(self.target.clone())],
            }),
            multiview_mask: None,
            cache: None,
        })
    }
}

/// What [`Painting`]s are made of.
fn shader(device: &wgpu::Device) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("meshes"),
        source: wgpu::ShaderSource::Wgsl(
            format!("{SHADER}{AMONG_SPLATS}{}", include_str!("mesh.wgsl")).into(),
        ),
    })
}

fn pipeline_layout(
    device: &wgpu::Device,
    groups: &[Option<&wgpu::BindGroupLayout>],
) -> wgpu::PipelineLayout {
    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("meshes"),
        bind_group_layouts: groups,
        immediate_size: 0,
    })
}

fn eye_layout(gpu: &Gpu) -> wgpu::BindGroupLayout {
    gpu.uniform_layout("the eye on meshes")
}

/// Where the meshes of a picture stand, for the eye that sees them.
struct Standing {
    eye: wgpu::BindGroup,
    places: wgpu::Buffer,
}

impl Standing {
    /// `placed` as `view` sees them. `layout` is an [`eye_layout`]. `id_colors`,
    /// when present, supplies one linear RGBA colour per placed mesh for the ID pass.
    fn new(
        gpu: &Gpu,
        layout: &wgpu::BindGroupLayout,
        view: &View,
        placed: &[Placed<GpuMesh>],
        id_colors: Option<&[[f32; 4]]>,
    ) -> Standing {
        // With the eye in the middle of the world, as far away from where the
        // world begins numbers are too coarse.
        let mut turned = view.to_eye();
        turned[3] = [0.0, 0.0, 0.0, 1.0];
        let eye_clip = after(&view.to_clip(), &turned);
        let row = |r: usize| [turned[0][r], turned[1][r], turned[2][r], 0.0].map(|x| x as f32);
        let eye = eye_clip
            .as_flattened()
            .iter()
            .map(|&x| x as f32)
            .chain(row(0))
            .chain(row(1))
            .chain(row(2));
        let places = placed.iter().enumerate().flat_map(|(at, placed)| {
            let mut place = placed.place;
            for (moved, from) in place[3].iter_mut().zip(view.at) {
                *moved -= from;
            }
            let row = move |row: usize| place.map(|column| column[row] as f32);
            let color = id_colors.map_or([0.0; 4], |colors| colors[at]);
            (0..3).flat_map(row).chain(color)
        });
        Standing {
            eye: gpu.uniform("the eye on meshes", layout, eye),
            places: gpu.buffer("where meshes stand", places, wgpu::BufferUsages::VERTEX),
        }
    }

    /// Draws `part` of the mesh that is number `at`, by the pipeline of `pass`.
    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, at: usize, part: &Part) {
        let at = at as u32;
        pass.set_bind_group(1, &self.eye, &[]);
        pass.set_bind_group(2, &part.look.bindings, &[]);
        pass.set_vertex_buffer(0, part.vertices.slice(..));
        pass.set_vertex_buffer(1, self.places.slice(..));
        pass.set_index_buffer(part.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..part.corners, 0, at..at + 1);
    }
}

/// Draws meshes into a pass with [`CANVAS`] and a depth buffer.
pub(crate) struct MeshRenderer {
    eye: wgpu::BindGroupLayout,
    /// By whether they blend, and what isn't drawn.
    pipelines: BTreeMap<(bool, Unseen), wgpu::RenderPipeline>,
}

/// The meshes of one picture.
pub(crate) struct Meshes<'a> {
    renderer: &'a MeshRenderer,
    placed: &'a [Placed<GpuMesh>],
    lit: &'a Lit,
    standing: Standing,
    /// Those of which [`Placed`] and which [`Part`] of it, from the farthest to
    /// the nearest.
    see_through: Vec<(usize, usize)>,
}

impl MeshRenderer {
    /// For pictures of `samples` to a pixel with a `depth` of their own, lit by
    /// `lighting` and among `splats`.
    pub(crate) fn new(
        gpu: &Gpu,
        lighting: &Lighting,
        splats: &SplatRenderer,
        samples: u32,
        depth: wgpu::TextureFormat,
    ) -> MeshRenderer {
        let device = &gpu.device;
        let shader = shader(device);
        let eye = eye_layout(gpu);
        let groups = [
            Some(lighting.layout()),
            Some(&eye),
            Some(gpu.mesh_uploader.layout()),
            Some(splats.layout()),
        ];
        // What nothing is seen through is there before the splats.
        let [solid, see_through] = [&groups[..3], &groups].map(|it| pipeline_layout(device, it));
        let pipelines = [false, true].into_iter().flat_map(|blends| {
            let painting = Painting {
                shader: &shader,
                layout: if blends { &see_through } else { &solid },
                fragment: if blends {
                    "paint_among_splats"
                } else {
                    "paint"
                },
                target: wgpu::ColorTargetState {
                    format: CANVAS,
                    blend: blends.then_some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                },
                depth: wgpu::DepthStencilState {
                    format: depth,
                    depth_write_enabled: Some(!blends),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: BEHIND_LINES,
                },
                samples,
            };
            Unseen::ALL.map(|unseen| ((blends, unseen), painting.pipeline(device, unseen)))
        });
        MeshRenderer {
            pipelines: pipelines.collect(),
            eye,
        }
    }

    /// Gets `placed` ready to be drawn as `view` sees them in the light `lit`.
    pub(crate) fn prepare<'a>(
        &'a self,
        gpu: &Gpu,
        view: &View,
        placed: &'a [Placed<GpuMesh>],
        lit: &'a Lit,
    ) -> Meshes<'a> {
        let mut see_through: Vec<_> = (placed.iter().enumerate())
            .flat_map(|(at, placed)| {
                let parts = placed.upload.parts.iter().enumerate();
                let parts = parts.filter(|(_, part)| part.look.is_see_through);
                parts.map(move |(part, it)| {
                    let [from, to] = it.solid.bounds();
                    let [x, y, z] = [0, 1, 2].map(|i| (from[i] + to[i]) / 2.0);
                    let [x, y, z, _] = apply(&placed.place, [x, y, z, 1.0]);
                    (view.distance([x, y, z]), (at, part))
                })
            })
            .collect();
        see_through.sort_by(|(a, _), (b, _)| b.total_cmp(a));
        Meshes {
            renderer: self,
            placed,
            lit,
            standing: Standing::new(gpu, &self.eye, view, placed, None),
            see_through: see_through.into_iter().map(|(_, which)| which).collect(),
        }
    }
}

impl Meshes<'_> {
    /// Draws all that nothing is seen through.
    pub(crate) fn draw_solid(&self, pass: &mut wgpu::RenderPass<'_>) {
        for (at, placed) in self.placed.iter().enumerate() {
            let parts = placed.upload.parts.iter();
            for part in parts.filter(|part| !part.look.is_see_through) {
                self.draw(pass, at, part, unseen(part, &placed.place));
            }
        }
    }

    /// Draws the rest, over all that is behind it and the splats that it is `among`, as
    /// far as those aren't before it.
    pub(crate) fn draw_see_through(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        among: &wgpu::BindGroup,
    ) {
        pass.set_bind_group(3, among, &[]);
        for (at, part) in &self.see_through {
            let placed = &self.placed[*at];
            let part = &placed.upload.parts[*part];
            let away = away(&placed.place);
            if part.look.is_two_sided {
                // The far side of it first.
                let near = match away {
                    Unseen::Back => Unseen::Front,
                    _ => Unseen::Back,
                };
                self.draw(pass, *at, part, near);
            }
            self.draw(pass, *at, part, away);
        }
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, at: usize, part: &Part, unseen: Unseen) {
        pass.set_pipeline(&self.renderer.pipelines[&(part.look.is_see_through, unseen)]);
        self.lit.bind(pass);
        self.standing.draw(pass, at, part);
    }
}

/// What isn't seen of `part` at `place`, if it is drawn all at once.
fn unseen(part: &Part, place: &Matrix) -> Unseen {
    match part.look.is_two_sided {
        true => Unseen::Neither,
        false => away(place),
    }
}

/// The side that faces away from whoever is outside of what stands at `place`: a
/// mirror turns both.
fn away(place: &Matrix) -> Unseen {
    let [x, y, z] = [0, 1, 2].map(|column| [0, 1, 2].map(|row| place[column][row]));
    match dot(cross(x, y), z) < 0.0 {
        true => Unseen::Front,
        false => Unseen::Back,
    }
}
