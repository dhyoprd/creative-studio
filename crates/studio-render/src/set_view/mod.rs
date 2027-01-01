//! A Shot's Set as the Set Viewport shows it (ADR-0011): its virtual camera
//! from outside or through the lens, by core's own evaluator, so that what is
//! shown is what Providers get. It is drawn where it is shown and when it
//! changes: it is no session, and nobody else is sent it.

mod drawing;
mod place;
mod view;

use std::path::PathBuf;
use std::sync::Arc;

use studio_core::{
    BlobHash, ColorMeta, ColorRange, Format, Frame, MediaSpec, PixelFormat, Rational, ResolvedSet,
    SetItemId,
};

pub use view::{Matrix, Orbit, View};
pub(crate) use view::{after, apply, cross, dot};

use crate::compositor::{CANVAS, check_size, extent};
use crate::display::{Display, canvas_texture, display_texture};
use crate::meshes::{MeshRenderer, Placed};
use crate::preview::read_pixels;
use crate::renderer::{Gpu, RenderError};
use crate::uploads::{State, Wake};
use drawing::Drawing;
use place::{bounds, placed};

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
    /// What there is in the Shot, with its camera.
    pub set: ResolvedSet,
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
            Eye::Lens => View::through(&self.set.camera.at(self.time), self.format),
            Eye::Outside(orbit) => View::outside(orbit, aspect),
        }
    }

    fn drawing(&self, view: &View) -> Drawing {
        let mut drawing = Drawing::new(view);
        if let Eye::Outside(_) = self.eye {
            drawing.path(&self.set.camera);
            drawing.keys(&self.set.camera, self.time, view);
            drawing.camera(&self.set.camera.at(self.time), self.format);
        }
        drawing
    }
}

/// What is to be seen of a Set Piece in a picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PieceState {
    /// Its box, until its Asset is read.
    Waiting,
    Drawn,
    /// Its box, as its Asset can't be drawn, for this reason.
    Refused(String),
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
    meshes: MeshRenderer,
    /// Told when an Asset was read that a picture had to do without.
    wake: Wake,
    targets: Option<Targets>,
    drawn: Option<Drawn>,
}

/// The last picture.
struct Drawn {
    view: SetView,
    pieces: Vec<(SetItemId, PieceState)>,
    /// Kept for as long as they are shown.
    _meshes: Vec<Placed>,
}

/// What a picture of one size is drawn into.
struct Targets {
    samples: wgpu::TextureView,
    depth: wgpu::TextureView,
    canvas: wgpu::TextureView,
    texture: wgpu::Texture,
}

impl SetRenderer {
    /// `wake` is called, on a thread of its own, whenever a picture that had to do
    /// without an Asset can be drawn again with it.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Result<SetRenderer, RenderError> {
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
            meshes: MeshRenderer::new(&gpu, SAMPLES, DEPTH),
            wake: Arc::new(wake),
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
    /// something else has. `file` says where the bytes of an Asset are, once that
    /// is known.
    pub fn draw(
        &mut self,
        shown: &SetView,
        size: (u32, u32),
        file: impl Fn(&BlobHash) -> Option<PathBuf>,
    ) -> Result<&wgpu::Texture, RenderError> {
        let (width, height) = size;
        let fits = |targets: &Targets| (targets.texture.width(), targets.texture.height()) == size;
        if !self.targets.as_ref().is_some_and(fits) {
            check_size(&self.gpu, width, height)?;
            self.targets = Some(Targets::new(&self.gpu, width, height));
            self.drawn = None;
        }
        let targets = self.targets.as_ref().expect("they were just made");
        let (pieces, meshes) = self.pieces(shown, file);
        let is_drawn = |drawn: &Drawn| drawn.view == *shown && drawn.pieces == pieces;
        if !self.drawn.as_ref().is_some_and(is_drawn) {
            self.paint(shown, &pieces, &meshes, targets);
            self.drawn = Some(Drawn {
                view: shown.clone(),
                pieces,
                _meshes: meshes,
            });
        }
        Ok(&targets.texture)
    }

    /// What is to be seen of each Set Piece in the last picture.
    pub fn drawn(&self) -> &[(SetItemId, PieceState)] {
        self.drawn.as_ref().map_or(&[], |drawn| &drawn.pieces)
    }

    /// What can be drawn now of each Set Piece of `shown`, and the meshes of those
    /// that are there.
    fn pieces(
        &self,
        shown: &SetView,
        file: impl Fn(&BlobHash) -> Option<PathBuf>,
    ) -> (Vec<(SetItemId, PieceState)>, Vec<Placed>) {
        let mut meshes = Vec::new();
        let pieces = shown.set.set_pieces.iter().map(|piece| {
            let blob = piece.media.blob;
            let state = match (&piece.media.spec, file(&blob)) {
                (MediaSpec::Splat(_), _) => {
                    PieceState::Refused("splats can't be shown yet".to_owned())
                }
                (_, None) => PieceState::Waiting,
                (_, Some(file)) => match self.gpu.meshes.look(blob, &file, &self.wake) {
                    State::Waiting => PieceState::Waiting,
                    State::Refused(why) => PieceState::Refused(why.to_string()),
                    State::Ready(mesh) => {
                        let place = placed(piece);
                        meshes.push(Placed { mesh, place });
                        PieceState::Drawn
                    }
                },
            };
            (piece.piece.id, state)
        });
        (pieces.collect(), meshes)
    }

    /// The last picture, as the texture holds it: `Rgba8`, encoded for an SDR
    /// display.
    pub fn read_back(&self) -> Option<Frame> {
        let texture = &self.targets.as_ref()?.texture;
        Some(Frame {
            pts: self.drawn.as_ref()?.view.time,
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

    fn paint(
        &self,
        shown: &SetView,
        pieces: &[(SetItemId, PieceState)],
        meshes: &[Placed],
        targets: &Targets,
    ) {
        let Gpu { device, queue, .. } = &*self.gpu;
        let (width, height) = (targets.texture.width(), targets.texture.height());
        let view = shown.view(f64::from(width) / f64::from(height));
        let mut drawing = shown.drawing(&view);
        for (piece, (_, state)) in shown.set.set_pieces.iter().zip(pieces) {
            if *state != PieceState::Drawn {
                let is_refused = *state != PieceState::Waiting;
                drawing.stand_in(bounds(piece), &placed(piece), is_refused);
            }
        }
        let meshes = self.meshes.prepare(&self.gpu, &view, meshes);

        let to_clip = view::after(&view.to_clip(), &view.to_eye());
        let middle = drawing.middle.map(|x| x as f32);
        let eye = to_clip
            .iter()
            .flatten()
            .map(|&x| x as f32)
            .chain(middle)
            .chain([GRID_SEEN, width as f32, height as f32, 0.0, 0.0]);
        let eye = self.gpu.buffer(eye, wgpu::BufferUsages::UNIFORM);
        let eye = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("eye"),
            layout: &self.eye,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: eye.as_entire_binding(),
            }],
        });
        let lines = drawing.lines.iter().flat_map(|line| {
            let ends = line.from.into_iter().chain(line.to).map(|x| x as f32);
            let look = [line.width, f32::from(u8::from(line.fades))];
            ends.chain(line.colour).chain(look)
        });
        let lines = self.gpu.buffer(lines, wgpu::BufferUsages::VERTEX);
        let corners = drawing.corners.iter().flat_map(|corner| {
            let placed = corner.at.into_iter().chain(corner.normal);
            placed.map(|x| x as f32).chain(corner.colour)
        });
        let corners = self.gpu.buffer(corners, wgpu::BufferUsages::VERTEX);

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
            // What nothing is seen through first, as what fades is mixed with what
            // is behind it.
            meshes.draw_solid(&mut pass);
            pass.set_bind_group(0, &eye, &[]);
            pass.set_pipeline(&self.solids);
            pass.set_vertex_buffer(0, corners.slice(..));
            pass.draw(0..drawing.corners.len() as u32, 0..1);
            pass.set_pipeline(&self.lines);
            pass.set_vertex_buffer(0, lines.slice(..));
            pass.draw(0..6, 0..drawing.lines.len() as u32);
            meshes.draw_see_through(&mut pass);
        }
        let target = targets.texture.create_view(&Default::default());
        self.display
            .tonemap(&self.gpu, &mut encoder, &targets.canvas, &target);
        queue.submit([encoder.finish()]);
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
