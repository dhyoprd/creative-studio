//! The Tensor Bus handle (ADR-0009) and the [`HostStager`] seam that brings a
//! device's tensors into host memory (ADR-0018). M1 carries only what Export
//! reads back: bytes in host or `wgpu` memory. The other devices, element
//! types and sync tokens join with the engines that produce them.

use std::any::Any;
use std::fmt;
use std::sync::Arc;

/// Where a tensor's memory is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Device {
    /// Host memory.
    Cpu,
    /// A buffer on a GPU device an engine owns. `id` tells apart the devices
    /// of one process; the native ids ADR-0009 lists join with interop.
    Gpu { id: u64 },
}

/// The element type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DType {
    U8,
}

/// When a tensor's contents are ready to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyncToken {
    /// Ready now, in host memory.
    CpuComplete,
    /// Once the owning device's queue has run what was submitted to make it,
    /// which its [`HostStager`] waits for.
    DeviceQueue,
}

/// One tensor: where it is, what shape it has, and what keeps it alive. Its
/// contents never change once produced.
#[derive(Clone)]
pub struct TensorHandle {
    pub device: Device,
    pub dtype: DType,
    pub shape: Vec<usize>,
    /// In elements.
    pub strides: Vec<isize>,
    /// The first element's place from `ptr`, in elements.
    pub offset: usize,
    /// The device's pointer or handle; meaningless on its own, and 0 where
    /// `owner` alone reaches the memory.
    pub ptr: u64,
    /// Keeps the memory alive. For host tensors it is the `Vec<u8>` itself.
    pub owner: Arc<dyn Any + Send + Sync>,
    pub sync: SyncToken,
}

impl TensorHandle {
    /// A row of bytes in host memory.
    pub fn host(bytes: Vec<u8>) -> TensorHandle {
        TensorHandle {
            device: Device::Cpu,
            dtype: DType::U8,
            shape: vec![bytes.len()],
            strides: vec![1],
            offset: 0,
            ptr: bytes.as_ptr() as u64,
            owner: Arc::new(bytes),
            sync: SyncToken::CpuComplete,
        }
    }

    /// The bytes of a tensor [`TensorHandle::host`] made, copied only if the
    /// handle is shared. `None` for a tensor not in host memory.
    pub fn into_host_bytes(self) -> Option<Vec<u8>> {
        if self.device != Device::Cpu {
            return None;
        }
        let bytes = self.owner.downcast::<Vec<u8>>().ok()?;
        Some(Arc::unwrap_or_clone(bytes))
    }
}

impl fmt::Debug for TensorHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TensorHandle")
            .field("device", &self.device)
            .field("dtype", &self.dtype)
            .field("shape", &self.shape)
            .finish_non_exhaustive()
    }
}

/// Why a tensor could not be brought into host memory.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("cannot stage the tensor: {reason}")]
pub struct StageError {
    pub reason: String,
}

/// Brings one engine's device tensors into host memory. Each device-owning
/// engine implements it, and `studio-app` injects it (ADR-0018).
pub trait HostStager: Send + Sync {
    /// Whether this stager owns `device`.
    fn stages(&self, device: &Device) -> bool;

    /// `tensor`'s contents in host memory, once they are ready.
    fn to_host(&self, tensor: &TensorHandle) -> Result<TensorHandle, StageError>;
}
