//! Projecting, sorting and blending Gaussians against the depth of a mesh.

use crate::gpu::Gpu;
use crate::sort::Sort;

#[derive(Debug, Clone, Copy)]
pub struct Gaussian {
    pub at: [f32; 3],
    pub scale: [f32; 3],
    /// As x, y, z and w, where w isn't negative.
    pub turn: [f32; 4],
    pub colour: [f32; 3],
    pub opacity: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct View {
    /// Column by column.
    pub to_eye: [[f32; 4]; 4],
    pub at: [f32; 3],
    /// How long the lens is for a picture that is 1 high.
    pub focal: f32,
}

impl View {
    /// Upright, from `at` to `to`, with as much in it as a 35 mm lens sees.
    pub fn looking(at: [f32; 3], to: [f32; 3]) -> View {
        let back = unit([0, 1, 2].map(|i| at[i] - to[i]));
        let right = unit(cross([0.0, 1.0, 0.0], back));
        let up = cross(back, right);
        let column = |i: usize| [right[i], up[i], back[i], 0.0];
        let moved = [right, up, back].map(|axis| -dot(axis, at));
        View {
            to_eye: [
                column(0),
                column(1),
                column(2),
                [moved[0], moved[1], moved[2], 1.0],
            ],
            at,
            focal: 35.0 / 24.0,
        }
    }
}

pub fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub fn unit(a: [f32; 3]) -> [f32; 3] {
    let length = dot(a, a).sqrt();
    a.map(|x| x / length)
}

/// Two halves in a word.
pub fn halves([a, b]: [f32; 2]) -> u32 {
    u32::from(half::f16::from_f32(a).to_bits()) | u32::from(half::f16::from_f32(b).to_bits()) << 16
}

impl Gaussian {
    /// 32 bytes, as `project.wgsl` reads them.
    fn words(&self) -> [u32; 8] {
        let [x, y, z] = self.at.map(f32::to_bits);
        let [r, g, b] = self.colour;
        let scale = self.scale.map(f32::ln);
        let fraction = |share: f32| u32::from((share * 32767.0).round() as i16 as u16);
        let turn = fraction(self.turn[1]) | fraction(self.turn[2]) << 16;
        [
            x,
            y,
            z,
            halves([r, g]),
            halves([b, self.opacity]),
            halves([scale[0], scale[1]]),
            halves([scale[2], self.turn[0]]),
            turn,
        ]
    }
}

/// What the viewports are drawn into (ADR-0011). Captures are trained to be mixed
/// as they are encoded, so a renderer that is kept mixes them in a picture of
/// their own and lays that over the meshes in linear light.
const CANVAS: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

pub struct Painter {
    sort: Sort,
    project: wgpu::ComputePipeline,
    splats: wgpu::RenderPipeline,
    solids: wgpu::RenderPipeline,
    bound: wgpu::BindGroupLayout,
    samples: u32,
}

/// How many words the harmonics of one Gaussian take.
pub fn words(degree: u32) -> usize {
    let numbers = ((degree as usize + 1).pow(2) - 1) * 3;
    numbers.div_ceil(2)
}

/// What is there to be drawn.
pub struct Drawn {
    pub length: u32,
    splats: wgpu::Buffer,
    harmonics: wgpu::Buffer,
    degree: u32,
    shown: wgpu::Buffer,
    pub order: wgpu::Buffer,
    corners: wgpu::Buffer,
}

pub struct Targets {
    samples: Option<wgpu::TextureView>,
    depth: wgpu::TextureView,
    pub picture: wgpu::Texture,
}

impl Painter {
    pub fn new(gpu: &Gpu, samples: u32) -> Painter {
        let Gpu { device, .. } = gpu;
        let shader = gpu.shader(include_str!("draw.wgsl"));
        let buffer = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let storage = wgpu::BufferBindingType::Storage { read_only: true };
        let bound = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                buffer(0, wgpu::BufferBindingType::Uniform),
                buffer(1, storage),
                buffer(2, storage),
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&bound)],
            immediate_size: 0,
        });
        let corner = wgpu::VertexBufferLayout {
            array_stride: 24,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3],
        };
        let pipeline = |[vertex, fragment]: [&str; 2], buffers: &[_], topology, is_solid| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(vertex),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers,
                },
                primitive: wgpu::PrimitiveState {
                    topology,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(is_solid),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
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
                    targets: &[Some(wgpu::ColorTargetState {
                        format: CANVAS,
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let (strip, list) = (
            wgpu::PrimitiveTopology::TriangleStrip,
            wgpu::PrimitiveTopology::TriangleList,
        );
        Painter {
            sort: Sort::new(gpu),
            project: gpu.compute(include_str!("project.wgsl"), "project"),
            splats: pipeline(["corner", "paint"], &[], strip, false),
            solids: pipeline(["solid", "paint_solid"], &[Some(corner)], list, true),
            bound,
            samples,
        }
    }

    /// `harmonics` are halves, two to a word: of each Gaussian in turn, and of
    /// each harmonic that `degree` has in turn, red, green and blue. Every
    /// Gaussian begins a word.
    pub fn drawn(
        &self,
        gpu: &Gpu,
        splats: &[Gaussian],
        harmonics: &[u32],
        degree: u32,
        corners: &[[f32; 6]],
    ) -> Drawn {
        let length = splats.len() as u64;
        assert_eq!(harmonics.len(), splats.len() * words(degree));
        let corners = crate::gpu::bytes(corners.as_flattened().iter().map(|x| x.to_bits()));
        let vertices = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: corners.len() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue.write_buffer(&vertices, 0, &corners);
        Drawn {
            length: splats.len() as u32,
            splats: gpu.holding(splats.iter().flat_map(Gaussian::words)),
            harmonics: gpu.holding(harmonics.iter().copied()),
            degree,
            shown: gpu.storage(length * 32),
            order: gpu.storage(length * 8),
            corners: vertices,
        }
    }

    pub fn targets(&self, gpu: &Gpu, (width, height): (u32, u32)) -> Targets {
        let texture = |format, sample_count, usage| {
            gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: usage | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
        };
        let none = wgpu::TextureUsages::empty();
        let samples = (self.samples > 1).then(|| texture(CANVAS, self.samples, none));
        Targets {
            samples: samples.map(|texture| texture.create_view(&Default::default())),
            depth: texture(DEPTH, self.samples, none).create_view(&Default::default()),
            picture: texture(CANVAS, 1, wgpu::TextureUsages::COPY_SRC),
        }
    }

    pub fn paint(&self, gpu: &Gpu, drawn: &Drawn, eye: &View, size: (u32, u32)) -> wgpu::Texture {
        self.paint_by(gpu, drawn, eye, size, 32)
    }

    /// Sorted by the upper `bits` of how far away each is.
    pub fn paint_by(
        &self,
        gpu: &Gpu,
        drawn: &Drawn,
        eye: &View,
        size: (u32, u32),
        bits: u32,
    ) -> wgpu::Texture {
        let targets = self.targets(gpu, size);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        self.encode(gpu, drawn, eye, &targets, bits, None, &mut encoder);
        gpu.queue.submit([encoder.finish()]);
        targets.picture
    }

    /// Makes the buffers of the sort anew every time, which a renderer that is
    /// kept wouldn't. `times` gets when each of the three parts begins and ends.
    #[expect(clippy::too_many_arguments, reason = "a spike")]
    pub fn encode(
        &self,
        gpu: &Gpu,
        drawn: &Drawn,
        eye: &View,
        targets: &Targets,
        bits: u32,
        times: Option<&wgpu::QuerySet>,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        let (near, far) = (0.05_f32, 100.0_f32);
        let size = [targets.picture.width(), targets.picture.height()].map(|side| side as f32);
        let words = (eye.to_eye.as_flattened().iter().chain(&eye.at))
            .map(|x| x.to_bits())
            .chain([drawn.length])
            .chain(size.map(f32::to_bits))
            .chain([(eye.focal * size[1]).to_bits(), drawn.degree])
            .chain([near.to_bits(), far.to_bits(), 0, 0]);
        let eye = gpu.uniform(words);
        let writes = |part: u32| {
            times.map(|times| wgpu::ComputePassTimestampWrites {
                query_set: times,
                beginning_of_pass_write_index: Some(part * 2),
                end_of_pass_write_index: Some(part * 2 + 1),
            })
        };
        let layout = self.project.get_bind_group_layout(0);
        let buffers = [
            (0, &eye),
            (1, &drawn.splats),
            (2, &drawn.harmonics),
            (3, &drawn.shown),
            (4, &drawn.order),
        ];
        let bound = gpu.bound(&layout, &buffers);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("project"),
                timestamp_writes: writes(0),
            });
            pass.set_pipeline(&self.project);
            pass.set_bind_group(0, &bound, &[]);
            pass.dispatch_workgroups(drawn.length.div_ceil(256), 1, 1);
        }
        let sorting = self.sort.of(gpu, &drawn.order, drawn.length, bits);
        sorting.run(
            &mut encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("sort"),
                timestamp_writes: writes(1),
            }),
        );
        let bound = [(0, &eye), (1, &drawn.shown), (2, &drawn.order)];
        let bound = gpu.bound(&self.bound, &bound);
        let picture = targets.picture.create_view(&Default::default());
        let (view, resolve_target) = match &targets.samples {
            Some(samples) => (samples, Some(&picture)),
            None => (&picture, None),
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("blend"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &targets.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: times.map(|times| wgpu::RenderPassTimestampWrites {
                query_set: times,
                beginning_of_pass_write_index: Some(4),
                end_of_pass_write_index: Some(5),
            }),
            ..Default::default()
        });
        pass.set_bind_group(0, &bound, &[]);
        if drawn.corners.size() > 0 {
            pass.set_pipeline(&self.solids);
            pass.set_vertex_buffer(0, drawn.corners.slice(..));
            pass.draw(0..(drawn.corners.size() / 24) as u32, 0..1);
        }
        pass.set_pipeline(&self.splats);
        pass.draw(0..4, 0..drawn.length);
    }
}
