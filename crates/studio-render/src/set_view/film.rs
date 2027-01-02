//! A Set as its virtual camera films it, for maps: nothing in it but what stands
//! there, and every pixel of one thing only.

use std::path::PathBuf;
use std::sync::Arc;

use studio_core::{BlobHash, CameraPath, Format, MediaSpec, Rational, ResolvedSet};

use super::DEPTH;
use super::place::placed;
use crate::compositor::{check_size, extent};
use crate::meshes::{GpuMesh, MapRenderer, NEARNESS};
use crate::preview::read_pixels;
use crate::renderer::{Gpu, RenderError};
use crate::uploads::{Placed, made};
use crate::view::View;

/// Why a Set can't be filmed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FilmError {
    #[error(transparent)]
    Render(#[from] RenderError),
    /// A Set Piece can't be drawn, and a picture without it would be wrong.
    #[error("the Set Piece {name:?} can't be drawn: {reason}")]
    SetPiece { name: String, reason: String },
    /// Nobody waits for it any more.
    #[error("cancelled")]
    Cancelled,
}

/// A Set that is filmed by its virtual camera, one picture after the other. All of it
/// stays on the GPU for that long.
pub struct SetFilm {
    gpu: Arc<Gpu>,
    camera: CameraPath,
    size: Format,
    maps: MapRenderer,
    meshes: Vec<Placed<GpuMesh>>,
    nearness: wgpu::Texture,
    depth: wgpu::TextureView,
}

impl SetFilm {
    /// Gets `set` ready to be filmed in pictures of `size`. `file` says where the
    /// bytes of an Asset are. It takes as long as reading them does, and stops once
    /// `goes_on` says no.
    pub fn open(
        set: &ResolvedSet,
        size: Format,
        file: impl Fn(&BlobHash) -> PathBuf,
        goes_on: impl Fn() -> bool,
    ) -> Result<SetFilm, FilmError> {
        let gpu = Gpu::shared(None)?;
        let (width, height) = (size.width(), size.height());
        check_size(&gpu, width, height)?;
        let mut meshes = Vec::new();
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
            meshes.push(Placed {
                upload: upload.map_err(|why| refused(why.to_string()))?,
                place: placed(piece),
            });
        }
        let texture = |label, format, usage| {
            gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: extent(width, height),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | usage,
                view_formats: &[],
            })
        };
        let targets = made(&gpu.device, || {
            (
                texture("how near", NEARNESS, wgpu::TextureUsages::COPY_SRC),
                texture("a map's depth", DEPTH, wgpu::TextureUsages::empty()),
            )
        });
        let (nearness, depth) = targets.map_err(|_| RenderError::Unsupported {
            reason: format!("the GPU has no memory left for a {width}x{height} picture"),
        })?;
        Ok(SetFilm {
            camera: set.camera.clone(),
            size,
            maps: MapRenderer::new(&gpu, DEPTH),
            meshes,
            nearness,
            depth: depth.create_view(&Default::default()),
            gpu,
        })
    }

    /// How near what is seen at `time`, in seconds, is: for each pixel, row by row, one
    /// over how many metres away it is along the camera's axis, and 0 where nothing is.
    pub fn nearness(&self, time: Rational) -> Result<Vec<f32>, RenderError> {
        let view = View::through(&self.camera.at(time), self.size);
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let nearness = self.nearness.create_view(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("map a Set"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &nearness,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        self.maps.draw(&self.gpu, &mut pass, &view, &self.meshes);
        drop(pass);
        self.gpu.queue.submit([encoder.finish()]);
        let pixels = read_pixels(&self.gpu, &self.nearness);
        let pixels = pixels.ok_or_else(|| RenderError::Unsupported {
            reason: "the GPU gave no picture back".to_owned(),
        })?;
        let pixels = pixels.as_chunks().0.iter();
        Ok(pixels.map(|pixel| f32::from_le_bytes(*pixel)).collect())
    }
}

impl Drop for SetFilm {
    /// Lets go of what it held on to, if that is too much now.
    fn drop(&mut self) {
        self.meshes.clear();
        self.gpu.meshes.make_room();
    }
}
