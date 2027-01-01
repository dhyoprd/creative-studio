//! Panoramas as light: what is seen of one, what surfaces of each roughness mirror
//! of it, and how much of its light falls on a surface that faces each way.

use std::f64::consts::PI;
use std::path::Path;
use std::sync::Arc;

use half::f16;
use studio_core::{Frame, FrameRequest, MediaError, MediaReader, PixelFormat};

use crate::compositor::{CANVAS, extent};
use crate::renderer::{Gpu, UNIFORM};
use crate::uploads::{Strips, Taking, UploadError, made};

/// The largest that one is kept, in pixels.
const LARGEST: (u32, u32) = (4096, 2048);
/// How large what a smooth surface mirrors is. Each rougher one has half of it.
const MIRRORED: (u32, u32) = (1024, 512);
/// How many surfaces there are, from the smoothest to the roughest.
const ROUGHNESSES: u32 = 6;
/// How large the light that falls is, which changes slowly, and the picture that it
/// is added up from.
const FALLEN: (u32, u32) = (64, 32);
/// The brightest that a picture on the GPU holds, as `light.wgsl` has it.
const BRIGHTEST: f32 = 60_000.0;

/// A panorama on the GPU.
pub(crate) struct Sky {
    /// In every size.
    pub seen: wgpu::TextureView,
    /// A size for each roughness.
    pub mirrored: wgpu::TextureView,
    pub fallen: wgpu::TextureView,
    /// What to multiply all of them by.
    pub scale: f32,
    /// How high it is, in pixels.
    pub height: u32,
}

impl Sky {
    /// The last size of `mirrored`.
    pub(crate) const ROUGHEST: u32 = ROUGHNESSES - 1;
}

/// Linear light from all directions, row by row from straight above to straight
/// below.
#[derive(Debug, Clone, PartialEq)]
struct Panorama {
    width: u32,
    height: u32,
    light: Vec<[f32; 3]>,
}

/// Of a longer row, which pixels one of a shorter one is made of, and by what share
/// each.
type Shares = (usize, Vec<f32>);

impl Panorama {
    fn of(frame: &Frame) -> Result<Panorama, MediaError> {
        let (width, height) = (frame.width, frame.height);
        let is_whole = frame.data.len() == frame.format.frame_len(width, height);
        if frame.format != PixelFormat::RgbaF32 || !is_whole || width == 0 || height == 0 {
            return Err(MediaError::Decode {
                reason: "it isn't a whole picture in linear light".to_owned(),
            });
        }
        let pixels = frame.data.as_chunks::<4>().0.as_chunks::<4>().0.iter();
        let light = pixels.map(|pixel| {
            let [r, g, b, a] = pixel.map(f32::from_le_bytes);
            // What covers nothing is light that is there all the same. Nothing
            // shines less than not at all.
            let share = if a > 0.0 { a.min(1.0) } else { 1.0 };
            [r, g, b].map(|part| match part * share {
                light if light > 0.0 => light.min(f32::MAX / 1e6),
                _ => 0.0,
            })
        });
        Ok(Panorama {
            width,
            height,
            light: light.collect(),
        })
    }

    /// The same light in a picture of another size.
    fn resized(&self, width: u32, height: u32) -> Panorama {
        let columns = shares(self.width, width, |x| x);
        // Nearer to the poles a row is a smaller part of all directions.
        let rows = shares(self.height, height, |y| {
            -(PI * y / f64::from(self.height)).cos()
        });
        let mixed = |(first, shares): &Shares, pixel: &dyn Fn(usize) -> [f32; 3]| {
            let mut sum = [0.0; 3];
            for (at, share) in (*first..).zip(shares) {
                let light = pixel(at);
                for (sum, light) in sum.iter_mut().zip(light) {
                    *sum += light * share;
                }
            }
            sum
        };
        let old = self.light.chunks(self.width as usize);
        let narrow: Vec<[f32; 3]> = old
            .flat_map(|row| columns.iter().map(|column| mixed(column, &|x| row[x])))
            .collect();
        let width_now = width as usize;
        let light = rows.iter().flat_map(|row| {
            let narrow = &narrow;
            (0..width_now).map(move |x| mixed(row, &|y| narrow[y * width_now + x]))
        });
        Panorama {
            width,
            height,
            light: light.collect(),
        }
    }

    /// Every size of it, down to a pixel.
    fn sizes(self) -> Vec<Panorama> {
        let mut sizes = vec![self];
        while let Some(last) = sizes.last()
            && (last.width, last.height) != (1, 1)
        {
            let next = last.resized((last.width / 2).max(1), (last.height / 2).max(1));
            sizes.push(next);
        }
        sizes
    }

    /// The light that falls on a surface facing each way, as a share of what falls
    /// on one if as much comes from everywhere.
    fn fallen(&self) -> Panorama {
        let from = self.resized(FALLEN.0, FALLEN.1);
        let of_pixel = |index: usize| {
            let (x, y) = (index as u32 % FALLEN.0, index as u32 / FALLEN.0);
            direction(
                (f64::from(x) + 0.5) / f64::from(FALLEN.0),
                (f64::from(y) + 0.5) / f64::from(FALLEN.1),
            )
        };
        let from: Vec<_> = (from.light.iter().enumerate())
            .map(|(index, light)| {
                let (towards, flat) = of_pixel(index);
                (towards.map(|x| x as f32), flat as f32, *light)
            })
            .collect();
        let light = (0..(FALLEN.0 * FALLEN.1) as usize).map(|index| {
            let (normal, _) = of_pixel(index);
            let normal = normal.map(|x| x as f32);
            let (mut sum, mut total) = ([0.0; 3], 0.0);
            for (towards, flat, light) in &from {
                let facing: f32 = normal.iter().zip(towards).map(|(a, b)| a * b).sum();
                let share = facing.max(0.0) * flat;
                total += share;
                for (sum, light) in sum.iter_mut().zip(light) {
                    *sum += light * share;
                }
            }
            sum.map(|sum| if total > 0.0 { sum / total } else { 0.0 })
        });
        Panorama {
            width: FALLEN.0,
            height: FALLEN.1,
            light: light.collect(),
        }
    }

    fn brightest(&self) -> f32 {
        self.light.iter().flatten().copied().fold(0.0, f32::max)
    }

    /// As a texture of [`CANVAS`] holds it, divided by `scale`.
    fn bytes(&self, scale: f32) -> Vec<u8> {
        let pixels = self.light.iter().flat_map(|&[r, g, b]| {
            let light = [r / scale, g / scale, b / scale, 1.0];
            light.map(|part| f16::from_f32(part).to_le_bytes())
        });
        pixels.flatten().collect()
    }
}

/// Towards where a panorama is at these shares of its width and height, as
/// `all_around.wgsl` has it, and how large a pixel there is beside one halfway up.
fn direction(across: f64, down: f64) -> ([f64; 3], f64) {
    let (sin, cos) = ((across - 0.5) * 2.0 * PI).sin_cos();
    let (flat, up) = (down * PI).sin_cos();
    ([flat * sin, up, -flat * cos], flat)
}

/// What each of `to` pixels takes of `from`, where a pixel counts as much as
/// `until` grows over it.
fn shares(from: u32, to: u32, until: impl Fn(f64) -> f64) -> Vec<Shares> {
    let edge = |n: u32| f64::from(n) * f64::from(from) / f64::from(to);
    let shares = (0..to).map(|n| {
        let (begin, end) = (edge(n), edge(n + 1));
        let first = begin.floor();
        let count = (end - first).ceil().max(1.0) as u32;
        let parts = (0..count).filter_map(|at| {
            let at = first + f64::from(at);
            let (left, right) = (at.max(begin), (at + 1.0).min(end));
            (right > left).then(|| until(right) - until(left))
        });
        let parts: Vec<f64> = parts.collect();
        let total: f64 = parts.iter().sum();
        let parts = parts.iter().map(|part| (part / total) as f32).collect();
        (first as usize, parts)
    });
    shares.collect()
}

/// Turns panoramas into what lights a Set.
pub(crate) struct SkyMaker {
    gpu: Arc<Gpu>,
    layout: wgpu::BindGroupLayout,
    mirror: wgpu::RenderPipeline,
    all_around: wgpu::Sampler,
}

impl SkyMaker {
    pub(crate) fn new(gpu: Arc<Gpu>) -> SkyMaker {
        let device = &gpu.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("what is mirrored"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(include_str!("all_around.wgsl"), include_str!("mirror.wgsl")).into(),
            ),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("what is mirrored"),
            entries: &[entry(0, UNIFORM), entry(1, PANORAMA), entry(2, SAMPLER)],
        });
        let pipeline = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("what is mirrored"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let mirror = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("what is mirrored"),
            layout: Some(&pipeline),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("corner"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("mirror"),
                compilation_options: Default::default(),
                targets: &[Some(CANVAS.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        SkyMaker {
            all_around: all_around(device),
            layout,
            mirror,
            gpu,
        }
    }

    /// Reads the panorama in `file` with `media`, and gets all of it ready.
    pub(crate) fn read(
        &self,
        media: &dyn MediaReader,
        file: &Path,
    ) -> Result<Taking<Sky>, UploadError> {
        let most = self.gpu.device.limits().max_texture_dimension_2d;
        let request = FrameRequest {
            max_size: Some((LARGEST.0.min(most), LARGEST.1.min(most))),
            ..FrameRequest::new(PixelFormat::RgbaF32)
        };
        let frame = media.open(file, request)?.next_frame()?;
        let frame = frame.ok_or_else(|| MediaError::Decode {
            reason: "there is no picture in it".to_owned(),
        })?;
        let panorama = Panorama::of(&frame)?;
        // It is as large as all that is made of it.
        drop(frame);
        self.make(panorama)
    }

    fn make(&self, panorama: Panorama) -> Result<Taking<Sky>, UploadError> {
        let Gpu { device, queue, .. } = &*self.gpu;
        // Dim ones too make use of all that it holds.
        let scale = panorama.brightest().max(1e-30) / BRIGHTEST;
        let height = panorama.height;
        let fallen = panorama.fallen();
        let sizes = panorama.sizes();
        let mut strips = Strips::new(device, queue);
        let mut bytes = 0;
        let mut upload = |sizes: &[Panorama]| {
            let texture = self.texture(&sizes[0], sizes.len() as u32)?;
            for (level, size) in (0..).zip(sizes) {
                let pixels = size.bytes(scale);
                bytes += pixels.len() as u64;
                strips.paint(&texture, level, extent(size.width, size.height), &pixels);
            }
            Ok::<_, UploadError>(texture.create_view(&Default::default()))
        };
        let seen = upload(&sizes)?;
        let fallen = upload(&[fallen])?;
        strips.end();
        let mirrored = made(device, || {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("what is mirrored"),
                size: extent(MIRRORED.0, MIRRORED.1),
                mip_level_count: ROUGHNESSES,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: CANVAS,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        })?;
        for level in 0..ROUGHNESSES {
            self.mirror(&seen, &mirrored, level);
            bytes += u64::from(MIRRORED.0 >> level) * u64::from(MIRRORED.1 >> level) * 8;
        }
        let sky = Sky {
            seen,
            mirrored: mirrored.create_view(&Default::default()),
            fallen,
            scale,
            height,
        };
        Ok((sky, bytes))
    }

    fn texture(&self, largest: &Panorama, sizes: u32) -> Result<wgpu::Texture, UploadError> {
        made(&self.gpu.device, || {
            self.gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("a panorama"),
                size: extent(largest.width, largest.height),
                mip_level_count: sizes,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: CANVAS,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        })
    }

    /// Draws into size `level` of `mirrored` what a surface of its roughness has of
    /// `seen`.
    fn mirror(&self, seen: &wgpu::TextureView, mirrored: &wgpu::Texture, level: u32) {
        let device = &self.gpu.device;
        let surface = [
            level as f32 / Sky::ROUGHEST as f32,
            (MIRRORED.0 >> level) as f32,
            (MIRRORED.1 >> level) as f32,
            0.0,
        ];
        let usage = wgpu::BufferUsages::UNIFORM;
        let surface = (self.gpu).buffer("what is mirrored", surface.into_iter(), usage);
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("what is mirrored"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: surface.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(seen),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.all_around),
                },
            ],
        });
        let target = mirrored.create_view(&wgpu::TextureViewDescriptor {
            base_mip_level: level,
            mip_level_count: Some(1),
            ..Default::default()
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("what is mirrored"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.mirror);
            pass.set_bind_group(0, &bindings, &[]);
            pass.draw(0..3, 0..1);
        }
        // Each by itself, so that whoever draws comes in between.
        self.gpu.queue.submit([encoder.finish()]);
    }
}

/// How pictures of all directions are bound, and sampled.
pub(crate) const PANORAMA: wgpu::BindingType = wgpu::BindingType::Texture {
    sample_type: wgpu::TextureSampleType::Float { filterable: true },
    view_dimension: wgpu::TextureViewDimension::D2,
    multisampled: false,
};
pub(crate) const SAMPLER: wgpu::BindingType =
    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);

/// Goes on around, but not over the poles.
pub(crate) fn all_around(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("all around"),
        address_mode_u: wgpu::AddressMode::Repeat,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use studio_core::{ColorMeta, ColorRange, Rational, YuvMatrix};

    use super::*;

    fn panorama(width: u32, height: u32, light: impl Fn(u32, u32) -> f32) -> Panorama {
        let places = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        Panorama {
            width,
            height,
            light: places.map(|(x, y)| [light(x, y); 3]).collect(),
        }
    }

    /// All the light in it, over all directions.
    fn whole(panorama: &Panorama) -> f64 {
        let (width, height) = (f64::from(panorama.width), f64::from(panorama.height));
        let rows = panorama.light.chunks(panorama.width as usize);
        let rows = rows.enumerate().map(|(y, row)| {
            let edge = |y: f64| (PI * y / height).cos();
            let pixel = (edge(y as f64) - edge(y as f64 + 1.0)) * 2.0 * PI / width;
            row.iter().map(|light| f64::from(light[0])).sum::<f64>() * pixel
        });
        rows.sum()
    }

    #[test]
    fn a_smaller_size_has_as_much_light() {
        // Of odd sizes too, and with what is bright near a pole.
        for (width, height) in [(64, 32), (100, 50), (37, 18)] {
            let bright = panorama(width, height, |x, y| match (x, y) {
                (5, 1) => 900.0,
                (30, 17) => 70.0,
                _ => 0.25,
            });
            let wanted = whole(&bright);
            let sizes = bright.sizes();
            let last = sizes.last().unwrap();
            assert_eq!((last.width, last.height), (1, 1));
            for size in &sizes {
                let found = whole(size);
                assert!((found / wanted - 1.0).abs() < 1e-3, "{found} for {wanted}");
            }
        }
    }

    #[test]
    fn as_much_light_from_everywhere_falls_everywhere() {
        for light in panorama(128, 64, |_, _| 3.0).fallen().light {
            assert!((light[0] - 3.0).abs() < 1e-4, "{light:?}");
        }
    }

    #[test]
    fn a_few_pixels_light_as_smoothly_as_many() {
        let fallen = panorama(4, 2, |_, y| if y == 0 { 1.0 } else { 0.0 }).fallen();
        for (index, light) in fallen.light.iter().enumerate() {
            let down = (f64::from(index as u32 / 64) + 0.5) / 32.0;
            let wanted = (1.0 + (down * PI).cos()) / 2.0;
            let found = f64::from(light[0]);
            assert!((found - wanted).abs() < 0.01, "{found} for {wanted}");
        }
    }

    /// What falls from one small bright place goes with the cosine.
    #[test]
    fn light_from_one_place_falls_as_it_is_faced() {
        let sun = |x, y| if (x, y) == (40, 10) { 1000.0 } else { 0.0 };
        let fallen = panorama(64, 32, sun).fallen();
        let (towards, flat) = direction(40.5 / 64.0, 10.5 / 32.0);
        let pixel = flat * (2.0 * PI / 64.0) * (PI / 32.0);
        for (index, light) in fallen.light.iter().enumerate() {
            let (x, y) = (index % 64, index / 64);
            let across = (x as f64 + 0.5) / 64.0;
            let (normal, _) = direction(across, (y as f64 + 0.5) / 32.0);
            let facing: f64 = normal.iter().zip(towards).map(|(a, b)| a * b).sum();
            let wanted = 1000.0 * facing.max(0.0) * pixel / PI;
            let found = f64::from(light[0]);
            assert!((found - wanted).abs() < 0.02, "{found} for {wanted}");
        }
    }

    #[test]
    fn what_is_no_light_counts_as_none() {
        let pixels = [
            [f32::NAN, -1.0, 2.0, 1.0],
            [f32::INFINITY, 8.0, 4.0, 0.5],
            // A flame covers nothing, and shines.
            [3.0, 2.0, 1.0, 0.0],
        ];
        let bytes = pixels.iter().flatten().flat_map(|x| x.to_le_bytes());
        let mut frame = Frame {
            pts: Rational::ZERO,
            width: 3,
            height: 1,
            format: PixelFormat::RgbaF32,
            color: ColorMeta {
                matrix: YuvMatrix::Bt709,
                range: ColorRange::Full,
            },
            data: bytes.collect(),
        };
        let light = Panorama::of(&frame).unwrap().light;
        assert_eq!(light[0], [0.0, 0.0, 2.0]);
        assert_eq!(light[1][1..], [4.0, 2.0]);
        assert!(light[1][0].is_finite() && light[1][0] > 1e30);
        assert_eq!(light[2], [3.0, 2.0, 1.0]);
        frame.data.pop();
        assert!(Panorama::of(&frame).is_err());
    }
}
