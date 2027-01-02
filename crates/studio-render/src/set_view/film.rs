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
use crate::meshes::{FLAT_MAP, GpuMesh, MapRenderer, MeshRenderer, NEARNESS, set_piece_id_color};
use crate::preview::read_pixels;
use crate::renderer::{Gpu, RenderError};
use crate::sky::Sky;
use crate::splats::{Layer, PlacedSplats, SplatMaps, SplatRenderer};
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

/// Targets for the hard-edge map passes (1 sample per pixel).
struct MapTargets {
    maps: MapRenderer,
    /// Every map takes this one if there are splats, as it says which of them are
    /// before the meshes.
    nearness: Option<wgpu::Texture>,
    flat: Option<wgpu::Texture>,
    depth: wgpu::TextureView,
    splats: Option<SplatMaps>,
}

/// One of the hard-edge maps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Map {
    Nearness,
    Normals,
    Ids,
}

/// Targets and pipelines for the shaded SDR guide pass (4x MSAA, matching the
/// Set Viewport).
struct GuideTargets {
    display: Display,
    lighting: Lighting,
    meshes: MeshRenderer,
    /// What splats are drawn into, if there are any.
    layer: Option<Layer>,
    skies: Option<Arc<Uploads<Sky>>>,
    sky: Option<Arc<Sky>>,
    samples: wgpu::TextureView,
    depth: wgpu::TextureView,
    canvas: wgpu::TextureView,
    texture: wgpu::Texture,
}

impl GuideTargets {
    /// One of the passes that draw the samples of a guide. The last makes its pixels of
    /// them.
    fn pass<'a>(
        &self,
        encoder: &'a mut wgpu::CommandEncoder,
        is_first: bool,
        is_last: bool,
    ) -> wgpu::RenderPass<'a> {
        let store = match is_last {
            true => wgpu::StoreOp::Discard,
            false => wgpu::StoreOp::Store,
        };
        let (color, depth) = match is_first {
            true => (wgpu::LoadOp::Clear(BACKGROUND), wgpu::LoadOp::Clear(1.0)),
            false => (wgpu::LoadOp::Load, wgpu::LoadOp::Load),
        };
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("film a Set: guide"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.samples,
                depth_slice: None,
                resolve_target: is_last.then_some(&self.canvas),
                ops: wgpu::Operations { load: color, store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth,
                depth_ops: Some(wgpu::Operations { load: depth, store }),
                stencil_ops: None,
            }),
            ..Default::default()
        })
    }
}

/// Meshes prepared for filming, keeping each mesh paired with its flat ID colour.
#[derive(Default)]
struct FilmedMeshes {
    placed: Vec<Placed<GpuMesh>>,
    id_colors: Vec<[f32; 4]>,
}

impl FilmedMeshes {
    fn push(&mut self, placed: Placed<GpuMesh>, id: SetItemId) {
        self.placed.push(placed);
        self.id_colors.push(id_color(id));
    }

    fn clear(&mut self) {
        self.placed.clear();
        self.id_colors.clear();
    }
}

/// [`set_piece_id_color`] as shaders have it.
fn id_color(id: SetItemId) -> [f32; 4] {
    let [r, g, b] = set_piece_id_color(id).map(|part| f32::from(part) / 255.0);
    [r, g, b, 1.0]
}

/// A Set that is filmed by its virtual camera, one picture after the other. All of it
/// stays on the GPU for that long.
pub struct SetFilm {
    gpu: Arc<Gpu>,
    set: ResolvedSet,
    size: Format,
    meshes: FilmedMeshes,
    splat_renderer: SplatRenderer,
    splats: PlacedSplats,
    /// The colour of each of them in the map of IDs.
    splat_colors: Vec<[f32; 4]>,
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
        let splat_renderer = SplatRenderer::new(&gpu, SAMPLES, DEPTH);
        SetFilm::open_with(splat_renderer, set, size, passes, media, file, goes_on)
    }

    fn open_with(
        splat_renderer: SplatRenderer,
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
        let mut meshes = FilmedMeshes::default();
        let (mut splats, mut splat_pieces) = (Vec::new(), Vec::new());
        for piece in &set.set_pieces {
            let refused = |reason: String| FilmError::SetPiece {
                name: piece.piece.name.clone(),
                reason,
            };
            let blob = piece.media.blob;
            if let MediaSpec::Splat(_) = piece.media.spec {
                let upload = gpu.splats.wait(blob, &file(&blob), &goes_on);
                let upload = upload.ok_or(FilmError::Cancelled)?;
                splats.push(Placed {
                    upload: upload.map_err(|why| refused(why.to_string()))?,
                    place: placed(piece),
                });
                splat_pieces.push(&piece.piece);
                continue;
            }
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
        let (splats, refusals) = splat_renderer.together(&gpu, splats);
        for (piece, refusal) in splat_pieces.iter().zip(refusals) {
            if let Some(why) = refusal {
                return Err(FilmError::SetPiece {
                    name: piece.name.clone(),
                    reason: why.to_string(),
                });
            }
        }
        let has_splats = !splat_pieces.is_empty();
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
            let targets = made(&gpu.device, || {
                let nearness = (passes.depth || has_splats).then(|| {
                    let usage =
                        wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::TEXTURE_BINDING;
                    texture("how near", NEARNESS, 1, usage)
                });
                let flat = passes
                    .any_flat_map()
                    .then(|| texture("flat map", FLAT_MAP, 1, wgpu::TextureUsages::COPY_SRC));
                let depth = texture("a map's depth", DEPTH, 1, wgpu::TextureUsages::empty());
                (nearness, flat, depth)
            })
            .map_err(no_memory)?;
            let near = targets.0.as_ref().filter(|_| has_splats);
            let splats = near.map(|near| {
                let near = near.create_view(&Default::default());
                SplatMaps::new(&gpu, &splat_renderer, (width, height), &near)
            });
            Some(MapTargets {
                maps: MapRenderer::new(&gpu, DEPTH),
                nearness: targets.0,
                flat: targets.1,
                depth: targets.2.create_view(&Default::default()),
                splats: splats.transpose().map_err(no_memory)?,
            })
        } else {
            None
        };
        let guide_targets = if passes.guide {
            if !goes_on() {
                return Err(FilmError::Cancelled);
            }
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
                let depth = depth.create_view(&Default::default());
                let layer = has_splats.then(|| splat_renderer.layer(&gpu, (width, height), &depth));
                let canvas = canvas_texture(&gpu, width, height);
                let display_tex = display_texture(&gpu, width, height);
                (samples, (depth, layer), canvas, display_tex)
            })
            .map_err(no_memory)?;
            let (depth, layer) = targets.1;
            let lighting = Lighting::new(&gpu, SAMPLES, DEPTH);
            let meshes = MeshRenderer::new(&gpu, &lighting, &splat_renderer, SAMPLES, DEPTH);
            Some(GuideTargets {
                display: Display::new(&gpu.device),
                lighting,
                meshes,
                layer,
                skies,
                sky,
                samples: targets.0.create_view(&Default::default()),
                depth,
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
            splat_renderer,
            splats,
            splat_colors: splat_pieces
                .iter()
                .map(|piece| id_color(piece.id))
                .collect(),
            map_targets,
            guide_targets,
            gpu,
        })
    }

    /// How near what is seen at `time`, in seconds, is: for each pixel, row by row, one
    /// over how many metres away it is along the camera's axis, and 0 where nothing is.
    pub fn nearness(&self, time: Rational) -> Result<Vec<f32>, RenderError> {
        let pixels = self.map(time, Map::Nearness)?;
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
        let (width, height) = (self.size.width(), self.size.height());
        let lit =
            targets
                .lighting
                .prepare(&self.gpu, &self.set, targets.sky.as_deref(), &view, height);
        let meshes = targets
            .meshes
            .prepare(&self.gpu, &view, &self.meshes.placed, &lit);
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let splats = (self.splat_renderer).prepare(&self.gpu, &view, (width, height), &self.splats);
        let splats = splats.zip(targets.layer.as_ref());
        {
            let mut pass = targets.pass(&mut encoder, true, splats.is_none());
            meshes.draw_solid(&mut pass);
            targets.lighting.draw_behind(&mut pass, &lit);
            if splats.is_none() {
                meshes.draw_see_through(&mut pass, self.splat_renderer.nothing());
            }
        }
        if let Some((splats, layer)) = splats {
            splats.draw(&mut encoder, layer, &targets.samples);
            let mut pass = targets.pass(&mut encoder, false, true);
            meshes.draw_see_through(&mut pass, layer.among());
        }
        let target = targets.texture.create_view(&Default::default());
        targets
            .display
            .tonemap(&self.gpu, &mut encoder, &targets.canvas, &target);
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
        Ok(rgba_to_rgb(&self.map(time, Map::Normals)?))
    }

    /// Flat per-Set-Piece ID colours at `time`, with hard edges and black `(0, 0, 0)`
    /// where nothing is. Tightly packed `Rgb8` bytes.
    pub fn ids(&self, time: Rational) -> Result<Vec<u8>, RenderError> {
        Ok(rgba_to_rgb(&self.map(time, Map::Ids)?))
    }

    /// The pixels of `map` at `time`, row by row.
    fn map(&self, time: Rational, map: Map) -> Result<Vec<u8>, RenderError> {
        let unprepared = || RenderError::Unsupported {
            reason: format!("the pass for {map:?} was not prepared"),
        };
        let targets = self.map_targets.as_ref().ok_or_else(unprepared)?;
        let target = match map {
            Map::Nearness => &targets.nearness,
            Map::Normals | Map::Ids => &targets.flat,
        };
        let target = target.as_ref().ok_or_else(unprepared)?;
        let target_view = target.create_view(&Default::default());
        let gpu = &*self.gpu;
        let view = View::through(&self.set.camera.at(time), self.size);
        let size = (self.size.width(), self.size.height());
        let seen = (self.splat_renderer).prepare(gpu, &view, size, &self.splats);
        let splats = targets.splats.as_ref().zip(seen);
        if let (Some((splats, seen)), Some(near)) = (&splats, &targets.nearness) {
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            let near = near.create_view(&Default::default());
            self.draw_meshes(&mut encoder, targets, &near, &view, Map::Nearness);
            gpu.queue.submit([encoder.finish()]);
            splats.find(gpu, seen, &targets.depth);
        }
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        self.draw_meshes(&mut encoder, targets, &target_view, &view, map);
        if let Some((splats, seen)) = &splats {
            match map {
                Map::Nearness => splats.lay_nearness(&mut encoder, seen, &target_view),
                Map::Normals => splats.lay_normals(&mut encoder, seen, &target_view),
                Map::Ids => {
                    let placed = (seen, &self.splats);
                    splats.lay_ids(gpu, &mut encoder, placed, &self.splat_colors, &target_view);
                }
            }
        }
        gpu.queue.submit([encoder.finish()]);
        read_pixels(gpu, target).ok_or_else(|| RenderError::Unsupported {
            reason: "the GPU gave no picture back".to_owned(),
        })
    }

    /// Draws the meshes alone for `map`, and leaves their depth.
    fn draw_meshes(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        targets: &MapTargets,
        target: &wgpu::TextureView,
        view: &View,
        map: Map,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("map a Set"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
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
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        let (maps, gpu) = (&targets.maps, &*self.gpu);
        let FilmedMeshes { placed, id_colors } = &self.meshes;
        match map {
            Map::Nearness => maps.draw_nearness(gpu, &mut pass, view, placed),
            Map::Normals => maps.draw_normals(gpu, &mut pass, view, placed),
            Map::Ids => maps.draw_ids(gpu, &mut pass, view, placed, id_colors),
        }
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
        self.splats = PlacedSplats::default();
        self.gpu.meshes.make_room();
        self.gpu.splats.make_room();
        if let Some(guide) = &mut self.guide_targets {
            guide.sky = None;
            if let Some(skies) = &guide.skies {
                skies.make_room();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use studio_core::{
        AssetId, BlobHash, BoundingBox, Camera, CameraKey, CameraPath, Correction, Format,
        MediaRef, MediaSpec, Millionths, Rational, ResolvedSet, ResolvedSetPiece, SetItemId,
        SetPiece, SplatSpec, Transform,
    };

    use super::*;
    use crate::uploads::UploadError;

    #[test]
    fn a_set_with_more_splats_than_the_gpu_takes_is_not_filmed_without_them() {
        let fixture =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../studio-3d/tests/fixtures/splat.ply");
        let bytes = std::fs::read(&fixture).unwrap();
        let blob = BlobHash::of(&bytes);
        let piece = ResolvedSetPiece {
            piece: SetPiece {
                id: SetItemId(1),
                name: "Cloud".to_owned(),
                asset: AssetId(1),
                transform: Transform::default(),
            },
            media: MediaRef {
                blob,
                spec: MediaSpec::Splat(SplatSpec {
                    gaussians: 5,
                    degree: 0,
                    bounds: BoundingBox {
                        from: [Millionths::new(-1.0).unwrap(); 3],
                        to: [Millionths::ONE; 3],
                    },
                    upright: Default::default(),
                }),
            },
            correction: Correction::default(),
        };
        let set = ResolvedSet {
            camera: CameraPath::new(vec![CameraKey {
                time: Rational::ZERO,
                camera: Camera::default(),
            }])
            .unwrap(),
            set_pieces: vec![piece],
            lights: Vec::new(),
            environment: None,
        };
        // The file has five.
        let filmed_with = |most| {
            let mut renderer = SplatRenderer::new(&Gpu::shared(None).unwrap(), SAMPLES, DEPTH);
            renderer.limit(most);
            let (size, file) = (Format::new(64, 64).unwrap(), |_: &_| fixture.clone());
            SetFilm::open_with(renderer, &set, size, FilmPasses::ALL, None, file, || true)
        };
        assert!(filmed_with(5).is_ok());
        let Some(FilmError::SetPiece { name, reason }) = filmed_with(4).err() else {
            panic!("it isn't all there");
        };
        assert_eq!(name, "Cloud");
        assert_eq!(reason, UploadError::TooMany { most: 4 }.to_string());
    }
}
