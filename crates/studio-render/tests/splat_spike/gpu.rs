//! What the spike does with `wgpu` over and over.

use std::sync::mpsc;

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter: wgpu::AdapterInfo,
}

pub fn bytes(words: impl IntoIterator<Item = u32>) -> Vec<u8> {
    words.into_iter().flat_map(u32::to_le_bytes).collect()
}

pub fn words(bytes: &[u8]) -> Vec<u32> {
    let words = bytes.as_chunks::<4>().0.iter();
    words.map(|word| u32::from_le_bytes(*word)).collect()
}

const STORAGE: wgpu::BufferUsages = wgpu::BufferUsages::STORAGE
    .union(wgpu::BufferUsages::COPY_SRC)
    .union(wgpu::BufferUsages::COPY_DST);

impl Gpu {
    /// The one that the app has, on whatever adapter there is.
    pub fn shared() -> Gpu {
        let shared = studio_render::shared_device().expect("a device");
        Gpu {
            adapter: shared.adapter.get_info(),
            device: shared.device,
            queue: shared.queue,
        }
    }

    /// Another on `backend`, which tells the time if it can, or why there is none.
    /// It may be a CPU that stands in for one.
    pub fn timed(backend: wgpu::Backends) -> Result<Gpu, String> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = backend;
        let instance = wgpu::Instance::new(descriptor);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }));
        let adapter = adapter.map_err(|error| error.to_string())?;
        let largest = adapter.limits();
        let device = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
            required_limits: wgpu::Limits {
                max_buffer_size: largest.max_buffer_size,
                max_storage_buffer_binding_size: largest.max_storage_buffer_binding_size,
                ..wgpu::Limits::downlevel_defaults().using_resolution(largest)
            },
            ..Default::default()
        }));
        let (device, queue) = device.map_err(|error| error.to_string())?;
        Ok(Gpu {
            adapter: adapter.get_info(),
            device,
            queue,
        })
    }

    pub fn storage(&self, size: u64) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            // As large as one of whatever is held, if there is none.
            size: size.max(32),
            usage: STORAGE,
            mapped_at_creation: false,
        })
    }

    pub fn holding(&self, words: impl IntoIterator<Item = u32>) -> wgpu::Buffer {
        let bytes = bytes(words);
        let buffer = self.storage(bytes.len() as u64);
        self.queue.write_buffer(&buffer, 0, &bytes);
        buffer
    }

    pub fn uniform(&self, words: impl IntoIterator<Item = u32>) -> wgpu::Buffer {
        let bytes = bytes(words);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes.len().next_multiple_of(16) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&buffer, 0, &bytes);
        buffer
    }

    pub fn compute(&self, source: &str, entry: &str) -> wgpu::ComputePipeline {
        let module = self.shader(source);
        let descriptor = wgpu::ComputePipelineDescriptor {
            label: Some(entry),
            layout: None,
            module: &module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: None,
        };
        self.device.create_compute_pipeline(&descriptor)
    }

    pub fn shader(&self, source: &str) -> wgpu::ShaderModule {
        let source = wgpu::ShaderSource::Wgsl(source.into());
        let descriptor = wgpu::ShaderModuleDescriptor {
            label: None,
            source,
        };
        self.device.create_shader_module(descriptor)
    }

    /// The buffers at their places.
    pub fn bound(
        &self,
        layout: &wgpu::BindGroupLayout,
        buffers: &[(u32, &wgpu::Buffer)],
    ) -> wgpu::BindGroup {
        let entries: Vec<_> = buffers
            .iter()
            .map(|(binding, buffer)| wgpu::BindGroupEntry {
                binding: *binding,
                resource: buffer.as_entire_binding(),
            })
            .collect();
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout,
            entries: &entries,
        })
    }

    pub fn read(&self, buffer: &wgpu::Buffer) -> Vec<u32> {
        let size = buffer.size();
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(buffer, 0, &readback, 0, size);
        self.queue.submit([encoder.finish()]);
        self.mapped(&readback)
    }

    pub fn mapped(&self, readback: &wgpu::Buffer) -> Vec<u32> {
        let (mapped, result) = mpsc::channel();
        readback.map_async(wgpu::MapMode::Read, .., move |outcome| {
            let _ = mapped.send(outcome);
        });
        let wait = wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        };
        self.device.poll(wait).unwrap();
        result.recv().unwrap().unwrap();
        words(&readback.get_mapped_range(..).unwrap())
    }

    /// The pixels of `texture`, which are halves.
    pub fn picture(&self, texture: &wgpu::Texture) -> Vec<[f32; 4]> {
        let (width, height) = (texture.width(), texture.height());
        let row = (width * 8).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.storage(u64::from(row * height));
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        let words = self.read(&buffer);
        let rows = words.chunks((row / 4) as usize);
        rows.flat_map(|row| row[..width as usize * 2].as_chunks::<2>().0)
            .map(|[low, high]| {
                [*low, low >> 16, *high, high >> 16]
                    .map(|bits| half::f16::from_bits(bits as u16).to_f32())
            })
            .collect()
    }
}
