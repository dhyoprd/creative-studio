//! The `wgpu` device `studio-render` owns (ADR-0011), and staging its buffers
//! to host memory (ADR-0018).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use studio_core::{Device, Format, HostStager, MediaReader, StageError, TensorHandle};

use crate::compositor::{Compositor, Pipelines};
use crate::made_once::MadeOnce;
use crate::meshes::{GpuMesh, MeshUploader};
use crate::set_view::FilmTools;
use crate::sky::{Sky, SkyMaker};
use crate::splats::{self, GpuSplat};
use crate::three_d::ThreeD;
use crate::uploads::{UploadError, Uploads};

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

/// The one device `studio-render` owns, as a presenter such as eframe takes
/// it (ADR-0011). Nothing else creates a device.
#[derive(Debug, Clone)]
pub struct SharedDevice {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

/// The shared device, for an engine with no window: the machine's default
/// adapter, or else a software one.
pub fn shared_device() -> Result<SharedDevice, RenderError> {
    Ok(Gpu::shared(None)?.handles.clone())
}

/// The shared device, on an adapter that can present to `window`. A desktop
/// calls this before anything renders, since the first taker picks the
/// adapter; a later call fails if that adapter can't present to `window`.
pub fn shared_device_for<'window>(
    window: impl Into<wgpu::SurfaceTarget<'window>>,
) -> Result<SharedDevice, RenderError> {
    Ok(Gpu::shared(Some(window.into()))?.handles.clone())
}

struct SkyCache {
    uploads: Arc<Uploads<Sky>>,
    reader: Arc<RwLock<Arc<dyn MediaReader>>>,
}

/// The device and the pipelines built on it.
pub(crate) struct Gpu {
    handles: SharedDevice,
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pub(crate) pipelines: Pipelines,
    pub(crate) mesh_uploader: Arc<MeshUploader>,
    /// The meshes of 3D Assets, by the bytes of those.
    pub(crate) meshes: Arc<Uploads<GpuMesh>>,
    /// The same of splats.
    pub(crate) splats: Arc<Uploads<GpuSplat>>,
    /// The pictures of environments, shared across the Set Viewport and offline
    /// renders, by their bytes (ADR-0025).
    skies: OnceLock<SkyCache>,
    /// What every [`SetFilm`](crate::SetFilm) is drawn with.
    pub(crate) film_tools: Arc<MadeOnce<FilmTools>>,
}

pub(crate) const UNIFORM: wgpu::BindingType = wgpu::BindingType::Buffer {
    ty: wgpu::BufferBindingType::Uniform,
    has_dynamic_offset: false,
    min_binding_size: None,
};

/// How much of the GPU's memory meshes, splats, and environment panoramas may
/// take, in bytes, as long as they aren't all drawn at once.
const MAX_MESHES: u64 = 1 << 30;
const MAX_SPLATS: u64 = 1 << 30;
const MAX_SKIES: u64 = 1 << 28;

impl Gpu {
    /// The process's one device, opened by whatever first needs it and never
    /// dropped. The Vulkan loader reads its list of devices without locking
    /// it, so dropping one device while another is opened can crash (seen
    /// with Lavapipe, when each engine of a test binary had its own).
    pub(crate) fn shared(window: Option<wgpu::SurfaceTarget<'_>>) -> Result<Arc<Gpu>, RenderError> {
        static SHARED: Mutex<Option<Arc<Gpu>>> = Mutex::new(None);
        // Only ever set whole, so a panic can't leave it half-made.
        let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(gpu) = &*shared {
            if let Some(window) = window {
                let surface = surface(&gpu.handles.instance, window)?;
                if !gpu.handles.adapter.is_surface_supported(&surface) {
                    return Err(RenderError::NoDevice {
                        reason: "the device already open cannot present to the window".to_owned(),
                    });
                }
            }
            return Ok(gpu.clone());
        }
        let opened = Arc::new(Gpu::open(window)?);
        *shared = Some(opened.clone());
        Ok(opened)
    }

    /// Opens the machine's default adapter, or else a software one, able to
    /// present to `window` if there is one.
    fn open(window: Option<wgpu::SurfaceTarget<'_>>) -> Result<Gpu, RenderError> {
        let no_device = |reason: String| RenderError::NoDevice { reason };
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        // Vulkan, Metal and DX12; never GL, whatever else a build compiles in.
        descriptor.backends = wgpu::Backends::PRIMARY;
        let instance = wgpu::Instance::new(descriptor);
        let surface = window
            .map(|window| surface(&instance, window))
            .transpose()?;
        let power_preference = match surface {
            Some(_) => wgpu::PowerPreference::HighPerformance,
            None => wgpu::PowerPreference::default(),
        };
        let request = |force_fallback_adapter| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference,
                force_fallback_adapter,
                compatible_surface: surface.as_ref(),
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
        let mesh_uploader = Arc::new(MeshUploader::new(&device, &queue));
        let uploader = mesh_uploader.clone();
        let meshes = Uploads::new(MAX_MESHES, move |file| {
            match ThreeD::to_draw(file, uploader.max_side())? {
                (ThreeD::Mesh(mesh), looks) => uploader.upload(&mesh, &looks),
                (ThreeD::Splat(_), _) => Err(UploadError::IsOther),
            }
        });
        let (to, by) = (device.clone(), queue.clone());
        let splats = Uploads::new(MAX_SPLATS, move |file| match ThreeD::read(file)? {
            Some(ThreeD::Splat(splat)) => splats::upload(&to, &by, &splat),
            _ => Err(UploadError::IsOther),
        });
        drop(surface);
        Ok(Gpu {
            handles: SharedDevice {
                instance,
                adapter,
                device: device.clone(),
                queue: queue.clone(),
            },
            device,
            queue,
            pipelines,
            mesh_uploader,
            meshes,
            splats,
            skies: OnceLock::new(),
            film_tools: MadeOnce::new("GPU pipelines"),
        })
    }

    /// The shared cache of GPU-ready environment panoramas, backed by `media`
    /// whenever a panorama is decoded for the first time (ADR-0025).
    pub(crate) fn skies(self: &Arc<Self>, media: Arc<dyn MediaReader>) -> Arc<Uploads<Sky>> {
        let cache = self.skies.get_or_init(|| {
            let reader = Arc::new(RwLock::new(media.clone()));
            let reader_slot = reader.clone();
            // Made by the thread that reads the first one, as nobody can stop waiting here.
            let (gpu, maker) = (self.clone(), OnceLock::new());
            let uploads = Uploads::new(MAX_SKIES, move |file| {
                let reader = reader_slot
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let maker = maker.get_or_init(|| SkyMaker::new(gpu.clone()));
                maker.read(&*reader, file)
            });
            SkyCache { uploads, reader }
        });
        *cache.reader.write().unwrap_or_else(|e| e.into_inner()) = media;
        cache.uploads.clone()
    }

    /// A buffer that holds `numbers`.
    pub(crate) fn buffer(
        &self,
        label: &str,
        numbers: impl Iterator<Item = f32>,
        usage: wgpu::BufferUsages,
    ) -> wgpu::Buffer {
        let bytes: Vec<u8> = numbers.flat_map(f32::to_le_bytes).collect();
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: bytes.len() as u64,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&buffer, 0, &bytes);
        buffer
    }

    /// How a uniform is bound that vertices and fragments see, by itself.
    pub(crate) fn uniform_layout(&self, label: &str) -> wgpu::BindGroupLayout {
        let entry = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: UNIFORM,
            count: None,
        };
        let layout = wgpu::BindGroupLayoutDescriptor {
            label: Some(label),
            entries: &[entry],
        };
        self.device.create_bind_group_layout(&layout)
    }

    /// `numbers` bound as `layout`, which is of [`Gpu::uniform_layout`], says.
    pub(crate) fn uniform(
        &self,
        label: &str,
        layout: &wgpu::BindGroupLayout,
        numbers: impl Iterator<Item = f32>,
    ) -> wgpu::BindGroup {
        let buffer = self.buffer(label, numbers, wgpu::BufferUsages::UNIFORM);
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        })
    }
}

fn surface<'window>(
    instance: &wgpu::Instance,
    window: wgpu::SurfaceTarget<'window>,
) -> Result<wgpu::Surface<'window>, RenderError> {
    instance
        .create_surface(window)
        .map_err(|error| RenderError::NoDevice {
            reason: error.to_string(),
        })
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
        Compositor::new(Gpu::shared(None)?, self.device(), format)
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
                submission_index: Some(submission),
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
