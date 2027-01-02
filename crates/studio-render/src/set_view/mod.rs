//! A Shot's Set as the Set Viewport shows it (ADR-0011): its virtual camera
//! from outside or through the lens, by core's own evaluator, so that what is
//! shown is what Providers get. It is drawn where it is shown and when it
//! changes: it is no session, and nobody else is sent it.

mod asset_picture;
mod drawing;
mod pick;
mod place;

use std::path::PathBuf;
use std::sync::Arc;

use studio_core::{
    BlobHash, ColorMeta, ColorRange, Format, Frame, MediaReader, MediaSpec, PixelFormat, Rational,
    ResolvedSet, ResolvedSetPiece, SetItemId,
};

use crate::compositor::{CANVAS, check_size, extent};
use crate::display::{Display, canvas_texture, display_texture};
use crate::light::Lighting;
use crate::meshes::{MeshRenderer, Placed};
use crate::preview::read_pixels;
use crate::renderer::{Gpu, RenderError};
use crate::sky::{Sky, SkyMaker};
use crate::uploads::{State, Uploads, Wake};
use crate::view::{Orbit, View, after};
pub use asset_picture::{AssetPicture, Pictured};
use drawing::Drawing;
pub use pick::{Target, light_position};
use place::{bounds, placed, spec_bounds};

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
/// How much of the GPU's memory panoramas may take, in bytes, as long as they aren't
/// all shown at once.
const MAX_SKIES: u64 = 1 << 28;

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
    /// What is marked in it.
    pub selected: Option<SetItemId>,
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
            for light in &self.set.lights {
                drawing.light(light, view, self.selected == Some(light.id));
            }
        }
        drawing
    }
}

/// What is to be seen of something in a picture that is read from an Asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrawState {
    /// Nothing yet, but the box of a Set Piece, until its Asset is read.
    Waiting,
    Drawn,
    /// The same, as its Asset can't be shown, for this reason. It may be tried
    /// again.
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
    /// The same for lines that fade, which cover nothing that is drawn later.
    faint_lines: wgpu::RenderPipeline,
    solids: wgpu::RenderPipeline,
    eye: wgpu::BindGroupLayout,
    lighting: Lighting,
    meshes: MeshRenderer,
    /// The pictures of environments, by their bytes.
    skies: Arc<Uploads<Sky>>,
    /// Told when an Asset was read that a picture had to do without.
    wake: Wake,
    targets: Option<Targets>,
    drawn: Option<Drawn>,
}

/// The last picture.
struct Drawn {
    view: SetView,
    /// Of each Set Piece in the view, in the same order.
    pieces: Vec<DrawState>,
    environment: Option<DrawState>,
    /// Kept for as long as they are shown.
    held: Held,
}

/// What of a Set is on the GPU for a picture.
struct Held {
    /// Of each Set Piece that is drawn, in the same order.
    meshes: Vec<Placed>,
    sky: Option<Arc<Sky>>,
}

/// What a picture of one size is drawn into.
struct Targets {
    samples: wgpu::TextureView,
    depth: wgpu::TextureView,
    canvas: wgpu::TextureView,
    texture: wgpu::Texture,
}

impl SetRenderer {
    /// `media` reads the pictures of environments. `wake` is called, on a thread of
    /// its own, whenever a picture that had to do without an Asset can be drawn
    /// again with it.
    pub fn new(
        media: Arc<dyn MediaReader>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<SetRenderer, RenderError> {
        let gpu = Gpu::shared(None)?;
        let device = &gpu.device;
        let shader = device.create_shader_module(wgpu::include_wgsl!("set.wgsl"));
        let eye = gpu.uniform_layout("eye");
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("a Set"),
            bind_group_layouts: &[Some(&eye)],
            immediate_size: 0,
        });
        let pipeline = |[vertex, fragment]: [&str; 2],
                        covers,
                        step_mode,
                        attributes: &[wgpu::VertexAttribute]| {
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
                    depth_write_enabled: Some(covers),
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
        let lines = |covers| {
            pipeline(
                ["line", "paint_line"],
                covers,
                wgpu::VertexStepMode::Instance,
                &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x3, 3 => Float32x2],
            )
        };
        let solids = pipeline(
            ["solid", "paint_solid"],
            true,
            wgpu::VertexStepMode::Vertex,
            &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x3],
        );
        let lighting = Lighting::new(&gpu, SAMPLES, DEPTH);
        let skies = SkyMaker::new(gpu.clone());
        Ok(SetRenderer {
            display: Display::new(device),
            meshes: MeshRenderer::new(&gpu, &lighting, SAMPLES, DEPTH),
            skies: Uploads::new(MAX_SKIES, move |file| skies.read(&*media, file)),
            lighting,
            wake: Arc::new(wake),
            lines: lines(true),
            faint_lines: lines(false),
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
    /// is known, or why nobody will know.
    pub fn draw(
        &mut self,
        shown: &SetView,
        size: (u32, u32),
        file: impl Fn(&BlobHash) -> Option<Result<PathBuf, String>>,
    ) -> Result<&wgpu::Texture, RenderError> {
        let (width, height) = size;
        let fits = |targets: &Targets| (targets.texture.width(), targets.texture.height()) == size;
        if !self.targets.as_ref().is_some_and(fits) {
            check_size(&self.gpu, width, height)?;
            self.targets = Some(Targets::new(&self.gpu, width, height));
            self.drawn = None;
        }
        let targets = self.targets.as_ref().expect("they were just made");
        let (pieces, meshes) = self.pieces(shown, &file);
        let (environment, sky) = self.environment_of(shown, &file);
        let is_drawn = |drawn: &Drawn| {
            drawn.view == *shown && drawn.pieces == pieces && drawn.environment == environment
        };
        if !self.drawn.as_ref().is_some_and(is_drawn) {
            let held = Held { meshes, sky };
            let view = shown.view(f64::from(width) / f64::from(height));
            let mut drawing = shown.drawing(&view);
            for (piece, state) in shown.set.set_pieces.iter().zip(&pieces) {
                let is_selected = shown.selected == Some(piece.piece.id);
                if let Some(colour) = drawing::of_box(state, is_selected) {
                    drawing.a_box(bounds(piece), &placed(piece), colour);
                }
            }
            self.paint(shown, &view, drawing, &held, targets);
            self.drawn = Some(Drawn {
                view: shown.clone(),
                pieces,
                environment,
                held,
            });
            self.make_room();
        }
        Ok(&targets.texture)
    }

    /// The Set Pieces in the last picture, and what is to be seen of each.
    pub fn drawn(&self) -> impl Iterator<Item = (&ResolvedSetPiece, &DrawState)> {
        let drawn = self.drawn.iter();
        drawn.flat_map(|drawn| drawn.view.set.set_pieces.iter().zip(&drawn.pieces))
    }

    /// Forgets the last picture, as nobody looks at it, and holds nothing for it.
    pub fn clear(&mut self) {
        if self.drawn.take().is_some() {
            self.make_room();
        }
    }

    fn make_room(&self) {
        self.gpu.meshes.make_room();
        self.skies.make_room();
    }

    /// What is to be seen of the picture of the environment in the last picture, if
    /// it has one.
    pub fn environment(&self) -> Option<&DrawState> {
        self.drawn.as_ref()?.environment.as_ref()
    }

    /// What there is now of the picture of the environment of `shown`, if it has one.
    fn environment_of(
        &self,
        shown: &SetView,
        file: impl Fn(&BlobHash) -> Option<Result<PathBuf, String>>,
    ) -> (Option<DrawState>, Option<Arc<Sky>>) {
        let environment = shown.set.environment.as_ref();
        let Some(media) = environment.and_then(|environment| environment.media.as_ref()) else {
            return (None, None);
        };
        let (state, sky) = look(&self.skies, media.blob, file(&media.blob), &self.wake);
        (Some(state), sky)
    }

    /// What can be drawn now of each Set Piece of `shown`, and the meshes of those
    /// that are there.
    fn pieces(
        &self,
        shown: &SetView,
        file: impl Fn(&BlobHash) -> Option<Result<PathBuf, String>>,
    ) -> (Vec<DrawState>, Vec<Placed>) {
        let mut meshes = Vec::new();
        let pieces = shown.set.set_pieces.iter().map(|piece| {
            if let MediaSpec::Splat(_) = piece.media.spec {
                return DrawState::Refused("splats can't be shown yet".to_owned());
            }
            let blob = piece.media.blob;
            let (state, mesh) = look(&self.gpu.meshes, blob, file(&blob), &self.wake);
            let place = placed(piece);
            meshes.extend(mesh.map(|mesh| Placed { mesh, place }));
            state
        });
        (pieces.collect(), meshes)
    }

    /// The last picture, as the texture holds it: `Rgba8`, encoded for an SDR
    /// display.
    pub fn read_back(&self) -> Option<Frame> {
        let texture = &self.targets.as_ref()?.texture;
        let pts = self.drawn.as_ref()?.view.time;
        Some(Frame {
            pts,
            ..self.read(texture)?
        })
    }

    /// What a texture of a picture holds, as [`SetRenderer::read_back`] gives it.
    pub fn read(&self, texture: &wgpu::Texture) -> Option<Frame> {
        Some(Frame {
            pts: Rational::ZERO,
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

    /// Draws `shown`, which is seen as `view` says, with `drawing` in it.
    fn paint(
        &self,
        shown: &SetView,
        view: &View,
        mut drawing: Drawing,
        held: &Held,
        targets: &Targets,
    ) {
        let Gpu { device, queue, .. } = &*self.gpu;
        let (width, height) = (targets.texture.width(), targets.texture.height());
        let sky = held.sky.as_deref();
        let lit = (self.lighting).prepare(&self.gpu, &shown.set, sky, view, height);
        let meshes = (self.meshes).prepare(&self.gpu, view, &held.meshes, &lit);

        let to_clip = after(&view.to_clip(), &view.to_eye());
        let middle = drawing.middle.map(|x| x as f32);
        let eye = to_clip
            .iter()
            .flatten()
            .map(|&x| x as f32)
            .chain(middle)
            .chain([GRID_SEEN, width as f32, height as f32, 0.0, 0.0]);
        let eye = self.gpu.uniform("eye", &self.eye, eye);
        drawing.lines.sort_by_key(|line| !line.fades);
        let faint = drawing.lines.partition_point(|line| line.fades) as u32;
        let lines = drawing.lines.iter().flat_map(|line| {
            let ends = line.from.into_iter().chain(line.to).map(|x| x as f32);
            let look = [line.width, f32::from(u8::from(line.fades))];
            ends.chain(line.colour).chain(look)
        });
        let lines = self.gpu.buffer("lines", lines, wgpu::BufferUsages::VERTEX);
        let corners = drawing.corners.iter().flat_map(|corner| {
            let placed = corner.at.into_iter().chain(corner.normal);
            placed.map(|x| x as f32).chain(corner.colour)
        });
        let corners = self
            .gpu
            .buffer("solids", corners, wgpu::BufferUsages::VERTEX);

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
            // Nothing of an empty buffer can be set.
            if !drawing.corners.is_empty() {
                pass.set_bind_group(0, &eye, &[]);
                pass.set_pipeline(&self.solids);
                pass.set_vertex_buffer(0, corners.slice(..));
                pass.draw(0..drawing.corners.len() as u32, 0..1);
            }
            self.lighting.draw_behind(&mut pass, &lit);
            if !drawing.lines.is_empty() {
                pass.set_bind_group(0, &eye, &[]);
                pass.set_vertex_buffer(0, lines.slice(..));
                pass.set_pipeline(&self.faint_lines);
                pass.draw(0..6, 0..faint);
                pass.set_pipeline(&self.lines);
                pass.draw(0..6, faint..drawing.lines.len() as u32);
            }
            meshes.draw_see_through(&mut pass);
        }
        let target = targets.texture.create_view(&Default::default());
        self.display
            .tonemap(&self.gpu, &mut encoder, &targets.canvas, &target);
        queue.submit([encoder.finish()]);
    }
}

/// What `uploads` has of `blob`, whose bytes are where `file` says, and how that
/// shows.
fn look<T: Send + Sync + 'static>(
    uploads: &Arc<Uploads<T>>,
    blob: BlobHash,
    file: Option<Result<PathBuf, String>>,
    wake: &Wake,
) -> (DrawState, Option<Arc<T>>) {
    match file {
        None => (DrawState::Waiting, None),
        Some(Err(why)) => (DrawState::Refused(why), None),
        Some(Ok(file)) => match uploads.look(blob, &file, wake) {
            State::Waiting => (DrawState::Waiting, None),
            State::Refused(why) => (DrawState::Refused(why.to_string()), None),
            State::Ready(upload) => (DrawState::Drawn, Some(upload)),
        },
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
