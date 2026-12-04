# Enterprise Architecture Specification: Open-Source AI Creative Studio Engine (`studio-engine`)

## 1. System Vision & Paradigm

The engine is engineered as a decoupled, multi-crate Rust workspace designed for **ultra-low latency spatial and temporal media production**. It supports local compute backends, hybrid edge execution, and distributed GPU cluster routing. 

It provides an end-to-end framework matching and exceeding commercial platforms (e.g., Higgsfield, Runway, ComfyUI, Midjourney) by supporting:
* **Multi-Modal Generation:** Text, Image, Video, Audio, Speech, 3D Mesh, and 3D Gaussian Splatting (3DGS).
* **Agentic Orchestration:** Graph-based prompt parsing, intent analysis, score-based multi-model routing, and dynamic fallbacks.
* **Spatial & Temporal Guidance:** Camera vector control, depth-map adapters, pose extraction, lip-sync alignment, and motion swapping (Genjutsu).
* **Production Pipeline:** WebGPU rendering engine, non-linear video editing (NLE) core, automated marketing analytics, and Wasm plugin extensions.

---

## 2. High-Level System Architecture

```
                               ┌────────────────────────────────────────────────────────┐
                               │                      studio-ui                         │
                               │  (egui / Node Graph / 3D Spatial Canvas / Timeline)    │
                               └───────────────────────────┬────────────────────────────┘
                                                           │ User Actions / Signal Streams
                                                           ▼
                               ┌────────────────────────────────────────────────────────┐
                               │                     studio-agent                       │
                               │   (Intent Parser, Storyboarder, Model Router Engine)   │
                               └───────────────────────────┬────────────────────────────┘
                                                           │ Directed Execution Graph (DAG)
                                                           ▼
┌─────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┐
│                                                           studio-core                                                           │
│                                (Async DAG Scheduler, Tensor Memory Bus, IPC & Edge Cluster Router)                              │
└──────┬────────────┬─────────────┬───────────────┬────────────────┬────────────────┬──────────────┬──────────────┬───────────────┘
       │            │             │               │                │                │              │              │
       ▼            ▼             ▼               ▼                ▼                ▼              ▼              ▼
 ┌──────────┐ ┌──────────┐ ┌───────────┐ ┌────────────────┐ ┌───────────────┐ ┌──────────────┐ ┌──────────┐ ┌─────────────┐
 │studio-ml │ │studio-3d │ │studio-vfx │ │  studio-audio  │ │studio-editing │ │studio-render │ │studio-biz│ │ studio-wasm │
 │(DiT/VAE) │ │(3D/Splat)│ │(SVG/Styles│ │(LipSync/Audio) │ │(Motion/Inpaint│ │ (WGPU Canvas)│ │(Analytics│ │ (Ext/Plugins│
 └──────────┘ └──────────┘ └───────────┘ └────────────────┘ └───────────────┘ └──────────────┘ └──────────┘ └─────────────┘
```

---

## 3. Comprehensive Crate Breakdown

### 1. `studio-core` (Execution Engine & Orchestration Kernel)
* **Execution DAG:** Asynchronous, non-blocking directed graph runner driven by `tokio`.
* **Zero-Copy Tensor Memory Bus:** Manages shared memory buffers (`Arrow`/C-ABI GPU pointers) to pass tensors between ML backends and rendering viewports without host RAM copies.
* **Distributed Compute Scheduler:** Manages local VRAM bounds, falling back dynamically to remote GPU providers (Fal.ai, Replicate, RunPod, AWS EC2) via gRPC/REST APIs.
* **IPC Bridge:** High-throughput WebSocket and IPC interface for external frontend control.

### 2. `studio-agent` (Intent Analysis & Intelligent Model Router)
* **Intent Classifier:** Parses complex natural language scripts into discrete multi-scene visual components, camera keyframes, character profiles, and lighting directives.
* **Scored Model Routing Engine:** Evaluates visual requirements against model score matrices to select optimal pipelines (e.g., routing photorealistic faces to *Soul*, text rendering to *Nano Banana Pro*, complex video keyframes to *Seedance*, 3D assets to *Tripo3D*).
* **Multi-Shot Storyboard Engine:** Auto-generates node networks, scene keyframes, and prompt variations across temporal sequences.

### 3. `studio-ml` (Foundational Generative Runtime)
* **Unified ML Traits:** Dynamic backend support for ONNX Runtime (`ort`), LibTorch (`tch-rs`), and pure Rust inference (`candle`).
* **Diffusion Transformers (DiT):** Support for WAN 2.1, HunyuanVideo, Stable Video Diffusion, and Flux architectures.
* **ControlNet & Adapter Core:** Spatial guidance (Depth, Canny, OpenPose, Normals) and Character Lock (Soul ID face embedding adapters).
* **Quantization Engines:** Native support for FP8, INT8, and GGUF quantization to maximize local VRAM efficiency.

### 4. `studio-3d` (Spatial Mesh & Gaussian Splatting Engine)
* **Generative 3D Mesh Pipeline:** Interfaces with text-to-3D models (Tripo3D, Meshy, InstantMesh) producing `.glb`/`.gltf` meshes.
* **3D Gaussian Splatting (3DGS):** Parses point clouds and splat files (`.ply`) for real-time 6-DoF spatial camera traversal.
* **Depth-to-Mesh Projection:** Converts depth maps generated during video synthesis into 3D proxy geometries for WGPU spatial rendering.

### 5. `studio-audio` (Voice, Foley & Phoneme Engine)
* **Speech & Phoneme Extraction:** Parses audio streams into time-coded phoneme matrices for facial lip-syncing (Wav2Lip / SadTalker algorithms).
* **Joint Audio-Visual DiT:** Synchronizes generation of ambient soundscapes, foley, and multi-speaker dialogue tracks directly alongside video latent denoising.
* **Multi-Voice TTS Integration:** Connects local and cloud voice generation services (ElevenLabs, Coqui) with pitch and emotion control parameters.

### 6. `studio-editing` (Advanced Video Control & Motion Swap)
* **Motion Swap (Genjutsu Core):** Extracts skeletal poses, motion vectors, and optical flows from reference clips and maps them onto target generated avatars.
* **Mask & Region Inpainting:** Executes spatial-temporal masks to alter localized video regions (e.g., clothing, backgrounds, objects) without affecting unmasked areas.
* **Temporal Boundary Lock:** Ensures precise first-and-last frame matching for infinite loops and multi-shot video extensions.

### 7. `studio-vfx` (Vectorization & Neural Upscaling)
* **Raster-to-Vector Engine:** Converts generated 2D/3D frames into sharp, resolution-independent SVG assets.
* **Neural Latent Upscalers:** Spatial-temporal frame interpolation (RIFE/FLAVR) and super-resolution upscalers (ESRGAN, Real-Causal-VAE) up to 4K/8K.
* **Style Transfer Filters:** Neural style transfer for webtoon, anime, and cinematic color grading palettes.

### 8. `studio-render` (Real-Time WGPU Render Core)
* **Cross-Platform WebGPU Engine:** Pure Rust graphics execution via `wgpu` and custom WGSL compute shaders.
* **Real-time Latent Viewport:** Live streaming of denoising latents and composited frame sequences directly into the UI canvas.
* **Virtual Camera System:** Keyframed 3D spatial camera controls (dolly, pan, tilt, roll, zoom, focal length) projecting spatial keyframes directly into ML adapters.

### 9. `studio-biz` (Creative Analytics & Growth Agents)
* **Hook Strength Evaluator:** AI agent analyzing initial frame saliency, motion dynamics, and pacing to score content retention potential.
* **Format Adapters:** Auto-crops, re-frames, and restructures video assets for TikTok, Instagram Reels, YouTube Shorts, and widescreen cinema.
* **Script Hook Generator:** Generates visual and textual variation hooks optimized for performance marketing campaigns.

### 10. `studio-wasm` (Extensible Plugin Architecture)
* **Wasmtime Runtime:** Embedded WebAssembly sandbox allowing third-party developers to write custom node operations, shaders, and model parsers in C/C++/Rust without recompiling the core application.

---

## 4. End-to-End Data & Latent Flow

```
                      [ Raw Prompt / Script / Audio / Reference Video ]
                                              │
                                              ▼
                                   ┌─────────────────────┐
                                   │    studio-agent     │ ──► Generates Scene Graph, Storyboard,
                                   └──────────┬──────────┘     & Model Routing Matrix
                                              │
       ┌──────────────────────────────────────┼──────────────────────────────────────┐
       ▼                                      ▼                                      ▼
┌──────────────┐                       ┌──────────────┐                       ┌──────────────┐
│  studio-3d   │                       │ studio-audio │                       │studio-editing│
│(Mesh/3DGS)   │                       │ (Phonemes)   │                       │(Motion/Poses)│
└──────┬───────┘                       └──────┬───────┘                       └──────┬───────┘
       │ 3D Proxies & Mesh                 │ Phoneme Timings                      │ Motion Vectors
       └──────────────────────────────┬───────┴──────────────────────────────────────┘
                                      ▼
                           ┌────────────────────┐
                           │     studio-ml      │ ──► Denoises Joint Spatial-Temporal
                           └──────────┬─────────┘     Latents with Adapters & Locks
                                      │ Latent Memory Tensors (Zero-Copy)
                                      ▼
                           ┌────────────────────┐
                           │   studio-render    │ ──► WGPU Shaders, 3D Proxy Blending,
                           └──────────┬─────────┘     Temporal De-Flicker & Upscaling
                                      │ Rendered RGBA Frame Buffers
                                      ▼
                           ┌────────────────────┐
                           │    studio-biz      │ ──► Hook Scoring & Virality
                           └──────────┬─────────┘     Optimization Analysis
                                      │ Approved Frame Sequence
                                      ▼
                           ┌────────────────────┐
                           │    studio-media    │ ──► Multi-threaded FFmpeg H.264/AV1
                           └────────────────────┘     Video Output (.mp4)
```

---

## 5. Security & Isolation Architecture

1. **Model Weight Sandboxing:** All local model loading passes through integrity checksums (`SHA-256`) and safety checks (Safetensors format only; un-sanitized Pickle files are rejected).
2. **Wasm Isolation:** Third-party community plugins executed inside `studio-wasm` run within isolated memory sandboxes managed by Wasmtime, preventing arbitrary system access.
3. **API Key Vault:** Encrypted local credential store for managing access tokens to remote cloud providers (Fal.ai, Replicate, ElevenLabs, OpenAI).