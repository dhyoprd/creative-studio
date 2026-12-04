# Project Charter: Open-Source AI Creative Studio Engine

## Executive Summary
This project aims to build an open-source, high-performance, Rust-native creative studio engine inspired by platforms like Higgsfield. The platform enables multi-modal video/image generation, precise virtual camera control, character identity locking, and agentic script-to-video automation using modular Rust crates.

---

## 1. Project Vision & Goals
* **High-Performance Infrastructure:** Leverage Rust's memory efficiency and zero-cost abstractions for real-time video composition and GPU memory management.
* **Modular Pipeline Architecture:** Allow developers to swap ML inference engines, node workflows, and UI layers seamlessly.
* **Open-Source Orchestration:** Provide a powerful alternative to closed-source video generation studios, supporting local runtimes and distributed GPU clusters.

---

## 2. Core Functional Requirements
1. **Agentic Script Director:** LLM-driven orchestration harness that parses natural language inputs into multi-scene production parameters.
2. **Virtual Camera System:** 3D spatial motion paths (pan, tilt, dolly, roll, zoom) injected directly into generation latents.
3. **Character Consistency (Identity Locking):** Reference latent caching and face-embedding adapters to maintain character uniformity across renders.
4. **Multi-Model Inference:** Support for ONNX Runtime (`ort`) and LibTorch (`tch-rs`) to execute spatial-temporal Diffusion Transformers (DiT).
5. **Real-time WGPU Viewport:** Low-latency GPU-accelerated video rendering, temporal upscaling, and composition preview.

---

## 3. Technology Stack Matrix

| Subsystem | Layer | Selected Technology / Crate | Purpose |
|---|---|---|---|
| **UI Layer** | Frontend / Canvas | `egui` / `egui_node_graph` | Node-based editing, timeline scrubbing, parameters panel |
| **Engine Core** | Task Scheduler | `tokio` + `async-trait` | Async execution graph, DAG routing, queue handling |
| **Agent Layer** | LLM Orchestrator | `rig-core` / `reqwest` | Storyboard decomposition, automated prompt refinement |
| **ML Runtime** | Inference Engine | `ort` (ONNX) / `tch-rs` (Torch) | Model execution (DiT, VAE, ControlNet, adapters) |
| **Graphics** | Viewport & FX | `wgpu` + `naga` (WGSL) | Real-time viewport render, custom shaders, video composition |
| **Media IO** | Frame Pipeline | `ffmpeg-next` / `gstreamer-rs` | Demuxing, frame extraction, spatial-temporal encoding |
| **Data Engine** | Asset Storage | `redb` / `surrealdb` + `arrow` | Fast key-value indexing for latents, embeds, project files |

---

## 4. Success Criteria
* **Milestone 1:** Execution of a text-to-frame pipeline passing through Rust WGPU memory directly into an encoded `.mp4` file.
* **Milestone 2:** Interactive node-graph editor controlling camera vector parameters with instant viewport feedback.
* **Milestone 3:** Full end-to-end multi-shot video production triggered by a single agentic LLM prompt script.