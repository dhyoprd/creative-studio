//! The display path's passes (ADR-0011): a picture onto a linear
//! `Rgba16Float` canvas, then the canvas tonemapped into an `Rgba8Unorm`
//! display texture. SDR only: light above the display's range clamps.

use studio_core::{Frame, PixelFormat};

use crate::compositor::{CANVAS, check_size, extent, nv12_layer, plane};
use crate::renderer::{Gpu, RenderError};

/// What the display textures hold, which is what egui's native-texture path
/// expects.
pub(crate) const DISPLAY: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// The passes that are not the compositor's.
pub(crate) struct Display {
    show: wgpu::RenderPipeline,
    tonemap: wgpu::RenderPipeline,
}

/// How a picture reaches the canvas.
pub(crate) enum Picture {
    /// Video, taken to linear by the compositor's pass.
    Video(wgpu::BindGroup),
    /// Already RGB: an sRGB-encoded or a linear texture.
    Rgb(wgpu::BindGroup),
}

impl Display {
    pub(crate) fn new(device: &wgpu::Device) -> Display {
        let shader = device.create_shader_module(wgpu::include_wgsl!("display.wgsl"));
        let pipeline = |label, fragment, format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: None,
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
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Display {
            show: pipeline("show an RGB picture", "show", CANVAS),
            tonemap: pipeline("tonemap", "tonemap", DISPLAY),
        }
    }

    /// `frame` as a picture to draw, uploaded. P010 comes down to NV12's
    /// eight bits, which is all an SDR display can tell apart.
    pub(crate) fn picture(&self, gpu: &Gpu, frame: &Frame) -> Result<Picture, RenderError> {
        let (width, height) = (frame.width, frame.height);
        if frame.data.len() != frame.format.frame_len(width, height) {
            return Err(RenderError::Unsupported {
                reason: format!("a {width}x{height} frame is missing samples"),
            });
        }
        match frame.format {
            PixelFormat::Nv12 => Ok(Picture::Video(nv12_layer(gpu, frame)?)),
            PixelFormat::P010 => {
                // The 10-bit value is in the high bits of each little-endian
                // word, so its top eight are the second byte.
                let data = frame.data.chunks_exact(2).map(|word| word[1]).collect();
                let nv12 = Frame {
                    pts: frame.pts,
                    width,
                    height,
                    format: PixelFormat::Nv12,
                    color: frame.color,
                    data,
                };
                Ok(Picture::Video(nv12_layer(gpu, &nv12)?))
            }
            PixelFormat::Rgba8 => Ok(self.rgba8(gpu, &frame.data, width, height)),
            PixelFormat::Rgb8 => {
                let rgba: Vec<u8> = frame
                    .data
                    .chunks_exact(3)
                    .flat_map(|p| [p[0], p[1], p[2], 255])
                    .collect();
                Ok(self.rgba8(gpu, &rgba, width, height))
            }
            PixelFormat::Gray8 => {
                let rgba: Vec<u8> = (frame.data.iter())
                    .flat_map(|&light| [light, light, light, 255])
                    .collect();
                Ok(self.rgba8(gpu, &rgba, width, height))
            }
            PixelFormat::RgbaF32 => {
                let numbers = frame.data.as_chunks::<4>().0.iter();
                let numbers: Vec<f32> = numbers.map(|bytes| f32::from_le_bytes(*bytes)).collect();
                self.linear(gpu, width, height, numbers.as_chunks().0)
            }
        }
    }

    /// Linear light, as RGBA, `width` by `height`.
    pub(crate) fn linear(
        &self,
        gpu: &Gpu,
        width: u32,
        height: u32,
        light: &[[f32; 4]],
    ) -> Result<Picture, RenderError> {
        if light.len() != width as usize * height as usize {
            return Err(RenderError::Unsupported {
                reason: format!("a {width}x{height} picture is missing pixels"),
            });
        }
        check_size(gpu, width, height)?;
        let bytes: Vec<u8> = light
            .iter()
            .flatten()
            .flat_map(|&value| f16_bits(value).to_le_bytes())
            .collect();
        let view = plane(gpu, &bytes, CANVAS, width, height, 8 * width);
        Ok(self.bound(gpu, &view))
    }

    fn rgba8(&self, gpu: &Gpu, data: &[u8], width: u32, height: u32) -> Picture {
        let view = plane(
            gpu,
            data,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            width,
            height,
            4 * width,
        );
        self.bound(gpu, &view)
    }

    fn bound(&self, gpu: &Gpu, view: &wgpu::TextureView) -> Picture {
        Picture::Rgb(gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("RGB picture"),
            layout: &self.show.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&gpu.pipelines.bilinear),
                },
            ],
        }))
    }

    /// Draws `picture` onto `canvas`, in `at` (x, y, width, height), on black,
    /// then tonemaps the canvas into `target`. With no picture, the canvas is
    /// cleared to black and still tonemapped.
    pub(crate) fn render(
        &self,
        gpu: &Gpu,
        picture: Option<&Picture>,
        at: [f32; 4],
        canvas: &wgpu::TextureView,
        target: &wgpu::TextureView,
    ) {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = pass(&mut encoder, "draw", canvas);
            if let Some(picture) = picture {
                let [x, y, width, height] = at;
                pass.set_viewport(x, y, width, height, 0.0, 1.0);
                let (pipeline, bindings) = match picture {
                    Picture::Video(bindings) => (&gpu.pipelines.draw, bindings),
                    Picture::Rgb(bindings) => (&self.show, bindings),
                };
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, bindings, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        self.tonemap(gpu, &mut encoder, canvas, target);
        gpu.queue.submit([encoder.finish()]);
    }

    /// Has `encoder` tonemap `canvas` into `target`.
    pub(crate) fn tonemap(
        &self,
        gpu: &Gpu,
        encoder: &mut wgpu::CommandEncoder,
        canvas: &wgpu::TextureView,
        target: &wgpu::TextureView,
    ) {
        let bindings = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("canvas"),
            layout: &self.tonemap.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(canvas),
            }],
        });
        let mut pass = pass(encoder, "tonemap", target);
        pass.set_pipeline(&self.tonemap);
        pass.set_bind_group(0, &bindings, &[]);
        pass.draw(0..3, 0..1);
    }
}

fn pass<'encoder>(
    encoder: &'encoder mut wgpu::CommandEncoder,
    label: &str,
    target: &wgpu::TextureView,
) -> wgpu::RenderPass<'encoder> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    })
}

/// A texture of the display's format and `width` by `height`, which can be
/// drawn to, sampled and read back.
pub(crate) fn display_texture(gpu: &Gpu, width: u32, height: u32) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("display"),
        size: extent(width, height),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: DISPLAY,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// A linear canvas of `width` by `height`.
pub(crate) fn canvas_texture(gpu: &Gpu, width: u32, height: u32) -> wgpu::TextureView {
    gpu.device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("display canvas"),
            size: extent(width, height),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: CANVAS,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

/// `value` as IEEE half-precision bits: rounded to nearest, clamped to the
/// largest finite half, and flushed to zero below the smallest normal one
/// (an SDR display can't tell). Not-a-number is zero.
fn f16_bits(value: f32) -> u16 {
    if value.is_nan() {
        return 0;
    }
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let magnitude = value.abs().min(65504.0);
    let exponent = ((magnitude.to_bits() >> 23) as i32) - 127;
    if exponent < -14 {
        return sign;
    }
    let mantissa = magnitude.to_bits() & 0x007f_ffff;
    // Ten mantissa bits, rounded; a carry rolls into the exponent.
    let rounded = (mantissa + 0x0fff + ((mantissa >> 13) & 1)) >> 13;
    let half = (((exponent + 15) as u32) << 10) + rounded;
    sign | half.min(0x7bff) as u16
}

#[cfg(test)]
mod tests {
    use super::f16_bits;

    #[test]
    fn halves_match_ieee_for_the_values_a_display_cares_about() {
        assert_eq!(f16_bits(0.0), 0x0000);
        assert_eq!(f16_bits(1.0), 0x3c00);
        assert_eq!(f16_bits(0.5), 0x3800);
        assert_eq!(f16_bits(-0.5), 0xb800);
        assert_eq!(f16_bits(4.0), 0x4400);
        assert_eq!(f16_bits(65504.0), 0x7bff);
        assert_eq!(f16_bits(1.0e9), 0x7bff);
        assert_eq!(f16_bits(f32::NAN), 0);
        assert_eq!(f16_bits(1.0e-9), 0);
        // 0.1 rounds to the nearest half, 0x2e66.
        assert_eq!(f16_bits(0.1), 0x2e66);
    }
}
