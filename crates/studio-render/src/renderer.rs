//! The `wgpu` device `studio-render` owns (ADR-0011), and staging its buffers
//! to host memory (ADR-0018).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use studio_core::{Device, Format, HostStager, StageError, TensorHandle};

use crate::compositor::{Compositor, Pipelines};

/// Why the GPU could not be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RenderError {
    /// No adapter gave a device. A machine without a GPU needs a software
    /// one: Lavapipe on Linux, WARP on Windows.
    #[error("no GPU device: {reason}")]
    NoDevice { reason: String },
    /// The compositor can't draw what it was given.
    #[error("cannot composite: {reason}")]
    Unsupported { reason: String },
}

/// The device, its queue and the pipelines built on it.
pub(crate) struct Gpu {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pub(crate) pipelines: Pipelines,
}

impl Gpu {
    /// The process's one device, opened by whatever first needs it and never
    /// dropped. The Vulkan loader reads its list of devices without locking
    /// it, so dropping one device while another is opened can crash (seen
    /// with Lavapipe, when each engine of a test binary had its own).
    fn shared() -> Result<Arc<Gpu>, RenderError> {
        static SHARED: Mutex<Option<Arc<Gpu>>> = Mutex::new(None);
        // Only ever set whole, so a panic can't leave it half-made.
        let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(gpu) = &*shared {
            return Ok(gpu.clone());
        }
        let opened = Arc::new(Gpu::open()?);
        *shared = Some(opened.clone());
        Ok(opened)
    }

    /// Opens the machine's default adapter, or else a software one.
    fn open() -> Result<Gpu, RenderError> {
        let no_device = |reason: String| RenderError::NoDevice { reason };
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let request = |force_fallback_adapter| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                force_fallback_adapter,
                ..Default::default()
            }))
        };
        let adapter = request(false)
            .or_else(|_| request(true))
            .map_err(|error| no_device(error.to_string()))?;
        // The adapter's largest pictures, and the buffers to pack them in.
        let largest = adapter.limits();
        let required_limits = wgpu::Limits {
            max_buffer_size: largest.max_buffer_size,
            max_storage_buffer_binding_size: largest.max_storage_buffer_binding_size,
            ..wgpu::Limits::downlevel_defaults().using_resolution(largest.clone())
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("studio-render"),
            required_limits,
            ..Default::default()
        }))
        .map_err(|error| no_device(error.to_string()))?;
        let pipelines = Pipelines::new(&device);
        Ok(Gpu {
            device,
            queue,
            pipelines,
        })
    }
}

/// A buffer on one [`Renderer`]'s device, as a [`TensorHandle`] owns it.
pub(crate) struct GpuBuffer {
    pub(crate) gpu: Arc<Gpu>,
    pub(crate) buffer: wgpu::Buffer,
    /// How many of its bytes are the tensor's; a buffer's size is rounded up.
    pub(crate) len: usize,
}

/// This engine's use of the GPU. The device is opened when something first
/// needs it, so an engine that never renders needs no adapter.
pub struct Renderer {
    /// Tells its tensors from another's.
    id: u64,
}

impl Renderer {
    pub fn new() -> Renderer {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Renderer {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// A compositor whose output is `format`'s size.
    pub fn compositor(&self, format: Format) -> Result<Compositor, RenderError> {
        Compositor::new(Gpu::shared()?, self.device(), format)
    }

    fn device(&self) -> Device {
        Device::Gpu { id: self.id }
    }
}

impl Default for Renderer {
    fn default() -> Renderer {
        Renderer::new()
    }
}

impl HostStager for Renderer {
    fn stages(&self, device: &Device) -> bool {
        *device == self.device()
    }

    fn to_host(&self, tensor: &TensorHandle) -> Result<TensorHandle, StageError> {
        let failed = |reason: String| StageError { reason };
        let source = tensor
            .owner
            .downcast_ref::<GpuBuffer>()
            .filter(|_| self.stages(&tensor.device))
            .ok_or_else(|| failed("it is not one of this renderer's".to_owned()))?;
        let Gpu { device, queue, .. } = &*source.gpu;
        let size = source.buffer.size();
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&source.buffer, 0, &readback, 0, size);
        let submission = queue.submit([encoder.finish()]);
        let (mapped, result) = mpsc::channel();
        readback.map_async(wgpu::MapMode::Read, .., move |outcome| {
            let _ = mapped.send(outcome);
        });
        device
            .poll(wgpu::PollType::Wait {
                submission_index: submission,
                timeout: None,
            })
            .map_err(|error| failed(error.to_string()))?;
        result
            .recv()
            .map_err(|_| failed("the readback never finished".to_owned()))?
            .map_err(|error| failed(error.to_string()))?;
        let view = readback
            .get_mapped_range(..)
            .map_err(|error| failed(error.to_string()))?;
        Ok(TensorHandle::host(view[..source.len].to_vec()))
    }
}
