//! A Set as its virtual camera films it, for maps and the shaded guide: nothing in
//! it but what stands there and what surrounds it.

use std::path::PathBuf;
use std::sync::Arc;

use studio_core::{BlobHash, Format, MediaReader, MediaSpec, Rational, ResolvedSet, SetItemId};

use super::place::placed;
use super::{BACKGROUND, DEPTH, SAMPLES};
use crate::compositor::{CANVAS, check_size, extent};
use crate::display::{Display, canvas_texture, display_texture};
use crate::light::Lighting;
use crate::made_once::NotMade;
use crate::meshes::{FLAT_MAP, GpuMesh, MapRenderer, MeshRenderer, NEARNESS, set_piece_id_color};
use crate::preview::read_pixels;
use crate::renderer::{Gpu, RenderError};
use crate::sky::Sky;
use crate::splats::SplatRenderer;
use crate::uploads::{Placed, Uploads, made};
use crate::view::View;

/// Why a Set can't be filmed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FilmError {
    #[error(transparent)]
    Render(#[from] RenderError),
    /// A Set Piece can't be drawn, and a picture without it would be wrong.
    #[error("the Set Piece {name:?} can't be drawn: {reason}")]
    SetPiece { name: String, reason: String },
    /// The Location's environment picture can't be read.
    #[error("the environment picture can't be read: {reason}")]
    Environment { reason: String },
    /// What it is drawn with couldn't be made. The next film has it tried again.
    #[error("the GPU couldn't be made ready to film; try again")]
    NotReady,
    /// Nobody waits for it any more.
    #[error("cancelled")]
    Cancelled,
}

/// Which passes a [`SetFilm`] prepares to draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FilmPasses {
    pub depth: bool,
    pub guide: bool,
    pub normals: bool,
    pub ids: bool,
}

impl FilmPasses {
    /// All four passes.
    pub const ALL: FilmPasses = FilmPasses {
        depth: true,
        guide: true,
        normals: true,
        ids: true,
    };

    /// Only the depth pass.
    pub const DEPTH: FilmPasses = FilmPasses {
        depth: true,
        guide: false,
        normals: false,
        ids: false,
    };

    fn any_flat_map(self) -> bool {
        self.normals || self.ids
    }

    fn any_map(self) -> bool {
        self.depth || self.any_flat_map()
    }
}

/// What any Set is filmed with, whatever its size and passes. A software adapter takes
/// more than a second over the pipelines, so they are made once.
pub(crate) struct FilmTools {
    maps: MapRenderer,
    lighting: Lighting,
    meshes: MeshRenderer,
    /// Required by `MeshRenderer`'s bind group layout; populated when splats
    /// are supported in Render Set passes.
    splats: SplatRenderer,
    display: Display,
}

impl FilmTools {
    fn new(gpu: &Gpu) -> FilmTools {
        let splats = SplatRenderer::new(gpu, SAMPLES, DEPTH);
        let lighting = Lighting::new(gpu, SAMPLES, DEPTH);
        FilmTools {
            maps: MapRenderer::new(gpu, DEPTH),
            meshes: MeshRenderer::new(gpu, &lighting, &splats, SAMPLES, DEPTH),
            display: Display::new(&gpu.device),
            splats,
            lighting,
        }
    }

    /// Those of `gpu`, which are made if this is the first film.
    fn of(gpu: &Arc<Gpu>, goes_on: impl Fn() -> bool) -> Result<Arc<FilmTools>, FilmError> {
        let maker = gpu.clone();
        let tools = gpu.film_tools.wait(move || FilmTools::new(&maker), goes_on);
        tools.map_err(|why| match why {
            NotMade::Stopped => FilmError::Cancelled,
            NotMade::Broken => FilmError::NotReady,
        })
    }
}

/// Targets for the hard-edge map passes (1 sample per pixel).
struct MapTargets {
    nearness: Option<wgpu::Texture>,
    flat: Option<wgpu::Texture>,
    depth: wgpu::TextureView,
}

/// Targets for the shaded SDR guide pass (4x MSAA, matching the Set Viewport).
struct GuideTargets {
    skies: Option<Arc<Uploads<Sky>>>,
    sky: Option<Arc<Sky>>,
    samples: wgpu::TextureView,
    depth: wgpu::TextureView,
    canvas: wgpu::TextureView,
    texture: wgpu::Texture,
}

/// Meshes prepared for filming, keeping each mesh paired with its flat ID colour.
#[derive(Default)]
struct FilmedMeshes {
    placed: Vec<Placed<GpuMesh>>,
    id_colors: Vec<[f32; 4]>,
}

impl FilmedMeshes {
    fn push(&mut self, placed: Placed<GpuMesh>, id: SetItemId) {
        let [r, g, b] = set_piece_id_color(id);
        self.placed.push(placed);
        self.id_colors.push([
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            1.0,
        ]);
    }

    fn clear(&mut self) {
        self.placed.clear();
        self.id_colors.clear();
    }
}

/// Asked before each step that may take long.
fn still_wanted(goes_on: impl Fn() -> bool) -> Result<(), FilmError> {
    goes_on().then_some(()).ok_or(FilmError::Cancelled)
}

/// A Set that is filmed by its virtual camera, one picture after the other. All of it
/// stays on the GPU for that long. A picture that is begun is finished, which may take a
/// busy software adapter a second in full size.
pub struct SetFilm {
    gpu: Arc<Gpu>,
    tools: Arc<FilmTools>,
    set: ResolvedSet,
    size: Format,
    meshes: FilmedMeshes,
    map_targets: Option<MapTargets>,
    guide_targets: Option<GuideTargets>,
}

impl SetFilm {
    /// Gets `set` ready to be filmed in pictures of `size` for `passes`. `file` says
    /// where the bytes of an Asset are. `media` reads the environment panorama when
    /// `passes.guide` is set. Stops once `goes_on` says no.
    pub fn open(
        set: &ResolvedSet,
        size: Format,
        passes: FilmPasses,
        media: Option<Arc<dyn MediaReader>>,
        file: impl Fn(&BlobHash) -> PathBuf,
        goes_on: impl Fn() -> bool,
    ) -> Result<SetFilm, FilmError> {
        let gpu = Gpu::shared(None)?;
        let (width, height) = (size.width(), size.height());
        check_size(&gpu, width, height)?;
        let tools = FilmTools::of(&gpu, &goes_on)?;
        let mut meshes = FilmedMeshes::default();
        for piece in &set.set_pieces {
            let refused = |reason: String| FilmError::SetPiece {
                name: piece.piece.name.clone(),
                reason,
            };
            if let MediaSpec::Splat(_) = piece.media.spec {
                return Err(refused("maps don't show splats yet".to_owned()));
            }
            let blob = piece.media.blob;
            let upload = gpu.meshes.wait(blob, &file(&blob), &goes_on);
            let upload = upload.ok_or(FilmError::Cancelled)?;
            meshes.push(
                Placed {
                    upload: upload.map_err(|why| refused(why.to_string()))?,
                    place: placed(piece),
                },
                piece.piece.id,
            );
        }
        let no_memory = |_| RenderError::Unsupported {
            reason: format!("the GPU has no memory left for a {width}x{height} picture"),
        };
        let texture = |label, format, samples, usage| {
            gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: extent(width, height),
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | usage,
                view_formats: &[],
            })
        };
        let map_targets = if passes.any_map() {
            still_wanted(&goes_on)?;
            let targets = made(&gpu.device, || {
                let nearness = passes
                    .depth
                    .then(|| texture("how near", NEARNESS, 1, wgpu::TextureUsages::COPY_SRC));
                let flat = passes
                    .any_flat_map()
                    .then(|| texture("flat map", FLAT_MAP, 1, wgpu::TextureUsages::COPY_SRC));
                let depth = texture("a map's depth", DEPTH, 1, wgpu::TextureUsages::empty());
                (nearness, flat, depth)
            })
            .map_err(no_memory)?;
            Some(MapTargets {
                nearness: targets.0,
                flat: targets.1,
                depth: targets.2.create_view(&Default::default()),
            })
        } else {
            None
        };
        let guide_targets = if passes.guide {
            still_wanted(&goes_on)?;
            let (skies, sky) = match set.environment.as_ref().and_then(|e| e.media.as_ref()) {
                Some(env_media) => {
                    let reader = media.ok_or_else(|| FilmError::Environment {
                        reason: "no media reader to decode the environment picture".to_owned(),
                    })?;
                    let skies = gpu.skies(reader);
                    let upload = skies
                        .wait(env_media.blob, &file(&env_media.blob), &goes_on)
                        .ok_or(FilmError::Cancelled)?;
                    let sky = upload.map_err(|why| FilmError::Environment {
                        reason: why.to_string(),
                    })?;
                    (Some(skies), Some(sky))
                }
                None => (None, None),
            };
            let targets = made(&gpu.device, || {
                let samples = texture(
                    "a guide's samples",
                    CANVAS,
                    SAMPLES,
                    wgpu::TextureUsages::empty(),
                );
                let depth = texture(
                    "a guide's depth",
                    DEPTH,
                    SAMPLES,
                    wgpu::TextureUsages::TEXTURE_BINDING,
                );
                let canvas = canvas_texture(&gpu, width, height);
                let display_tex = display_texture(&gpu, width, height);
                (samples, depth, canvas, display_tex)
            })
            .map_err(no_memory)?;
            Some(GuideTargets {
                skies,
                sky,
                samples: targets.0.create_view(&Default::default()),
                depth: targets.1.create_view(&Default::default()),
                canvas: targets.2,
                texture: targets.3,
            })
        } else {
            None
        };
        Ok(SetFilm {
            set: set.clone(),
            size,
            meshes,
            map_targets,
            guide_targets,
            tools,
            gpu,
        })
    }

    /// How near what is seen at `time`, in seconds, is: for each pixel, row by row, one
    /// over how many metres away it is along the camera's axis, and 0 where nothing is.
    pub fn nearness(&self, time: Rational) -> Result<Vec<f32>, RenderError> {
        let targets = self
            .map_targets
            .as_ref()
            .ok_or_else(|| RenderError::Unsupported {
                reason: "depth pass was not prepared".to_owned(),
            })?;
        let nearness = targets
            .nearness
            .as_ref()
            .ok_or_else(|| RenderError::Unsupported {
                reason: "depth pass was not prepared".to_owned(),
            })?;
        let pixels = self.render_map(
            time,
            targets,
            nearness,
            "map a Set: depth",
            |maps, gpu, pass, view| {
                maps.draw_nearness(gpu, pass, view, &self.meshes.placed);
            },
        )?;
        let pixels = pixels.as_chunks().0.iter();
        Ok(pixels.map(|pixel| f32::from_le_bytes(*pixel)).collect())
    }

    /// The shaded picture with the environment behind it, as an SDR display shows it:
    /// tightly packed `Rgb8` bytes, matching the Set Viewport through the lens without
    /// grid or handles.
    pub fn guide(&self, time: Rational) -> Result<Vec<u8>, RenderError> {
        let targets = self
            .guide_targets
            .as_ref()
            .ok_or_else(|| RenderError::Unsupported {
                reason: "guide pass was not prepared".to_owned(),
            })?;
        let view = View::through(&self.set.camera.at(time), self.size);
        let height = self.size.height();
        let FilmTools {
            lighting,
            meshes,
            splats,
            display,
            ..
        } = &*self.tools;
        let lit = lighting.prepare(&self.gpu, &self.set, targets.sky.as_deref(), &view, height);
        let meshes = meshes.prepare(&self.gpu, &view, &self.meshes.placed, &lit);
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("film a Set: guide"),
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
            meshes.draw_solid(&mut pass);
            lighting.draw_behind(&mut pass, &lit);
            meshes.draw_see_through(&mut pass, splats.nothing());
        }
        let target = targets.texture.create_view(&Default::default());
        display.tonemap(&self.gpu, &mut encoder, &targets.canvas, &target);
        self.gpu.queue.submit([encoder.finish()]);
        let rgba =
            read_pixels(&self.gpu, &targets.texture).ok_or_else(|| RenderError::Unsupported {
                reason: "the GPU gave no picture back".to_owned(),
            })?;
        Ok(rgba_to_rgb(&rgba))
    }

    /// Surface normals as seen by the camera at `time`: red to the right (+X), green
    /// up (+Y), blue towards the camera (+Z), and black `(0, 0, 0)` where nothing is.
    /// Tightly packed `Rgb8` bytes.
    pub fn normals(&self, time: Rational) -> Result<Vec<u8>, RenderError> {
        self.flat_map(time, "map a Set: normals", |maps, gpu, pass, view| {
            maps.draw_normals(gpu, pass, view, &self.meshes.placed);
        })
    }

    /// Flat per-Set-Piece ID colours at `time`, with hard edges and black `(0, 0, 0)`
    /// where nothing is. Tightly packed `Rgb8` bytes.
    pub fn ids(&self, time: Rational) -> Result<Vec<u8>, RenderError> {
        self.flat_map(time, "map a Set: ids", |maps, gpu, pass, view| {
            maps.draw_ids(gpu, pass, view, &self.meshes.placed, &self.meshes.id_colors);
        })
    }

    fn flat_map(
        &self,
        time: Rational,
        label: &str,
        draw: impl FnOnce(&MapRenderer, &Gpu, &mut wgpu::RenderPass<'_>, &View),
    ) -> Result<Vec<u8>, RenderError> {
        let targets = self
            .map_targets
            .as_ref()
            .ok_or_else(|| RenderError::Unsupported {
                reason: "map pass was not prepared".to_owned(),
            })?;
        let flat = targets
            .flat
            .as_ref()
            .ok_or_else(|| RenderError::Unsupported {
                reason: "map pass was not prepared".to_owned(),
            })?;
        let rgba = self.render_map(time, targets, flat, label, draw)?;
        Ok(rgba_to_rgb(&rgba))
    }

    fn render_map(
        &self,
        time: Rational,
        targets: &MapTargets,
        target: &wgpu::Texture,
        label: &str,
        draw: impl FnOnce(&MapRenderer, &Gpu, &mut wgpu::RenderPass<'_>, &View),
    ) -> Result<Vec<u8>, RenderError> {
        let view = View::through(&self.set.camera.at(time), self.size);
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let color = target.create_view(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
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
            ..Default::default()
        });
        draw(&self.tools.maps, &self.gpu, &mut pass, &view);
        drop(pass);
        self.gpu.queue.submit([encoder.finish()]);
        read_pixels(&self.gpu, target).ok_or_else(|| RenderError::Unsupported {
            reason: "the GPU gave no picture back".to_owned(),
        })
    }
}

fn rgba_to_rgb(rgba: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(rgba.len() / 4 * 3);
    for px in rgba.chunks_exact(4) {
        rgb.extend_from_slice(&px[..3]);
    }
    rgb
}

impl Drop for SetFilm {
    /// Lets go of what it held on to, if that is too much now.
    fn drop(&mut self) {
        self.meshes.clear();
        self.gpu.meshes.make_room();
        if let Some(guide) = &mut self.guide_targets {
            guide.sky = None;
            if let Some(skies) = &guide.skies {
                skies.make_room();
            }
        }
    }
}
