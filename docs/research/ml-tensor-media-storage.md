# Research: local ML runtimes, tensor bus, persistence and media I/O crate landscape

- **Date:** 2026-12-04
- **Feeds decision tickets:**
  - "Decide studio-core Execution DAG, tensor memory bus, persistence, and IPC protocol"
  - "Decide studio-media demux/encode pipeline and MIT/Apache-2.0 codec license strategy"
- **Scope:** `studio-ml` (ort / candle / tch-rs), the `studio-core` tensor memory bus (ML runtimes ↔ arrow-rs ↔ wgpu), local persistence, and `studio-media` (FFmpeg / GStreamer / platform codecs / pure-Rust codecs). Targets: macOS Apple Silicon (Metal) and Linux/Windows (Vulkan + CUDA).
- **Builds on:** [`docs/research/ui-wgpu-nodegraph.md`](https://github.com/dhyoprd/creative-studio/blob/research/ui-wgpu-nodegraph/docs/research/ui-wgpu-nodegraph.md) on branch `research/ui-wgpu-nodegraph` (commit `dce0729`), cited below as **[UI §n]**. That report covers the wgpu 30.0.2 side of interop: hal import of external memory, no export helpers, and the CUDA→Vulkan flow through ash + cudarc. Those facts are not re-derived here.
- **Method:** Primary sources only.
  - Versions, dates and licences come from the crates.io API (`https://crates.io/api/v1/crates/<name>`).
  - API claims come from the **published crate sources** downloaded from `static.crates.io`, or from the git tag where one exists:
    - ort `v2.0.0-rc.15`
    - candle-core 0.11.1 (`.cargo_vcs_info.json` → commit `59f8e903`; there is no `0.11.1` git tag)
    - tch 0.27.0, redb 5.0.1, surrealdb 4.0.2, ffmpeg-next 9.1.0, gstreamer 0.25.4, arrow-* 60.2.0, dlpark 0.11.3, cubecl-wgpu 0.11.4, objc2-metal 0.3.2
  - Licences come from the LICENSE files shipped in those crates.
  - FFmpeg's licence switches come from `configure` at tag `n9.1`.
  - Official pages: onnxruntime.ai, ffmpeg.org/legal, gstreamer.freedesktop.org, openh264.org, gnu.org GPL FAQ, Apple developer docs (JSON endpoint), NVIDIA CUDA EULA.
  - Context7 (`ctx7`) worked with `npm_config_cache="$TMPDIR/npm-cache"`. It was used only to cross-check candle features, and agreed with the source.
- **Nothing was compiled or run.** Every interop claim means "the API exists and is documented or implemented this way". Runtime behaviour is listed under [Unverified](#9-unverified--could-not-confirm).
- **Access anomaly:** during this session `github.com/microsoft/onnxruntime` and `api.github.com/repos/microsoft/onnxruntime` returned **HTTP 404**. ONNX Runtime facts therefore come from onnxruntime.ai, PyPI, and pyke's `ort-artifacts` build script, which still clones `https://github.com/microsoft/onnxruntime` ([build.ts L135](https://github.com/pykeio/ort-artifacts/blob/main/src/build.ts)). This is probably transient, but should be re-checked.

---

## 1. Summary and recommendation

### 1.1 Recommendation

| Area | Recommendation | Why (short) |
|---|---|---|
| **Local ML runtime** | **candle 0.11.1 as the primary in-process runtime** (`metal` on macOS, `cuda` on Linux/Windows). **ort 2.0.0-rc.15 as a second backend** for ONNX-exported adapters and preprocessors (depth, pose, segmentation, encoders). **tch-rs 0.27.0 is opt-in only** (feature off by default, never in release binaries by default) | candle is pure Rust and MIT OR Apache-2.0. It loads safetensors and GGUF natively, and exposes raw `MTLBuffer` and CUDA slices. ort brings the widest EP coverage (CoreML/CUDA/TensorRT/DirectML/WebGPU) via downloadable static binaries, and can wrap raw device pointers. tch needs a multi-GB libtorch pinned to exactly 2.15.0 |
| **Tensor bus** | A `studio-core` **`TensorHandle` descriptor modelled on DLPack** (device type + id, data pointer/handle, dtype, shape, strides, owner/deleter, sync token), with **dlpark 0.11.3** for DLPack FFI where needed. **arrow-rs 60.2 for host-side and IPC payloads only.** Zero-copy is a per-platform optimisation behind feature flags. **Host staging is the always-available baseline** | arrow-rs has **no** C Device Data Interface yet ([issue #10752](https://github.com/apache/arrow-rs/issues/10752) open; PR #10754 closed unmerged). None of ort/candle/tch exposes DLPack natively. All three expose raw device pointers |
| **Persistence** | **redb 5.0.1** for project metadata and asset manifests. A **separate vector index**, `hnsw_rs` 0.3.5 (pure Rust) to start, with `usearch` as the scale-up. **Arrow IPC/Parquet files** for bulk embeddings/latents. **Do not use surrealdb** | surrealdb 4.0.2, *including the embedded SDK crate*, is **Business Source License 1.1**. redb is MIT OR Apache-2.0 and pure Rust, but has had **5 major versions in 16 months** |
| **Media** | **Layered strategy:** (1) the default export/transcode path is an **FFmpeg subprocess** (system or separately downloaded **LGPL** build); (2) an optional `studio-media/ffmpeg-link` feature uses **ffmpeg-next 9.1.0 dynamically linked to an LGPL-only shared FFmpeg** for in-process decode; (3) a pure-Rust/permissive fallback uses **rav1e** (AV1 encode) and **openh264** (H.264, loading **Cisco's binary** for patent coverage); (4) platform encoders (**VideoToolbox / NVENC / Media Foundation / VA-API**) through FFmpeg's LGPL-compatible wrappers, later natively. **GStreamer is not primary** | FFmpeg itself says LGPL compliance = no `--enable-gpl`/`--enable-nonfree` + dynamic linking. libx264/libx265 are in FFmpeg's GPL list. Hardware encoders are *not* in the GPL/nonfree lists. A subprocess is "normally separate programs" per the FSF |

### 1.2 Version / licence / platform matrix

| Crate | Latest (date) | Licence (crates.io / shipped file) | macOS Apple Silicon | Linux/Windows CUDA | Build friction |
|---|---|---|---|---|---|
| `ort` | 2.0.0-rc.15 (2026-10-19) | MIT OR Apache-2.0. ONNX Runtime itself is MIT ([PyPI](https://pypi.org/pypi/onnxruntime/json)) | CoreML EP (+WebGPU build) | CUDA 13 + TensorRT (+NV TensorRT-RTX); DirectML on Windows | Default downloads **static** pyke builds of ORT **1.31.0** (upstream is 1.32.0, 2026-11-13). Alternatives: `load-dynamic`, or own build via `ORT_LIB_PATH` |
| `candle-core` | 0.11.1 (2026-10-31) | MIT OR Apache-2.0 | `metal` feature (objc2-metal) | `cuda`/`cudnn`/`nccl` (cudarc 0.19.10, dynamic-linking) | Metal: none. CUDA: **nvcc/CUDA toolkit at build time** (candle-kernels compiles PTX via `cudaforge`) |
| `tch` / `torch-sys` | 0.27.0 (2026-11-10) | MIT/Apache-2.0. libtorch is BSD-style ([LICENSE](https://github.com/pytorch/pytorch/blob/v2.15.0/LICENSE)) | `Device::Mps` | CUDA via libtorch | Needs **libtorch 2.15.0** exactly (system, `LIBTORCH`, Python torch, or `download-libtorch`). Static linking requires building PyTorch yourself |
| `safetensors` | 0.8.0 (2026-06-09) | Apache-2.0 | n/a | n/a | none |
| `dlpark` | 0.11.3 (2026-11-26) | Apache-2.0 | DLPack `kDLMetal` type only | `cudarc` feature | none |
| `arrow` (+`-array/-buffer/-data`) | 60.2.0 (2026-11-21) | Apache-2.0 (`arrow-array`: "Apache-2.0 AND MIT") | host only | host only | none |
| `cubecl-wgpu` / `burn` | 0.11.4 / 0.22.1 | MIT OR Apache-2.0 | wgpu 30 (shares the device) | wgpu 30 + CUDA runtime | none (alternative, see §3.5) |
| `redb` | 5.0.1 (2026-12-02) | MIT OR Apache-2.0 | ✓ | ✓ | none (pure Rust, MSRV 1.90) |
| `surrealdb` | 4.0.2 (2026-12-02) | **BSL 1.1** (crates.io "non-standard") | ✓ | ✓ | **licence blocker** |
| `hnsw_rs` | 0.3.5 (2026-10-09) | MIT/Apache-2.0 | ✓ | ✓ | none |
| `usearch` | 2.26.6 (2026-10-25) | Apache-2.0 | ✓ | ✓ | C++ via `cxx` |
| `lancedb` / `lance` | 0.42.1 / 15.0.0 (2026-11-30) | Apache-2.0 | ✓ | ✓ | Heavy (DataFusion, 80 direct deps). Pins **arrow ^59** |
| `ffmpeg-next` / `ffmpeg-sys-next` | 9.1.0 / 9.1.1 (2026-11-11) | **WTFPL** (wrapper). FFmpeg: LGPL-2.1+, or GPL with `--enable-gpl` | VideoToolbox via FFmpeg | NVENC/NVDEC via FFmpeg | Needs FFmpeg dev libs + clang (bindgen), or the `build` feature to compile FFmpeg (**static** → LGPL relinking burden) |
| `gstreamer` (gstreamer-rs) | 0.25.4 (2026-09-21) | MIT OR Apache-2.0. GStreamer is LGPL-2.1 | `vtenc`/`vtdec` via plugins | `nvcodec` via plugins | Needs GStreamer ≥1.14 SDK + pkg-config. Official installers recommended on macOS/Windows |
| `ffmpeg-sidecar` | 2.7.1 (2026-11-27) | MIT | subprocess | subprocess | **Auto-download fetches GPL builds** (§5.4) |
| `video-rs` | 0.13.0 (2026-11-20) | MIT OR Apache-2.0 | via ffmpeg-next | via ffmpeg-next | same as ffmpeg-next |
| `rsmpeg` | 0.18.0+ffmpeg.8.0 (2025-08-24) | MIT | | | Pinned to FFmpeg 8.0, 15 months old |
| `rav1e` | 0.8.1 (2025-06-16) | BSD-2-Clause + AOM Patent License 1.0 | ✓ | ✓ | NASM ≥2.14.02 for x86_64 asm |
| `openh264` / `-sys2` | 0.9.10 (2026-11-10) | BSD-2-Clause | ✓ | ✓ | `source` (cc + nasm) or `libloading` (Cisco binary) |
| `dav1d` / `rav1d` | 0.12.1 (2026-11-28) / 1.1.0 (2025-05-07) | MIT (binding) / BSD-2-Clause | ✓ | ✓ | dav1d needs system libdav1d |
| `objc2-video-toolbox` | 0.3.2 (2025-10-04) | Zlib OR Apache-2.0 OR MIT | ✓ | – | none |
| `windows` (Media Foundation) | 0.101.0 (2026-11-30) | MIT OR Apache-2.0 | – | Windows | none |
| `nvidia-video-codec-sdk` | 0.4.0 (2025-09-15) | MIT (SDK under NVIDIA licence) | – | ✓ | Needs NVIDIA Video Codec SDK 12.1 libs |
| `cros-codecs` (VA-API) | 0.0.6 (2025-06-18) | BSD-3-Clause | – | Linux | pre-1.0 |

All rows: [crates.io API](https://crates.io/api/v1/crates/ort) (substitute the crate name). The surrealdb licence comes from the shipped [`LICENSE`](https://github.com/surrealdb/surrealdb/blob/main/LICENSE) (§4.2).

### 1.3 Top trade-offs and risks (detail in §8)

1. **"Zero-copy tensor bus" is only partly achievable.** It is real in-process on CUDA (runtime↔runtime by raw pointer), plausible on Apple Silicon (candle `MTLBuffer` → wgpu `buffer_from_raw`, which needs the same `MTLDevice`; unverified), and costs one GPU-side copy for CUDA→Vulkan/wgpu ([UI §6.3]). Across processes and remote workers it is a host copy. arrow-rs cannot carry device buffers today.
2. **ort is still a release candidate.** rc.15 "fixes over 30 instances of undefined behavior". Prebuilt binaries have fixed EP combos (e.g. no CUDA+WebGPU; Linux CUDA build = CUDA 13 only). They also come from a single maintainer's CDN, though they are attested.
3. **redb major-version churn** (3.0 Aug-2025 → 5.0 Nov-2026; 5.0 changed `Option<&str>` encoding *silently* for custom `Value` impls). We need our own schema-version and migration layer.
4. **SurrealDB is BSL 1.1** with a "Database Service" restriction until 2030-11-03. Version 4.0 also dropped the RocksDB/TiKV/IndxDB KV features from the SDK crate.
5. **Codec licensing:** never link a GPL FFmpeg (`--enable-gpl`, libx264/x265) into the binary. H.264/HEVC *patent* exposure exists separately from copyright licence. Only Cisco's prebuilt OpenH264 binary carries a patent licence, and platform encoders shift royalties to the OS/GPU vendor.

---

## 2. Local ML / adapter crates

### 2.1 Maintenance snapshot

| | ort | candle | tch-rs |
|---|---|---|---|
| Latest | 2.0.0-rc.15, 2026-10-19 ([release](https://github.com/pykeio/ort/releases/tag/v2.0.0-rc.15)) | 0.11.1, 2026-10-31 ([crates.io](https://crates.io/api/v1/crates/candle-core)) | 0.27.0, 2026-11-10 ([crates.io](https://crates.io/api/v1/crates/tch)) |
| Release state | **Still RC.** rc.15 "fixes over 30 instances of undefined behavior … multiple memory leaks/memory safety issues were fixed" (release notes) | 0.x; breaking minors | 0.x; tracks each PyTorch release |
| Repo activity | pushed 2026-12-03; 7 open issues; 2.6k★ (`gh api repos/pykeio/ort`) | pushed 2026-12-03; **1,047 open issues**; 21.5k★ (`gh api repos/huggingface/candle`) | n/a |
| Upstream engine | ONNX Runtime **1.31.0** ([version-mapping.mdx](https://github.com/pykeio/ort/blob/v2.0.0-rc.15/docs/content/misc/version-mapping.mdx)); ORT 1.32.0 is out ([PyPI](https://pypi.org/pypi/onnxruntime/json), 2026-11-13) | itself | **libtorch v2.15.0** (README L21), released 2026-10-28 ([pytorch release](https://github.com/pytorch/pytorch/releases/tag/v2.15.0)) |
| MSRV | 1.92 ([Cargo.toml](https://github.com/pykeio/ort/blob/v2.0.0-rc.15/Cargo.toml)) | not declared in the crate | n/a |

### 2.2 Accelerator support and build friction

**ort** ([Cargo.toml features](https://github.com/pykeio/ort/blob/v2.0.0-rc.15/Cargo.toml), [prebuilt-binaries.mdx](https://github.com/pykeio/ort/blob/v2.0.0-rc.15/docs/content/misc/prebuilt-binaries.mdx), [dist.tsv](https://github.com/pykeio/ort/blob/v2.0.0-rc.15/ort-sys/build/download/dist.tsv), [linking.mdx](https://github.com/pykeio/ort/blob/v2.0.0-rc.15/docs/content/setup/linking.mdx)):
- **Defaults:** `download-binaries`, `copy-dylibs`, `api-31`, `ndarray`, `tls-native`. The download is a **statically-linked** ORT built by pyke.io ("ONNX Runtime … takes over an hour to compile").
- **Prebuilt feature sets per target (ORT 1.31.0):**
  - `aarch64-apple-darwin`: `coreml` or `coreml,webgpu`. **There is no x86_64 macOS build.**
  - `x86_64-pc-windows-msvc`: `directml`, `webgpu`, `openvino`, `nvrtx,directml`, `cuda13,tensorrt,nvrtx,directml`
  - `x86_64-unknown-linux-gnu`: none, `openvino`, `webgpu`, `nvrtx`, `migraphx`, `cuda13,tensorrt,nvrtx`
  - `aarch64-unknown-linux-gnu`: none, `cuda13,tensorrt,nvrtx`
- **Constraints:** x86-64 binaries need **x86-64-v3** (Haswell+). Linux binaries link **libc++**. "All Windows builds come with DirectML", "All macOS builds come with CoreML", "CUDA and TensorRT always ship together". Enabling `cuda` + `webgpu` together is a **compile error** (no such build).
- **CUDA runtime:** ORT built with CUDA 13.0 requires CUDA ≥13.0, and cuDNN 8 vs 9 are incompatible ([ORT CUDA EP](https://onnxruntime.ai/docs/execution-providers/CUDA-ExecutionProvider.html)). End users therefore need CUDA 13 + cuDNN 9 runtime libraries installed or shipped. Shipping them is governed by the NVIDIA EULA's redistribution terms ([CUDA EULA](https://docs.nvidia.com/cuda/eula/index.html)).
- **Escape hatches:**
  - `load-dynamic` (`ort::init_from(path)` / `ORT_DYLIB_PATH`) loads a user- or vendor-supplied `libonnxruntime` at runtime.
  - `ORT_LIB_PATH` points at a self-built static ORT.
  - Provenance: "Since rc.12, ort's prebuilt binaries are attested" (`gh attestation verify --owner pykeio`). The maintainer is "the only person with backend access to `cdn.pyke.io`".
- **EP notes from onnxruntime.ai:**
  - CoreML EP: "requires … macOS 10.15 or higher", and is listed as *preview* in the EP summary ([EP index](https://onnxruntime.ai/docs/execution-providers/), [CoreML EP](https://onnxruntime.ai/docs/execution-providers/CoreML-ExecutionProvider.html)).
  - DirectML: "**in sustained engineering** … new feature development has moved to WinML" ([DirectML EP](https://onnxruntime.ai/docs/execution-providers/DirectML-ExecutionProvider.html)).
  - The native WebGPU EP "uses **Dawn**", ships as a *plugin EP* shared library, and accepts a bring-your-own `WGPUInstance`/`WGPUDevice` pointer ([WebGPU EP](https://onnxruntime.ai/docs/execution-providers/WebGPU-ExecutionProvider.html)). That pointer is a Dawn object, **not a wgpu-rs device** (see §3).
  - EP fallback is silent unless `.error_on_failure()` is set ([execution-providers.mdx](https://github.com/pykeio/ort/blob/v2.0.0-rc.15/docs/content/perf/execution-providers.mdx)).

**candle** (`candle-core` 0.11.1 Cargo.toml, crate source):
- **Features:** `metal` (objc2-metal + candle-metal-kernels), `cuda` (cudarc + candle-kernels), `cudnn`, `nccl`, `cutile`, `accelerate`, `mkl`. There is no Vulkan/ROCm backend (also stated by the Context7 candle docs).
- **CUDA build:**
  - `candle-kernels/build.rs` compiles `.cu` → PTX with `cudaforge::KernelBuilder` ([build.rs](https://github.com/huggingface/candle/blob/main/candle-kernels/build.rs)), so **nvcc must be present at build time**.
  - cudarc is configured with `dynamic-linking` + `cuda-version-from-build-system`, so the CUDA driver/runtime is loaded at runtime.
  - CI and Windows builds need the CUDA toolkit. macOS Metal builds need nothing extra.
- **Metal:** the device comes from `MTLCopyAllDevices()[ordinal]` (`MetalDevice::new`, metal_backend/mod.rs L2024). Buffers use `StorageModeShared | HazardTrackingModeUntracked`; intermediates use `StorageModePrivate` (metal_backend/device.rs).

**tch-rs** (tch 0.27.0 README, `torch-sys/build.rs`):
- **libtorch sources:**
  - Needs libtorch **v2.15.0** from one of: the system (`/usr/lib/libtorch.so`), `LIBTORCH`, a Python torch (`LIBTORCH_USE_PYTORCH=1`), or the `download-libtorch` feature.
  - `download-libtorch` fetches CPU builds by default. `TORCH_CUDA_VERSION` accepts only `cu118|cu121|cu124|cu126|cu128` in build.rs.
  - On aarch64 macOS it pulls the **PyPI wheel** for 2.15.0.
- **Linking:** static linking (`LIBTORCH_STATIC=1`) requires compiling PyTorch yourself. "Windows debug and release builds are not ABI-compatible".
- **Packaging:** runtime needs `LD_LIBRARY_PATH`/`DYLD_LIBRARY_PATH` (README troubleshooting).
- **Devices:** `Device::{Cpu, Cuda(n), Mps, Vulkan}` (wrappers/device.rs).

### 2.3 Model formats and quantization

| | safetensors | GGUF | INT8 | FP8 | Other |
|---|---|---|---|---|---|
| **ort** | No native loader: ONNX + external-data files (`with_external_initializer_file_in_memory`, rc.15 notes). Safetensors weights must be converted to ONNX offline | **No** (ONNX graph format only) | **Yes**, QDQ/QOperator U8/S8 via ORT quantization tooling ([quantization docs](https://onnxruntime.ai/docs/performance/model-optimizations/quantization.html)); Int4/UInt4 `MatMulNBits` (opset 21) | Tensor element types `Float8E4M3FN/FNUZ`, `Float8E5M2/FNUZ` exist in ort ([element.rs](https://github.com/pykeio/ort/blob/v2.0.0-rc.15/src/value/impl_tensor/element.rs)). The quantization tooling page documents no FP8 path, and kernel coverage is EP-dependent (unverified) | f16/bf16 via `half` feature |
| **candle** | **Native**, mmap (`candle-core` depends on `safetensors ^0.8.0`; `candle-core/src/safetensors.rs`) | **Native**: `quantized/gguf_file.rs`, `GgmlDType` Q4_0…Q8_K incl. K-quants. Quantized kernels for **Metal** (`quantized/metal.rs`) and **CUDA** (`mmq_gguf`, `mmvq_gguf` in candle-kernels) | via GGUF Q8_0/Q8_1/Q8K | `DType::F8E4M3` (+ F6E2M3, F6E3M2, F4, F8E8M0 MX types) in dtype.rs. Metal: **storage/transfer only** (e.g. "unsupported const-set f8e4m3" bails, metal_backend/mod.rs L479); CUDA has more coverage (18 refs vs 5); cudarc `f8` feature on | candle-transformers ships `flux`, `mmdit` (SD3), `stable_diffusion`, `z_image`, `depth_anything_v2`, `segment_anything`, `dinov2`, `clip`/`openclip`, `siglip`, `whisper` ([models dir](https://github.com/huggingface/candle/tree/main/candle-transformers/src/models)). **No WAN / HunyuanVideo / SVD** |
| **tch** | Supported (`safetensors` dependency in tch Cargo.toml) | No | via TorchScript/PyTorch quantization | via libtorch `Float8_*` kinds (not individually verified) | Can load TorchScript (`CModule`); the security spec bans pickle, so `.pt` loading must be blocked by policy |

**Fit with the architecture spec:** the spec mandates "Safetensors format only; un-sanitized Pickle files are rejected" (architecture_specification(1).md §5). candle meets this natively. ort needs ONNX files; ONNX protobuf is not pickle, but it is a second weight format to checksum. tch brings TorchScript/pickle surfaces that the policy must actively disable.

---

## 3. Tensor bus: zero-copy / low-copy sharing

### 3.1 What each runtime exposes

| Runtime | Get raw device memory out | Wrap external device memory in | Stream/queue control | DLPack |
|---|---|---|---|---|
| **ort** | `Tensor::data_ptr()` / `data_ptr_mut()`. "may be a CUDA pointer" for EP-allocated tensors; check `memory_info().allocation_device()` ([impl_tensor/mod.rs L170-210](https://github.com/pykeio/ort/blob/v2.0.0-rc.15/src/value/impl_tensor/mod.rs)) | `unsafe TensorRefMut::from_raw(MemoryInfo, *mut c_void, Shape)`, documented for "raw device memory, e.g. … a raw CUDA buffer using cudarc" ([create.rs L265-291](https://github.com/pykeio/ort/blob/v2.0.0-rc.15/src/value/impl_tensor/create.rs)). `AllocationDevice::{CUDA, CUDA_PINNED, DIRECTML, HIP, OPENVINO_GPU, WEBGPU_BUFFER, …}` ([memory.rs L261-272](https://github.com/pykeio/ort/blob/v2.0.0-rc.15/src/memory.rs)). **No CoreML/Metal device allocator.** IoBinding can bind outputs into pre-allocated device tensors ([io-binding.mdx](https://github.com/pykeio/ort/blob/v2.0.0-rc.15/docs/content/perf/io-binding.mdx)) | CUDA: `unsafe CUDA::with_compute_stream(*mut ())` ([ep/cuda.rs L298-305](https://github.com/pykeio/ort/blob/v2.0.0-rc.15/src/ep/cuda.rs)). DML: `ort::ep::directml::api()` → `OrtDmlApi::CreateGPUAllocationFromD3DResource` ([directml.rs L119](https://github.com/pykeio/ort/blob/v2.0.0-rc.15/src/ep/directml.rs), ort-sys L705-709; usage per [ORT device-tensor doc](https://onnxruntime.ai/docs/performance/device-tensor.html)) | No |
| **candle** | `Tensor::storage_and_layout()` → `Storage::{Cpu, Cuda, Metal}`. CUDA: `CudaStorage::as_cuda_slice::<T>()` → `cudarc::CudaSlice` (device ptr). Metal: `MetalStorage::buffer()` → `candle_metal_kernels::metal::Buffer`, which is `AsRef<ProtocolObject<dyn MTLBuffer>>` + `Clone` (a `Retained`) (metal/buffer.rs L10-55) | CUDA: `CudaStorage::wrap_cuda_slice(CudaSlice<T>, CudaDevice)` + public `Tensor::from_storage(Storage, shape, BackpropOp::none(), false)` (cuda_backend/mod.rs L1308; tensor.rs L603). Metal: `MetalStorage::new(Arc<Buffer>, MetalDevice, count, dtype)` is public. **But `MetalDevice` can only be built from `MTLCopyAllDevices()[ordinal]`** (fields are `pub(crate)`), not from an externally supplied `MTLDevice` | CUDA: `CudaDevice::cuda_stream()`, `new_with_stream`. Metal: candle owns its command queue; buffers are `HazardTrackingModeUntracked`, so **external users must synchronise explicitly** | Not in candle. `dlpark` has a candle adapter, but it is **CPU-only** (`Storage::Cpu` else `UnsupportedDevice`, dlpark interop/candle/producer.rs L77) |
| **tch** | `Tensor::data_ptr()` (wrappers/tensor.rs L253) | `unsafe Tensor::from_blob(ptr, size, strides, kind, device)` with any `Device` (L469-500) | via libtorch (not wrapped) | Not wrapped in tch (libtorch has `at::fromDLPack`; unverified in tch) |
| **arrow-rs 60.2** | Host `Buffer` only | `unsafe Buffer::from_custom_allocation(NonNull<u8>, len, Arc<dyn Allocation>)` (arrow-buffer immutable.rs L157). Default `ALIGNMENT` 64 B (128 B on some targets) | – | **No C Device Data Interface.** No `ArrowDeviceArray` in arrow-data/-array 60.2.0 (grep). [Issue #10752](https://github.com/apache/arrow-rs/issues/10752) open (2026-08-19); [PR #10754](https://github.com/apache/arrow-rs/pull/10754) closed **unmerged** |
| **dlpark 0.11.3** | DLPack 1.3 versioned + legacy ABI; `DLDeviceType::{CUDA, CUDAHOST, Metal, …}` (ffi.rs) | Adapters: `ndarray`, `half`, `image`, `safetensors`, `pyo3`, `candle` (CPU), `cudarc` | – | Yes ([README](https://github.com/SunDoge/dlpark)) |

**Takeaways:**
- No runtime speaks DLPack, but all three expose **(pointer, device, dtype, shape)**, so a thin `TensorHandle` modelled on `DLManagedTensorVersioned` covers them. dlpark is a reasonable FFI carrier for plugins and Python sidecars, not a necessity.
- arrow-rs has **no device-memory story**. Use it for the **host side**: `FixedShapeTensor`/`VariableShapeTensor` canonical extension types exist in arrow-schema 60.2.0 (`src/extension/canonical/`). Also use it for Arrow IPC between processes and for persisted embedding tables.

### 3.2 Platform primitives used by the bus

- **wgpu 30.0.2** (from [UI §6.1]): hal-level `unsafe` import only.
  - Vulkan `texture_from_raw`, `texture_from_dmabuf_fd` (single-plane), external memory fd/win32 features, `add_wait_semaphore`.
  - Metal `buffer_from_raw` / `texture_from_raw`, `MTLSharedEvent` wait/signal.
  - DX12 `buffer_from_raw`/`texture_from_raw` + fences.
  - **No export helpers.** wgpu-hal Metal enumerates devices with `MTLCopyAllDevices()` ([metal/mod.rs L194](https://github.com/gfx-rs/wgpu/blob/v30.0.2/wgpu-hal/src/metal/mod.rs#L194)), the same call candle uses.
- **Metal** (objc2-metal 0.3.2 generated `MTLDevice.rs`; Apple docs):
  - `newSharedTextureWithDescriptor` / `newSharedTextureWithHandle` ("can be shared between process boundaries but not between different GPUs"; Apple: shared textures must be private storage, [makeSharedTexture](https://developer.apple.com/documentation/metal/mtldevice/makesharedtexture(descriptor:))).
  - `newTextureWithDescriptor_iosurface_plane` (IOSurface), `newSharedEvent` / `newSharedEventWithHandle`.
  - `newBufferWithBytesNoCopy_length_options_deallocator`, which needs a "**page-aligned pointer**" and a page-aligned length ([makeBuffer(bytesNoCopy:)](https://developer.apple.com/documentation/metal/mtldevice/makebuffer(bytesnocopy:length:options:deallocator:))). Arrow's default 64-byte alignment is therefore **not** enough. A host arena must allocate page-aligned memory and hand it to Arrow via `from_custom_allocation`.
- **CUDA**: cudarc 0.19.10 has safe `import_external_memory` → `MappedBuffer`. External semaphores exist as `sys` bindings only ([UI §6.2]).

### 3.3 Feasible paths per platform

| # | Path | macOS Apple Silicon (Metal) | Linux (Vulkan + CUDA) | Windows (Vulkan/DX12 + CUDA) | Verdict |
|---|---|---|---|---|---|
| A | ML runtime ↔ ML runtime, same process | candle↔candle native. ort (CoreML EP) has **no device tensors**: inputs and outputs are CPU tensors, so candle→ort is a host copy, which unified memory makes cheap. tch MPS ↔ candle Metal: unverified | **Zero-copy:** candle `as_cuda_slice` ptr → ort `TensorRefMut::from_raw(CUDA)` (and back via ort `data_ptr` → cudarc → `wrap_cuda_slice` if the `CudaSlice` can be constructed from a foreign pointer, unverified). tch `from_blob(Cuda)` / `data_ptr` | Same as Linux | **Do it** (CUDA). Share the stream: candle `cuda_stream()` → ort `with_compute_stream`. Same device ordinal and context required |
| B | ML tensor → wgpu viewport/compute, same process | **candle Metal `MTLBuffer` → `wgpu_hal::metal::Device::buffer_from_raw`** → `create_buffer_from_hal`. Needs the same `MTLDevice` object (both enumerate via `MTLCopyAllDevices`; identity **unverified**). Needs candle to flush/complete before wgpu reads (untracked hazards), or an `MTLSharedEvent` | **One GPU copy:** allocate an exportable `VkBuffer` (ash), export fd → cudarc import → `cuMemcpyDtoD` from the candle/ort tensor (or bind it as the ort IoBinding *output* via `from_raw`, which removes the copy for ort) → `create_buffer_from_hal` → compute pass unpacks latents ([UI §6.3]) | Same with opaque Win32 handle. Alternative: ort DirectML + `CreateGPUAllocationFromD3DResource` on a wgpu DX12 `ID3D12Resource` (needs the same D3D12 device; ort Rust only exposes the raw `OrtDmlApi`; unverified) | Feature-flagged optimisation (`interop-metal`, `interop-cuda`). All `unsafe`, and wgpu-hal signatures change every major (12-week cadence, [UI §4]) |
| C | ort WebGPU EP ↔ wgpu | Not shareable: the EP's `webgpuDevice` option takes a **Dawn** `WGPUDevice`, while wgpu-rs is a different implementation | same | same | **No** |
| D | Cross-process (headless studio-core ↔ UI) | IOSurface / `MTLSharedTextureHandle` (same GPU only) | dma-buf/opaque fd over `SCM_RIGHTS` | NT handle duplication | Defer (same conclusion as [UI §6.3]) |
| E | Remote GPU worker | host bytes | host bytes | host bytes | Always: safetensors bytes or Arrow IPC frames |
| F | **Host staging fallback** | `Queue::write_buffer`/`write_texture`. Unified memory → cheap | PCIe upload (1080p RGBA8 ≈ 8.3 MB/frame, [UI §5]) | same | **Baseline everywhere.** Correctness reference for A/B |

### 3.4 Honest fallback and suggested bus contract

- **Contract.** `TensorHandle { device: {Cpu, Cuda(ordinal), Metal(registry_id), Vulkan(uuid), D3D12(luid)}, ptr_or_handle, dtype, shape, strides, byte_offset, owner: Arc<dyn Any + Send + Sync>, ready: SyncToken }`.
  - `SyncToken` is one of: CPU-complete, CUDA event/stream, `MTLSharedEvent` + value, or Vulkan timeline semaphore + value.
  - The producer guarantees lifetime via `owner`. The consumer waits on `ready`.
  - This is DLPack's model plus an explicit sync token, which DLPack leaves to the stream argument.
- **Routing.** The DAG scheduler asks "same device + same API family?". If yes, it hands over the handle (zero-copy). If the device is the same but the API differs, it uses an interop adapter (one GPU copy). Otherwise it stages through host memory (`TensorHandle::Cpu`, page-aligned arena → also an Arrow `Buffer` via `from_custom_allocation`).
- Ship v1 with **only A (CUDA) + F**. Add B behind flags once the spikes in §8 pass.

### 3.5 Alternative worth a spike: wgpu-native ML (burn / CubeCL)

`cubecl-wgpu` 0.11.4 (used by burn 0.22.1, MIT OR Apache-2.0) depends on **wgpu ^30.0.0**, the same major as our renderer. It exposes `init_device(WgpuSetup { instance, adapter, device, queue, backend }, …)`, documented as "Useful when you want to share a device between CubeCL and other wgpu-dependent libraries" (cubecl-wgpu `src/runtime.rs` L390-420). Tensors computed this way are wgpu buffers on the renderer's own device, which is **true zero-copy into the viewport on every platform**. It does not provide candle's model zoo or GGUF kernels, so diffusion coverage would have to be checked. It is a candidate for small **post-processing and adapter kernels** (latent → RGB decode, tonemapping, de-flicker), not for the main generator.

---

## 4. Local persistence

### 4.1 Candidates

| | redb 5.0.1 | surrealdb 4.0.2 (embedded) | LanceDB 0.42.1 | rusqlite 0.43 + sqlite-vec 0.1.9 | Arrow IPC/Parquet files (arrow 60.2) |
|---|---|---|---|---|---|
| Licence | MIT OR Apache-2.0 | **BSL 1.1** (§4.2) | Apache-2.0 | MIT; sqlite-vec MIT/Apache-2.0 | Apache-2.0 |
| Model | ACID, MVCC, copy-on-write B+trees, typed tables, savepoints, crash-safe; multi-process access ([README](https://github.com/cberner/redb/blob/master/README.md)) | Multi-model DB (docs, graph, vector index feature `vector-index`) | Columnar (Lance format) on Arrow, vector + FTS indexes, DataFusion SQL | SQL + vec0 virtual tables | Plain columnar files |
| Pure Rust | Yes | Yes (core) | Yes, but very heavy (80 direct deps incl. datafusion*, object_store) | No (C SQLite) | Yes |
| Vector indexing | **None**, needs a separate index | Yes (HNSW in `surrealdb-idx`) | Yes | Brute-force/ANN via extension (pre-1.0) | None |
| Arrow version | n/a | n/a | **arrow ^59.2** (behind 60.2: two arrow majors in one tree) | n/a | 60.2 |
| Churn | 3.0 (2025-08-09) → 4.0 (2026-04-02) → 5.0 (2026-11-18) ([crates.io versions](https://crates.io/api/v1/crates/redb)) | 3.x → 4.0 (2026-11-03) dropped KV features | 0.x | stable | stable format |

**redb 5.0 details** ([CHANGELOG](https://github.com/cberner/redb/blob/master/CHANGELOG.md)):
- "The encoding of `Option<&str>`, `Option<String>`, `Option<bool>`, and `Option<char>` has been changed … not compatible". Custom `Value` impls using them "**will silently misread existing tables**".
- 4.0 fixed "a critical bug … could cause data loss".
- Multi-process read-write landed behind `experimental-multiprocess` in 4.3. 4.5's locking is "incompatible" with 4.3/4.4.
- MSRV 1.90, edition 2024.

### 4.2 SurrealDB licence (verified)

- The `surrealdb` 4.0.2 crate uses `license-file = "LICENSE"`, and the shipped LICENSE is **Business Source License 1.1**:
  - Licensed Work "SurrealDB 4.0".
  - Additional Use Grant: use is allowed "provided that you may not use the Licensed Work as a Database Service". "Database Service" means any offering "that enables third parties to create, manage, or control schemas or tables".
  - Change Date **2030-11-03** → Apache-2.0.
  - "The Business Source License … is not an Open Source license."
- The same licence ships in **`surrealdb-core` and `surrealdb-types` 4.0.2** (crate tarballs), so even the SDK and types crates are BSL. crates.io shows these as "non-standard".
- Only `surrealkv` 1.4.0 and `surrealdb-protocol` 0.15.0 are Apache-2.0 ([crates.io](https://crates.io/api/v1/crates/surrealkv)).
- The GitHub `main` LICENSE still reads "SurrealDB 3.0 … Change Date 2030-01-01" ([LICENSE](https://github.com/surrealdb/surrealdb/blob/main/LICENSE)), which differs from the 4.0.2 tarball.
- `surrealdb` 4.0.2 exposes only `kv-mem` and `kv-surrealkv`. 3.3.5 also had `kv-rocksdb`, `kv-tikv` and `kv-indxdb` ([crates.io 3.3.5](https://crates.io/api/v1/crates/surrealdb/3.3.5) vs [4.0.2](https://crates.io/api/v1/crates/surrealdb/4.0.2)).

**Why it matters:**
- An `MIT OR Apache-2.0` project can depend on BSL code, but the *distributed* product is then not fully open source until 2030.
- Downstream users who build a hosted studio (letting third parties "create, manage, or control schemas or tables") would need a commercial licence.
- `cargo deny` would flag it.

**Recommendation: exclude.**

### 4.3 Fit by use

| Need | Recommended | Notes |
|---|---|---|
| Project metadata (graph, nodes, params, timelines, settings) | **redb** tables keyed by ULID/UUID, with values as versioned bincode/postcard or JSON | Wrap in our own `schema_version` + migration step. Avoid `Option<&str>`-style redb-native types in long-lived tables (5.0 lesson). Consider pinning `~5.0` |
| Asset manifests (content hash → path, size, MIME, provenance, licence, model checksums for the SHA-256 policy) | **redb** + content-addressed blob dir | Ensure blob writes are durable before the manifest commit (two-phase). redb is crash-safe by default |
| Embedding / latent **vector index** (character lock, asset search) | **Separate crate.** `hnsw_rs` 0.3.5 (pure Rust, MIT/Apache-2.0, rayon, 2026-10-09). Scale-up: `usearch` 2.26.6 (Apache-2.0, C++ via cxx). `arroy` 0.9.0 (MIT) needs LMDB via `heed` (a second storage engine) | Store vectors once (Arrow IPC/Parquet or redb blobs) and treat the ANN index as a rebuildable cache. `instant-distance` (last release 2023-06) and `hora` (2021) are stale ([crates.io](https://crates.io/api/v1/crates/instant-distance)) |
| Bulk latents / frame caches / analytics | **Arrow IPC (Feather) / Parquet files** per shot | Same format as the bus's host payloads. Memory-mappable. LanceDB is an optional upgrade if we want SQL + ANN in one, at the cost of DataFusion and an arrow-major skew (59 vs 60) |

---

## 5. Media I/O

### 5.1 FFmpeg licensing (primary: [ffmpeg.org/legal](https://ffmpeg.org/legal.html), [configure @ n9.1](https://github.com/FFmpeg/FFmpeg/blob/n9.1/configure))

- **Base licence:** "FFmpeg is licensed under the … LGPL version 2.1 or later. However, FFmpeg incorporates several optional parts … covered by the GPL version 2 or later. If those parts get used the GPL applies to all of FFmpeg." "Not available under any other licensing terms".
- **FFmpeg's own LGPL checklist:**
  - Compile **without `--enable-gpl` and without `--enable-nonfree`**.
  - **Use dynamic linking.**
  - Distribute the exact corresponding FFmpeg source plus configure line and diff.
  - Credit FFmpeg in about box, EULA and download pages.
  - Do not rename DLLs to obfuscated names.
  - "Make sure your program is not using any GPL libraries (notably libx264)."
- **GPL-triggering external libs** (`EXTERNAL_LIBRARY_GPL_LIST`, configure L2005): avisynth, frei0r, libcdio, libdavs2, libdvdnav, libdvdread, librubberband, libvidstab, **libx264, libx265**, libxavs, libxavs2, libxvid.
  - Also GPL-only internal filters, e.g. `boxblur`, `colormatrix`, `cropdetect`, `delogo`, `eq`, `hqdn3d`, `mpdecimate`, `nnedi` (`*_filter_deps="gpl"`, L4132-4206).
- **Nonfree (unredistributable):** decklink, **libfdk_aac**, libfdk_xhe_aac, libmpeghdec (L2021), plus `cuda_nvcc`, `cuda_sdk` (`HWACCEL_LIBRARY_NONFREE_LIST`, L2169).
- **Version3 (→ LGPLv3/GPLv3):** gmp, libaribb24, libastcenc, liblensfun, libopencore_amr*, libvo_amrwbenc, mbedtls, rkmpp (L2028). GPLv3: libsmbclient.
- **Hardware encoders are LGPL-compatible:**
  - `nvenc_deps="ffnvcodec"` (L3571), `h264_nvenc`/`av1_nvenc` depend only on nvenc.
  - `h264_videotoolbox`/`hevc_videotoolbox` depend on `pthreads` (L3783-3785).
  - `h264_mf_encoder_deps="mediafoundation"` (L3611).
  - `vaapi_encode_deps="vaapi"` (L3537).
  - None is in the GPL or nonfree lists. (`libnpp` "has been removed", L4771.)
- **Patents are separate from copyright:** ffmpeg.org's patent mini-FAQ quotes the H.264 patent notices and states the project cannot say what is patented ([legal](https://ffmpeg.org/legal.html#patents)).

**Consequences for `MIT OR Apache-2.0`:**

| Integration | Licence effect on our binary | Verdict |
|---|---|---|
| ffmpeg-next → **LGPL shared** FFmpeg (no gpl/nonfree), dynamically linked | Our code stays MIT/Apache. We must ship FFmpeg source + notices and allow library replacement | **OK** (optional feature) |
| ffmpeg-next `build` feature (`build = ["static"]`, compiles FFmpeg into the binary) | Static LGPL needs relinkable object files per LGPL-2.1 §6. FFmpeg's checklist says use dynamic | **Avoid** for releases |
| Any FFmpeg with `--enable-gpl` (x264/x265 etc.) linked in-process | The whole distributed binary must be GPL-compatible, i.e. effectively GPL | **Never** |
| `--enable-nonfree` (fdk-aac) | Not redistributable | **Never** |
| FFmpeg **subprocess** (CLI over pipes/args) | FSF: "pipes, sockets and command-line arguments are communication mechanisms normally used between two separate programs", unless the "semantics … are intimate enough" ([GPL FAQ #MereAggregation](https://www.gnu.org/licenses/gpl-faq.html#MereAggregation)) | **OK**, even with a user-supplied GPL ffmpeg. If *we* bundle a GPL ffmpeg binary, we must still comply with GPL for that binary (source offer) |

### 5.2 Rust FFmpeg bindings

- **ffmpeg-next 9.1.0 / ffmpeg-sys-next 9.1.1** (2026-11-11), WTFPL.
  - Its own README: "This crate is currently in **maintenance mode** … Any PR to improve existing API is unlikely to be merged". The README still says "3.4 til 8.0", though the crate tracks FFmpeg 9.1 (tags `n9.1` exist; [FFmpeg tags](https://github.com/FFmpeg/FFmpeg/tags)).
  - "minor versions may behave like semver major versions".
  - 99 open issues, pushed 2026-11-30 (`gh api repos/zmwangx/rust-ffmpeg`).
  - The sys crate's `build-*` features include `build-license-gpl`, `build-license-nonfree`, `build-lib-x264/x265`, `build-videotoolbox`, `build-nvenc`, `build-vaapi`, `build-vulkan`. **Our Cargo features must never enable the gpl/nonfree ones**, which should be enforced in CI.
  - WTFPL is permissive but unusual. Add it explicitly to the `cargo-deny` allow list.
- **video-rs 0.13.0** (MIT OR Apache-2.0, 2026-11-20): a higher-level encode/decode on ffmpeg-next, with the same linking rules.
- **rsmpeg 0.18.0+ffmpeg.8.0** (MIT): last release 2025-08-24, pinned to FFmpeg 8.0. Not current.
- **ac-ffmpeg 0.19.0** (MIT): last release 2025-05-16.

### 5.3 GStreamer

- gstreamer-rs crates are "licensed under either of Apache-2.0 or MIT". "GStreamer itself is licensed under the LGPL 2.1" ([gstreamer 0.25.4 README](https://gitlab.freedesktop.org/gstreamer/gstreamer-rs/-/blob/main/README.md)).
- Needs GStreamer ≥1.14 dev packages + pkg-config. On macOS they "recommend using the official GStreamer binaries over Homebrew". Windows needs MSVC/MinGW-matching installers and a correct `pkg-config.exe` (same README).
- **Plugin licensing policy** ([GStreamer licensing FAQ](https://gstreamer.freedesktop.org/documentation/frequently-asked-questions/licensing.html)):
  - "all code going into our core packages is LGPL". Plugins are LGPL, with older BSD/MIT code allowed.
  - "We do not accept GPL code to be added to our plugins modules, but we do accept LGPL-licensed plugins using an external **GPL library**". x264enc (ugly) is the typical case, so the *effective* licence depends on which plugins are installed.
  - "We also do not allow plugins … into our core, base or good packages if they have known **patent issues** … those plugins would need to go into our gst-plugins-ugly module."
- **Verdict:** licence-wise equivalent to an LGPL FFmpeg linked dynamically, and arguably cleaner, because users pick plugins at runtime. Build and installation friction on macOS/Windows is higher, and it adds a second media stack beside FFmpeg. **Not primary.** Reconsider only if we need a pipeline graph for live capture/streaming.

### 5.4 Subprocess approach

- The FFmpeg CLI over stdin/stdout (raw frames in via `-f rawvideo`, encoded out to a file or pipe) is licence-clean (§5.1), works with whatever FFmpeg the user has, and isolates crashes.
  - Cost: a CPU copy of every frame through a pipe (1080p RGBA ≈ 8.3 MB/frame), and no GPU surface handoff.
  - Hardware encoders still work inside the child (`-c:v h264_videotoolbox` / `h264_nvenc` / `h264_mf` / `h264_vaapi`).
- **ffmpeg-sidecar 2.7.1** (MIT) wraps this. Its auto-download points at the following ([download.rs L31-55](https://github.com/nathanbabcock/ffmpeg-sidecar/blob/main/src/download.rs)):
  - gyan.dev "release-essentials" (Windows). gyan.dev: "All builds are … static and licensed as **GPLv3**" ([gyan.dev](https://www.gyan.dev/ffmpeg/builds/)).
  - BtbN `…-linux64-**gpl**-9.0` (Linux).
  - Third-party macOS builds.
  - **Do not ship its auto-download as-is.** Point it at BtbN **`lgpl` / `lgpl-shared`** variants ("Lacking libraries that are GPL-only. Most prominently libx264 and libx265", [BtbN README L58-63](https://github.com/BtbN/FFmpeg-Builds/blob/master/README.md)) or at our own LGPL build, or let the user supply ffmpeg.

### 5.5 Platform codecs and pure-Rust options

| Option | Licence | Codec / patent notes | Status |
|---|---|---|---|
| **VideoToolbox** (macOS) via `objc2-video-toolbox` 0.3.2 | Zlib OR Apache-2.0 OR MIT | H.264/HEVC/ProRes encode/decode in OS. Patent royalties sit with the OS vendor (general understanding, not verified per codec). CVPixelBuffer ↔ IOSurface ↔ `MTLTexture` ([UI §6.1]) gives a zero-copy decode→wgpu path | Bindings current (2025-10) |
| **NVENC/NVDEC** via `nvidia-video-codec-sdk` 0.4.0 | MIT wrapper. NVIDIA SDK licence for libs | Targets SDK 12.1.14 / CUDA 12.2 ([README](https://github.com/ViliamVadocz/nvidia-video-codec-sdk)). Needs `libnvidia-encode`/`nvcuvid` | Small project, 2025-09 |
| **Media Foundation** via `windows` 0.101.0 | MIT OR Apache-2.0 | OS codecs | current |
| **VA-API** via `cros-codecs` 0.0.6 | BSD-3-Clause | Linux only, pre-1.0, 2025-06 | early |
| **rav1e** 0.8.1 (AV1 encode) | BSD-2-Clause + **AOMedia Patent License 1.0** ([PATENTS](https://github.com/xiph/rav1e/blob/master/PATENTS)) | Royalty-free AV1. NASM ≥2.14.02 for x86_64 asm ([README](https://github.com/xiph/rav1e/blob/master/README.md)). Last release 2025-06, repo active 2026-11 | stable |
| **dav1d** 0.12.1 / **rav1d** 1.1.0 (AV1 decode) | MIT binding over BSD-2 libdav1d / BSD-2 pure Rust | Royalty-free | ok |
| **openh264** 0.9.10 | BSD-2-Clause (wrapper + Cisco source) | Features `source` (default: compiles bundled source) or `libloading` ("You'll need to provide Cisco's prebuilt library", [README](https://github.com/ralfbiedert/openh264-rs)). **Only Cisco's binary** is "licensed under Cisco's AVC/H.264 Patent Portfolio License from MPEG LA, at no cost to you" ([BINARY_LICENSE](https://www.openh264.org/BINARY_LICENSE.txt), [openh264.org](https://www.openh264.org/)). The compiled-from-source path carries **no** patent licence | Use `libloading` + runtime download of Cisco's binary for distributed builds |
| Containers | `mp4` 0.14.0 MIT (last release **2023-08**), `re_mp4` 0.6.0 MIT (2026-11), `matroska-demuxer` 0.8.1 (Zlib/MIT/Apache) | – | Pure-Rust MP4 *muxing* is thin. FFmpeg remains the practical muxer |

**Recommended codec strategy (for the media ticket):**
- **Default export targets:** AV1 (rav1e, or `av1_nvenc`/VideoToolbox where available) and H.264 via **platform encoders** (VideoToolbox / NVENC / MF / VA-API through an LGPL FFmpeg or subprocess), falling back to Cisco OpenH264.
- **Never ship x264/x265.** Users who want them can point the subprocess backend at their own GPL ffmpeg.

---

## 6. Licence compatibility summary for `MIT OR Apache-2.0`

| Status | Items |
|---|---|
| **Compatible (permissive)** | ort, candle*, tch (+ PyTorch BSD-style), safetensors (Apache-2.0), dlpark (Apache-2.0), arrow (Apache-2.0; arrow-array "Apache-2.0 AND MIT"), cubecl/burn, redb, hnsw_rs, usearch (Apache-2.0), lancedb (Apache-2.0), arroy (MIT), gstreamer-rs bindings, objc2-*, windows, rav1e/rav1d/openh264 (BSD-2), cros-codecs (BSD-3), ffmpeg-sidecar (MIT), ONNX Runtime (MIT) |
| **Permissive but unusual** | ffmpeg-next/ffmpeg-sys-next (**WTFPL**): allow explicitly in cargo-deny |
| **Weak copyleft (OK with conditions)** | FFmpeg LGPL-2.1+ and GStreamer LGPL-2.1, **dynamically linked**, with source and notices. symphonia (MPL-2.0, file-level copyleft; relevant if `studio-audio` uses it) |
| **Incompatible for in-process use** | FFmpeg built with `--enable-gpl` (libx264, libx265, …), `--enable-nonfree` (fdk-aac), GPL GStreamer plugins loaded in-process |
| **Not open source** | **surrealdb / surrealdb-core / surrealdb-types 4.0.2 (BSL 1.1)** |
| **Third-party binary terms** | NVIDIA CUDA/cuDNN/TensorRT redistributables (NVIDIA EULA; the EULA also puts responsibility for codec licences on the user: "Audio and Video Encoders and Decoders … your sole responsibility to obtain any additional third-party licenses", [CUDA EULA §2.4](https://docs.nvidia.com/cuda/eula/index.html)). Cisco OpenH264 binary (BSD + MPEG LA terms) |

---

## 7. Proposed feature layout (illustrative)

- `studio-ml`
  - `candle-metal` (default on macOS), `candle-cuda` (default on Linux/Windows CI images that have nvcc)
  - `ort` (with `ort/download-binaries` for dev, `ort/load-dynamic` for release packaging), `ort-coreml`, `ort-cuda`, `ort-directml`
  - `tch` (off by default)
- `studio-core`: `interop-cuda`, `interop-metal`. Staging path always compiled.
- `studio-media`
  - `ffmpeg-cli` (default), `ffmpeg-link` (ffmpeg-next, dynamic only; CI asserts `ffmpeg -L`/`avcodec_license()` is LGPL)
  - `rav1e`, `openh264` (libloading), `videotoolbox`, `nvenc`

---

## 8. Open risks and questions for the decision tickets

### "Decide studio-core Execution DAG, tensor memory bus, persistence, and IPC protocol"

1. **Bus scope.** Is "zero-copy" a v1 requirement or an optimisation? Recommendation: v1 = same-device CUDA handoff + host staging. Metal and Vulkan interop come behind flags after spikes.
2. **Spike: candle ↔ wgpu on Metal.** Does `MTLCopyAllDevices()` return the *same* `MTLDevice` object to candle and wgpu-hal, so that a candle `MTLBuffer` can be used through `buffer_from_raw`? What sync is needed, given candle's `HazardTrackingModeUntracked` buffers and its own command queue: `flush_and_wait`, or `MTLSharedEvent`?
3. **Spike: ort output → exported Vulkan memory.** Bind an ort CUDA IoBinding output with `TensorRefMut::from_raw` pointing at cudarc-imported Vulkan memory, which would make ort→wgpu copy-free. Also check whether cudarc can build a `CudaSlice` over foreign memory so candle can do the same (`wrap_cuda_slice`).
4. **DLPack or our own struct?** Recommendation: own `TensorHandle` + `SyncToken`, with dlpark at plugin/Python boundaries. Revisit if arrow-rs lands the C Device Data Interface (#10752).
5. **Runtime set.** Do we keep tch-rs at all? It costs libtorch 2.15.0 pinning, GB-scale artefacts and Windows ABI pitfalls, and conflicts with the pickle ban. Recommendation: opt-in only, or drop.
6. **ort packaging.** Should we rely on pyke's CDN binaries (attested; single maintainer; ORT 1.31 while upstream is 1.32), or build ORT ourselves in CI and use `load-dynamic`? What is the policy for CUDA 13 + cuDNN 9 runtime distribution (NVIDIA EULA)?
7. **Persistence.** Adopt redb with our own schema versioning, and pin `~5.0` given the major-version cadence. The vector index is a separate rebuildable cache (`hnsw_rs`). Bulk latents and embeddings go in Arrow IPC/Parquet. Confirm that **SurrealDB is excluded** (BSL 1.1).
8. **IPC payloads.** Use Arrow IPC for host tensors and frames between processes and remote workers (zero-parse, memory-mappable), and safetensors for weight-like payloads. GPU handle sharing across processes is deferred ([UI §8.7]).

### "Decide studio-media demux/encode pipeline and MIT/Apache-2.0 codec license strategy"

1. **Default backend.** Use the FFmpeg **subprocess** (licence-clean; works with any user FFmpeg) or in-process **ffmpeg-next + LGPL shared FFmpeg** (lower latency, frame-accurate decode, more compliance work). Recommendation: subprocess by default, `ffmpeg-link` optional.
2. **Which FFmpeg do we ship, if any?** BtbN `lgpl-shared`, our own CI build with a published configure line, or none (user-supplied)? Do not adopt ffmpeg-sidecar's default GPL downloads.
3. **H.264/HEVC patent posture.** Use platform encoders first and Cisco OpenH264 via `libloading`. Never use x264/x265 in our distributions. Do we need legal review for HEVC export?
4. **ffmpeg-next maintenance risk.** It is maintenance-mode, with semver-breaking minors, WTFPL, and no new APIs accepted. Do we accept this or fork? video-rs sits on top of it and inherits the risk.
5. **Zero-copy decode → viewport.** VideoToolbox → IOSurface → `MTLTexture` → wgpu `texture_from_raw` on macOS, and NVDEC/VA-API → dma-buf on Linux ([UI §6.3]). This needs platform-native decode rather than the FFmpeg CLI. Is that in v1 scope?
6. **Pure-Rust MP4 muxing** is weak (`mp4` crate last released 2023-08). This is another reason FFmpeg stays in the loop for container work.

---

## 9. Unverified / could not confirm

- **Nothing was compiled or run.** Build friction is taken from documentation and build scripts.
- `microsoft/onnxruntime` GitHub returned HTTP 404 during this session. ORT facts come from onnxruntime.ai, PyPI and pyke's docs. The ORT licence (MIT) is from PyPI metadata, not the LICENSE file.
- Whether candle and wgpu-hal receive pointer-identical `MTLDevice` objects from `MTLCopyAllDevices()`, which is required for sharing `MTLBuffer`s.
- Whether `cudarc` can build a `CudaSlice<T>` over externally imported memory (needed for candle `wrap_cuda_slice` without a copy). ort's `from_raw` accepts any pointer.
- ort/ORT FP8 kernel coverage per EP. candle FP8 compute coverage on CUDA (only reference counts were checked; Metal is storage-only).
- tch-rs: what `data_ptr()` returns for `Device::Mps` tensors, and whether libtorch DLPack is reachable from tch.
- ort DirectML + wgpu DX12 sharing (requires passing the same `ID3D12Device`/queue into the DML EP; only the raw `OrtDmlApi` is exposed in ort).
- Whether `newSharedTextureWithDescriptor` storage mode is strictly `.private` (taken from the Apple doc JSON fragment).
- VideoToolbox / Media Foundation patent-royalty coverage. This is a general industry understanding and is not established by a primary source here.
- burn/CubeCL's suitability for diffusion workloads (only device-sharing API and wgpu version were verified).
- LanceDB's build requirements beyond its dependency list (e.g. protoc).
