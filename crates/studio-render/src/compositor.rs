//! The cuts-only compositor (ADR-0015): one NV12 layer, or none, drawn onto a
//! linear `Rgba16Float` canvas of the output size (ADR-0011), then converted
//! to NV12 on the GPU so that only NV12 is read back. A layer of another
//! shape is fitted whole and centred, on black.

use std::sync::Arc;

use studio_core::{
    ColorMeta, ColorRange, DType, Device, Format, Frame, PixelFormat, SyncToken, TensorHandle,
    YuvMatrix,
};

use crate::renderer::{Gpu, GpuBuffer, RenderError};

pub(crate) const CANVAS: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// The compute shader's `workgroup_size`.
const WORKGROUP: u32 = 64;

/// The two passes: a layer onto the canvas, and the canvas to NV12.
pub(crate) struct Pipelines {
    pub(crate) draw: wgpu::RenderPipeline,
    nv12: wgpu::ComputePipeline,
    pub(crate) bilinear: wgpu::Sampler,
}

impl Pipelines {
    pub(crate) fn new(device: &wgpu::Device) -> Pipelines {
        let shader = device.create_shader_module(wgpu::include_wgsl!("composite.wgsl"));
        let draw = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("draw a layer"),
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
                entry_point: Some("linearise"),
                compilation_options: Default::default(),
                targets: &[Some(CANVAS.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let nv12 = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("canvas to NV12"),
            layout: None,
            module: &shader,
            entry_point: Some("pack_nv12"),
            compilation_options: Default::default(),
            cache: None,
        });
        let bilinear = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Pipelines {
            draw,
            nv12,
            bilinear,
        }
    }
}

/// Composites Frames at one output size.
pub struct Compositor {
    gpu: Arc<Gpu>,
    device: Device,
    width: u32,
    height: u32,
    canvas: wgpu::TextureView,
}

impl Compositor {
    /// How the NV12 it composites encodes colour, as `pack_nv12` writes it.
    pub const COLOR: ColorMeta = ColorMeta {
        matrix: YuvMatrix::Bt709,
        range: ColorRange::Limited,
    };

    pub(crate) fn new(
        gpu: Arc<Gpu>,
        device: Device,
        format: Format,
    ) -> Result<Compositor, RenderError> {
        let (width, height) = (format.width(), format.height());
        check_size(&gpu, width, height)?;
        let nv12 = PixelFormat::Nv12.frame_len(width, height) as u64;
        if nv12 > gpu.device.limits().max_storage_buffer_binding_size {
            return Err(RenderError::Unsupported {
                reason: format!("a {width}x{height} frame is larger than the device can hold"),
            });
        }
        let canvas = gpu
            .device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("canvas"),
                size: extent(width, height),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: CANVAS,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        Ok(Compositor {
            gpu,
            device,
            width,
            height,
            canvas,
        })
    }

    /// The output Frame showing `layer`, an NV12 Frame of any size, or black
    /// without one: a tensor of NV12 bytes on this device.
    pub fn composite(&mut self, layer: Option<&Frame>) -> Result<TensorHandle, RenderError> {
        let device = &self.gpu.device;
        let mut encoder = device.create_command_encoder(&Default::default());
        let drawing = layer.map(|frame| self.prepare(frame)).transpose()?;
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.canvas,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            if let Some((bindings, [x, y, width, height])) = &drawing {
                pass.set_viewport(*x, *y, *width, *height, 0.0, 1.0);
                pass.set_pipeline(&self.gpu.pipelines.draw);
                pass.set_bind_group(0, bindings, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        let len = PixelFormat::Nv12.frame_len(self.width, self.height);
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("NV12"),
            size: (len as u64).next_multiple_of(4),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let size = self.uniform(&[self.width, self.height, len as u32, 0].map(u32::to_le_bytes));
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("canvas to NV12"),
            layout: &self.gpu.pipelines.nv12.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(&self.canvas),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: output.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: size.as_entire_binding(),
                },
            ],
        });
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.gpu.pipelines.nv12);
            pass.set_bind_group(0, &bindings, &[]);
            // Two dimensions, since one is limited to 65535 groups.
            let groups = (output.size() / 4).div_ceil(u64::from(WORKGROUP)) as u32;
            let across = groups.min(device.limits().max_compute_workgroups_per_dimension);
            pass.dispatch_workgroups(across, groups.div_ceil(across), 1);
        }
        self.gpu.queue.submit([encoder.finish()]);
        Ok(TensorHandle {
            device: self.device,
            dtype: DType::U8,
            shape: vec![len],
            strides: vec![1],
            offset: 0,
            ptr: 0,
            owner: Arc::new(GpuBuffer {
                gpu: self.gpu.clone(),
                buffer: output,
                len,
            }),
            sync: SyncToken::DeviceQueue,
        })
    }

    /// Uploads `frame`'s planes, and says where on the canvas it goes.
    fn prepare(&self, frame: &Frame) -> Result<(wgpu::BindGroup, [f32; 4]), RenderError> {
        let bindings = nv12_layer(&self.gpu, frame)?;
        let at = fitted((frame.width, frame.height), (self.width, self.height));
        Ok((bindings, at))
    }

    /// A uniform buffer holding these words.
    fn uniform(&self, words: &[[u8; 4]]) -> wgpu::Buffer {
        uniform(&self.gpu, words)
    }
}

/// What the `draw` pipeline binds to draw `frame`, an NV12 Frame of any
/// size: its planes uploaded, and how to take them to RGB.
pub(crate) fn nv12_layer(gpu: &Gpu, frame: &Frame) -> Result<wgpu::BindGroup, RenderError> {
    let unsupported = |reason: String| Err(RenderError::Unsupported { reason });
    let (width, height) = (frame.width, frame.height);
    if frame.format != PixelFormat::Nv12 {
        return unsupported(format!("it takes NV12 frames, not {:?}", frame.format));
    }
    if frame.data.len() != PixelFormat::Nv12.frame_len(width, height) {
        return unsupported(format!("a {width}x{height} frame is missing samples"));
    }
    check_size(gpu, width, height)?;
    let luma_len = width as usize * height as usize;
    let (luma, chroma) = frame.data.split_at(luma_len);
    let luma = plane(
        gpu,
        luma,
        wgpu::TextureFormat::R8Unorm,
        width,
        height,
        width,
    );
    let chroma_width = width.div_ceil(2);
    let chroma = plane(
        gpu,
        chroma,
        wgpu::TextureFormat::Rg8Unorm,
        chroma_width,
        height.div_ceil(2),
        2 * chroma_width,
    );
    let source = uniform(gpu, &source_colour(frame).map(f32::to_le_bytes));
    Ok(gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("layer"),
        layout: &gpu.pipelines.draw.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&luma),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&chroma),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&gpu.pipelines.bilinear),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: source.as_entire_binding(),
            },
        ],
    }))
}

/// A texture holding one plane of tightly packed rows.
pub(crate) fn plane(
    gpu: &Gpu,
    data: &[u8],
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
    bytes_per_row: u32,
) -> wgpu::TextureView {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("plane"),
        size: extent(width, height),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    gpu.queue.write_texture(
        texture.as_image_copy(),
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(bytes_per_row),
            rows_per_image: None,
        },
        extent(width, height),
    );
    texture.create_view(&Default::default())
}

/// A uniform buffer holding these words.
fn uniform(gpu: &Gpu, words: &[[u8; 4]]) -> wgpu::Buffer {
    let data = words.as_flattened();
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("uniform"),
        size: data.len() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    gpu.queue.write_buffer(&buffer, 0, data);
    buffer
}

pub(crate) fn extent(width: u32, height: u32) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    }
}

pub(crate) fn check_size(gpu: &Gpu, width: u32, height: u32) -> Result<(), RenderError> {
    if width == 0 || height == 0 {
        return Err(RenderError::Unsupported {
            reason: "a picture without pixels can't be drawn".to_owned(),
        });
    }
    let max = gpu.device.limits().max_texture_dimension_2d;
    if width > max || height > max {
        return Err(RenderError::Unsupported {
            reason: format!("a {width}x{height} picture is larger than the device's {max}"),
        });
    }
    Ok(())
}

/// The shader's `Source`: how to take a layer's samples to RGB.
fn source_colour(frame: &Frame) -> [f32; 8] {
    let (kr, kb) = match frame.color.matrix {
        YuvMatrix::Bt601 => (0.299, 0.114),
        YuvMatrix::Bt709 => (0.2126, 0.0722),
        YuvMatrix::Bt2020 => (0.2627, 0.0593),
    };
    let (luma_offset, luma_scale, chroma_scale) = match frame.color.range {
        ColorRange::Limited => (16.0 / 255.0, 255.0 / 219.0, 255.0 / 224.0),
        ColorRange::Full => (0.0, 1.0, 1.0),
    };
    let covered = |side: u32| side as f32 / (2 * side.div_ceil(2)) as f32;
    [
        luma_offset,
        luma_scale,
        chroma_scale,
        0.0,
        kr,
        kb,
        covered(frame.width),
        covered(frame.height),
    ]
}

/// The largest rectangle of `source`'s shape centred in `canvas`, as x, y,
/// width and height in whole pixels.
pub(crate) fn fitted(source: (u32, u32), canvas: (u32, u32)) -> [f32; 4] {
    let (sw, sh) = (u64::from(source.0), u64::from(source.1));
    let (cw, ch) = (u64::from(canvas.0), u64::from(canvas.1));
    let (width, height) = if sw * ch > sh * cw {
        (cw, ((sh * cw + sw / 2) / sw).max(1))
    } else {
        (((sw * ch + sh / 2) / sh).max(1), ch)
    };
    [(cw - width) / 2, (ch - height) / 2, width, height].map(|v| v as f32)
}
