//! A Shot's Set as the Set Viewport shows it (ADR-0011): its virtual camera
//! from outside or through the lens, by core's own evaluator, so that what is
//! shown is what Providers get. It is drawn where it is shown and when it
//! changes: it is no session, and nobody else is sent it.

mod drawing;
mod view;

use std::sync::Arc;

use studio_core::{CameraPath, ColorMeta, ColorRange, Format, Frame, PixelFormat, Rational};

pub use view::{Matrix, Orbit, View};
pub(crate) use view::{after, apply, cross, dot};

use crate::compositor::{CANVAS, check_size, extent};
use crate::display::{Display, canvas_texture, display_texture};
use crate::preview::read_pixels;
use crate::renderer::{Gpu, RenderError};
use drawing::Drawing;

/// Behind everything, in linear light.
const BACKGROUND: wgpu::Color = wgpu::Color {
    r: 0.012,
    g: 0.013,
    b: 0.015,
    a: 1.0,
};
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// How many samples a pixel has, so that lines aren't ragged.
const SAMPLES: u32 = 4;
/// How far the grid is seen, in metres.
const GRID_SEEN: f32 = 40.0;

/// From where a Set is looked at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Eye {
    /// Through the virtual camera's lens. The picture should be of the
    /// Format's shape.
    Lens,
    /// From anywhere else, with the camera in the picture.
    Outside(Orbit),
}

/// One picture of a Set.
#[derive(Debug, Clone, PartialEq)]
pub struct SetView {
    pub camera: CameraPath,
    /// In seconds from the start of the Shot.
    pub time: Rational,
    /// What the camera films for.
    pub format: Format,
    pub eye: Eye,
}

impl SetView {
    /// The eye in the world, for a picture `aspect` times as wide as high.
    pub fn view(&self, aspect: f64) -> View {
        match &self.eye {
            Eye::Lens => View::through(&self.camera.at(self.time), self.format),
            Eye::Outside(orbit) => View::outside(orbit, aspect),
        }
    }

    fn drawing(&self, view: &View) -> Drawing {
        let mut drawing = Drawing::new(view);
        if let Eye::Outside(_) = self.eye {
            drawing.path(&self.camera);
            drawing.keys(&self.camera, self.time, view);
            drawing.camera(&self.camera.at(self.time), self.format);
        }
        drawing
    }
}

/// Draws a [`SetView`] into a texture of its own.
///
/// It has one, where a frame stream has three (ADR-0011): it is drawn by whoever
/// shows it, on the same queue and before that, so nothing is ever read from
/// it while it is drawn.
pub struct SetRenderer {
    gpu: Arc<Gpu>,
    display: Display,
    lines: wgpu::RenderPipeline,
    solids: wgpu::RenderPipeline,
    eye: wgpu::BindGroupLayout,
    targets: Option<Targets>,
    drawn: Option<SetView>,
}

/// What a picture of one size is drawn into.
struct Targets {
    samples: wgpu::TextureView,
    depth: wgpu::TextureView,
    canvas: wgpu::TextureView,
    texture: wgpu::Texture,
}

impl SetRenderer {
    pub fn new() -> Result<SetRenderer, RenderError> {
        let gpu = Gpu::shared(None)?;
        let device = &gpu.device;
        let shader = device.create_shader_module(wgpu::include_wgsl!("set.wgsl"));
        let eye = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("eye"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("a Set"),
            bind_group_layouts: &[Some(&eye)],
            immediate_size: 0,
        });
        let pipeline =
            |[vertex, fragment]: [&str; 2], step_mode, attributes: &[wgpu::VertexAttribute]| {
                let floats: u64 = attributes.iter().map(|a| a.format.size()).sum();
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(vertex),
                    layout: Some(&layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some(vertex),
                        compilation_options: Default::default(),
                        buffers: &[Some(wgpu::VertexBufferLayout {
                            array_stride: floats,
                            step_mode,
                            attributes,
                        })],
                    },
                    primitive: Default::default(),
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: DEPTH,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::LessEqual),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: wgpu::MultisampleState {
                        count: SAMPLES,
                        ..Default::default()
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some(fragment),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: CANVAS,
                            blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            };
        let lines = pipeline(
            ["line", "paint_line"],
            wgpu::VertexStepMode::Instance,
            &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x3, 3 => Float32x2],
        );
        let solids = pipeline(
            ["solid", "paint_solid"],
            wgpu::VertexStepMode::Vertex,
            &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x3],
        );
        Ok(SetRenderer {
            display: Display::new(device),
            lines,
            solids,
            eye,
            gpu,
            targets: None,
            drawn: None,
        })
    }

    /// The texture that has `shown` in it, `size` pixels large. It is the one
    /// given last time unless the size has changed, and is drawn again only if
    /// something else has.
    pub fn draw(
        &mut self,
        shown: &SetView,
        size: (u32, u32),
    ) -> Result<&wgpu::Texture, RenderError> {
        let (width, height) = size;
        let fits = |targets: &Targets| (targets.texture.width(), targets.texture.height()) == size;
        if !self.targets.as_ref().is_some_and(fits) {
            check_size(&self.gpu, width, height)?;
            self.targets = Some(Targets::new(&self.gpu, width, height));
            self.drawn = None;
        }
        let targets = self.targets.as_ref().expect("they were just made");
        if self.drawn.as_ref() != Some(shown) {
            self.paint(shown, targets);
            self.drawn = Some(shown.clone());
        }
        Ok(&targets.texture)
    }

    /// The last picture, as the texture holds it: `Rgba8`, encoded for an SDR
    /// display.
    pub fn read_back(&self) -> Option<Frame> {
        let texture = &self.targets.as_ref()?.texture;
        Some(Frame {
            pts: self.drawn.as_ref()?.time,
            width: texture.width(),
            height: texture.height(),
            format: PixelFormat::Rgba8,
            color: ColorMeta {
                matrix: studio_core::YuvMatrix::Bt709,
                range: ColorRange::Full,
            },
            data: read_pixels(&self.gpu, texture)?,
        })
    }

    fn paint(&self, shown: &SetView, targets: &Targets) {
        let Gpu { device, queue, .. } = &*self.gpu;
        let (width, height) = (targets.texture.width(), targets.texture.height());
        let view = shown.view(f64::from(width) / f64::from(height));
        let drawing = shown.drawing(&view);

        let to_clip = view::after(&view.to_clip(), &view.to_eye());
        let middle = drawing.middle.map(|x| x as f32);
        let eye: Vec<f32> = to_clip
            .iter()
            .flatten()
            .map(|&x| x as f32)
            .chain(middle)
            .chain([GRID_SEEN, width as f32, height as f32, 0.0, 0.0])
            .collect();
        let eye = self.buffer(&eye, wgpu::BufferUsages::UNIFORM);
        let eye = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("eye"),
            layout: &self.eye,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: eye.as_entire_binding(),
            }],
        });
        let lines: Vec<f32> = (drawing.lines.iter())
            .flat_map(|line| {
                let ends = line.from.into_iter().chain(line.to).map(|x| x as f32);
                let look = [line.width, f32::from(u8::from(line.fades))];
                ends.chain(line.colour).chain(look)
            })
            .collect();
        let lines = self.buffer(&lines, wgpu::BufferUsages::VERTEX);
        let corners: Vec<f32> = (drawing.corners.iter())
            .flat_map(|corner| {
                let placed = corner.at.into_iter().chain(corner.normal);
                placed.map(|x| x as f32).chain(corner.colour)
            })
            .collect();
        let corners = self.buffer(&corners, wgpu::BufferUsages::VERTEX);

        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("draw a Set"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.samples,
                    depth_slice: None,
                    resolve_target: Some(&targets.canvas),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(BACKGROUND),
                        store: wgpu::StoreOp::Discard,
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
                ..Default::default()
            });
            pass.set_bind_group(0, &eye, &[]);
            // First, as what fades is mixed with what is behind it.
            pass.set_pipeline(&self.solids);
            pass.set_vertex_buffer(0, corners.slice(..));
            pass.draw(0..drawing.corners.len() as u32, 0..1);
            pass.set_pipeline(&self.lines);
            pass.set_vertex_buffer(0, lines.slice(..));
            pass.draw(0..6, 0..drawing.lines.len() as u32);
        }
        let target = targets.texture.create_view(&Default::default());
        self.display
            .tonemap(&self.gpu, &mut encoder, &targets.canvas, &target);
        queue.submit([encoder.finish()]);
    }

    fn buffer(&self, floats: &[f32], usage: wgpu::BufferUsages) -> wgpu::Buffer {
        let bytes: Vec<u8> = floats.iter().flat_map(|x| x.to_le_bytes()).collect();
        let buffer = self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("a Set"),
            size: bytes.len() as u64,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.gpu.queue.write_buffer(&buffer, 0, &bytes);
        buffer
    }
}

impl Targets {
    fn new(gpu: &Gpu, width: u32, height: u32) -> Targets {
        let sampled = |label, format| {
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: extent(width, height),
                mip_level_count: 1,
                sample_count: SAMPLES,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            texture.create_view(&Default::default())
        };
        Targets {
            samples: sampled("a Set's samples", CANVAS),
            depth: sampled("a Set's depth", DEPTH),
            canvas: canvas_texture(gpu, width, height),
            texture: display_texture(gpu, width, height),
        }
    }
}
