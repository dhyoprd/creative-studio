//! Tensor Bus (ADR-0009): our own handle with an explicit sync token.
use crate::time::Rational;
use crate::Result;
use std::any::Any;
use std::fmt;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Device {
    Cpu,
    Cuda { ordinal: u32 },
    Metal { registry_id: u64 },
    Vulkan { uuid: [u8; 16] },
    D3d12 { luid: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DType {
    U8,
    U16,
    F16,
    F32,
}

#[derive(Clone, Debug)]
pub enum SyncToken {
    CpuComplete,
    CudaEvent(u64),
    MtlSharedEvent { event: u64, value: u64 },
    VulkanTimeline { semaphore: u64, value: u64 },
}

/// Values on edges are immutable once produced (ADR-0009 consequence).
#[derive(Clone)]
pub struct TensorHandle {
    pub device: Device,
    pub dtype: DType,
    pub shape: Vec<usize>,
    pub strides: Vec<isize>,
    pub offset: usize,
    /// Device pointer or API handle; meaningless on its own.
    pub ptr: u64,
    /// Keeps the memory alive. For host tensors this is the byte buffer.
    pub owner: Arc<dyn Any + Send + Sync>,
    pub sync: SyncToken,
}

impl fmt::Debug for TensorHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Tensor({:?} {:?} {:?})", self.device, self.dtype, self.shape)
    }
}

impl TensorHandle {
    pub fn host(bytes: Vec<u8>, dtype: DType, shape: Vec<usize>) -> Self {
        let owner: Arc<Vec<u8>> = Arc::new(bytes);
        let mut strides = vec![1isize; shape.len()];
        for i in (0..shape.len().saturating_sub(1)).rev() {
            strides[i] = strides[i + 1] * shape[i + 1] as isize;
        }
        TensorHandle {
            device: Device::Cpu,
            dtype,
            shape,
            strides,
            offset: 0,
            ptr: Arc::as_ptr(&owner) as u64,
            owner,
            sync: SyncToken::CpuComplete,
        }
    }
    pub fn host_bytes(&self) -> Option<&[u8]> {
        if self.device != Device::Cpu {
            return None;
        }
        self.owner.downcast_ref::<Vec<u8>>().map(|v| v.as_slice())
    }
}

/// Moves a device tensor to host memory. Implemented by whichever engine owns
/// that device (studio-render for Vulkan/Metal textures, studio-ml for CUDA)
/// and injected by studio-app, because engines may not call each other.
pub trait HostStager: Send + Sync {
    fn stages(&self, device: &Device) -> bool;
    fn to_host(&self, t: &TensorHandle) -> Result<TensorHandle>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    Nv12,
    P010,
    Rgb8,
    RgbF32,
    Rgba16Float,
    Rgba8Unorm,
    Gray8,
}

#[derive(Clone, Debug)]
pub struct ColorMeta {
    pub primaries: &'static str,
    pub transfer: &'static str,
}

/// One decoded image at a single point in time.
#[derive(Clone, Debug)]
pub struct Frame {
    pub pts: Rational,
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub color: ColorMeta,
    pub data: TensorHandle,
}
