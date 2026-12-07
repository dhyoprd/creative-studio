//! PROTOTYPE studio-render: owns the (fake) wgpu device (ADR-0011), the preview
//! texture rings, the compositor, and the generic Shader Node executor (ADR-0017).
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use studio_core::graph::ParamValue;
use studio_core::ids::*;
use studio_core::media::{FrameRequest, FrameStream};
use studio_core::registry::*;
use studio_core::tensor::*;
use studio_core::time::Rational;
use studio_core::{err, Result};

pub struct RenderDevice {
    pub device: Device,
    next: AtomicU64,
}

impl RenderDevice {
    pub fn new() -> Arc<Self> {
        Arc::new(RenderDevice { device: Device::Vulkan { uuid: [7; 16] }, next: AtomicU64::new(100) })
    }
    fn alloc(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }
    /// "Upload" a host Frame and convert to linear Rgba16Float on the GPU.
    fn upload_linear(&self, f: &Frame) -> Frame {
        let bytes = f.data.host_bytes().unwrap_or(&[]).to_vec();
        Frame {
            format: PixelFormat::Rgba16Float,
            data: TensorHandle {
                device: self.device.clone(),
                ptr: self.alloc(),
                sync: SyncToken::VulkanTimeline { semaphore: 1, value: self.alloc() },
                ..TensorHandle::host(bytes, DType::F16, vec![f.height as usize, f.width as usize, 4])
            },
            ..f.clone()
        }
    }
}

/// egui TextureId stand-in, registered once per ring slot.
pub type TextureId = u64;

struct Ring {
    textures: [TextureId; 3],
    head: usize,
    pts: Option<Rational>,
}

/// Frame-stream handle -> ring of 3 Rgba8Unorm display textures (ADR-0011).
#[derive(Default)]
pub struct TextureRegistry {
    rings: Mutex<HashMap<FrameStreamId, Ring>>,
    by_node: Mutex<HashMap<NodeId, FrameStreamId>>,
    next: AtomicU64,
}

impl TextureRegistry {
    fn new_stream(&self) -> FrameStreamId {
        let id = FrameStreamId(self.next.fetch_add(1, Ordering::Relaxed) + 1);
        let base = id.0 * 10;
        self.rings.lock().unwrap().insert(id, Ring { textures: [base, base + 1, base + 2], head: 0, pts: None });
        id
    }
    fn present(&self, s: FrameStreamId, pts: Rational) {
        let mut rings = self.rings.lock().unwrap();
        let r = rings.get_mut(&s).unwrap();
        r.head = (r.head + 1) % 3; // tonemap Rgba16Float -> Rgba8Unorm into next slot
        r.pts = Some(pts);
    }
    /// What studio-ui calls to turn an event's handle into a texture. No copy.
    pub fn resolve(&self, s: FrameStreamId) -> Option<(TextureId, Rational)> {
        let rings = self.rings.lock().unwrap();
        let r = rings.get(&s)?;
        Some((r.textures[r.head], r.pts?))
    }
}

pub struct RenderPreviews {
    pub device: Arc<RenderDevice>,
    pub textures: Arc<TextureRegistry>,
}

impl PreviewSink for RenderPreviews {
    fn stream_for(&self, node: &NodeId) -> FrameStreamId {
        let mut m = self.textures.by_node.lock().unwrap();
        *m.entry(node.clone()).or_insert_with(|| self.textures.new_stream())
    }
    fn push(&self, stream: FrameStreamId, frame: &Frame) {
        let _gpu = if frame.data.device == self.device.device { frame.clone() } else { self.device.upload_linear(frame) };
        self.textures.present(stream, frame.pts);
    }
}

/// Reads back render-owned textures for host consumers (media encode, Wasm, CPU ML).
pub struct RenderStager(pub Arc<RenderDevice>);

impl HostStager for RenderStager {
    fn stages(&self, d: &Device) -> bool {
        *d == self.0.device
    }
    fn to_host(&self, t: &TensorHandle) -> Result<TensorHandle> {
        let bytes = t.owner.downcast_ref::<Vec<u8>>().cloned().unwrap_or_default();
        Ok(TensorHandle::host(bytes, t.dtype, t.shape.clone()))
    }
}

/// naga stand-in: validates the fixed layout at Plugin load.
pub fn validate_wgsl(src: &str) -> Result<()> {
    if !src.contains("@compute") {
        return err("Shader Node needs exactly one @compute entry point");
    }
    Ok(())
}

/// Generic executor for any declarative WGSL Shader Node (ADR-0017).
/// studio-app constructs one per Shader Node a Plugin declares.
pub struct ShaderNodeExecutor {
    pub device: Arc<RenderDevice>,
    pub wgsl: String,
    pub param_names: Vec<String>,
}

impl Executor for ShaderNodeExecutor {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values> {
        let input = inputs.get(&PortName::from("in")).ok_or(studio_core::Error("no input".into()))?.media()?;
        // uniform block from declared params
        let _uniforms: Vec<f64> = self
            .param_names
            .iter()
            .map(|p| match ctx.params.get(p) { Some(ParamValue::Float(f)) => *f, _ => 0.0 })
            .collect();
        let req = FrameRequest { format: PixelFormat::Rgb8, max_size: None };
        let out = ctx.map_frames(input, req, |f| {
            let gpu = self.device.upload_linear(f);
            Ok(Frame { data: TensorHandle { ptr: self.device.alloc(), ..gpu.data.clone() }, ..gpu })
        })?;
        Ok([("out".into(), Value::Media(out))].into())
    }
}

/// Real-time playback compositor (not a Run, ADR-0011): consumes Frames that
/// studio-media decodes, wired by studio-app.
pub struct Compositor {
    pub device: Arc<RenderDevice>,
    pub textures: Arc<TextureRegistry>,
}

impl Compositor {
    pub fn play(&self, mut tracks: Vec<Box<dyn FrameStream>>, frames: usize) -> Result<FrameStreamId> {
        let s = self.textures.new_stream();
        for _ in 0..frames {
            for t in tracks.iter_mut() {
                if let Some(f) = t.next_frame()? {
                    assert_eq!(f.format, PixelFormat::Nv12, "compositor wants native NV12 planes");
                    let _linear = self.device.upload_linear(&f);
                    self.textures.present(s, f.pts);
                }
            }
        }
        Ok(s)
    }
}
