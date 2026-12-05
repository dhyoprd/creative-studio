# The Tensor Bus uses our own handle with an explicit sync token; v1 zero-copy is CUDA-in-process only

Engines exchange tensors and Frames only through core's Tensor Bus (ADR-0003). Its handle is our own struct rather than DLPack or Arrow. It records the device (CPU, CUDA ordinal, Metal registry id, Vulkan UUID, D3D12 LUID), the pointer or handle, dtype, shape, strides, and offset. It also carries an owner reference that keeps the memory alive and an explicit sync token: CPU-complete, CUDA event, `MTLSharedEvent`, or Vulkan timeline semaphore. DLPack has no sync token and none of candle, ort, or tch speaks it natively; arrow-rs cannot carry device memory yet. So dlpark is used only at plugin and Python boundaries, and Arrow only for host data and IPC. v1 guarantees zero-copy only between ML runtimes on CUDA within one process. Everything else goes through host memory, which is cheap on Apple Silicon's unified memory.

## Consequences

- Values on edges are immutable once produced. An executor that wants to work in place copies first.
- Provider outputs are always ingested into the local store before a downstream Node sees them. The still-valid source URL travels with the blob as a hint, so a downstream cloud Node may pass the URL instead of uploading again.
- Metal candle→wgpu sharing and CUDA→Vulkan interop are post-v1 feature flags (`interop-metal`, `interop-cuda`), gated on spikes. So is a burn/CubeCL spike for kernels native to wgpu. Sharing GPU memory across processes is deferred.
- `tch-rs` is dropped. candle is the primary local runtime and ort runs ONNX adapters.
