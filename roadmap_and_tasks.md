# Roadmap & Development Tasks

## Phase 1: Engine Foundation & Pipeline Core (Weeks 1–6)
* [ ] **Workspace Setup**
  * [ ] Initialize Cargo workspace with `studio-core`, `studio-ml`, `studio-render`, `studio-agent`, and `studio-ui`.
  * [ ] Configure standard logging (`tracing`), error handling (`anyhow`), and async runtime (`tokio`).
* [ ] **Media & Render Infrastructure**
  * [ ] Implement `studio-render` WGPU context initialization and offscreen frame rendering pass.
  * [ ] Implement `studio-media` FFmpeg pipeline for extracting video frames and encoding raw buffers to MP4.
* [ ] **Basic ML Binding**
  * [ ] Set up `studio-ml` with ONNX Runtime (`ort`) integration.
  * [ ] Create dummy inference pipeline executing text-to-image tensor generation.

---

## Phase 2: Node Engine & Motion Guidance (Weeks 7–12)
* [ ] **Node-Based Interface**
  * [ ] Implement basic `egui` interface with `egui_node_graph` crate.
  * [ ] Wire up node connections for Prompt Nodes, Model Selector Nodes, and Output Viewport Nodes.
* [ ] **Camera Motion Controls**
  * [ ] Design camera motion trajectory vector structures in `studio-core`.
  * [ ] Pass camera spatial keyframes into `studio-ml` adapter layers.

---

## Phase 3: Identity Lock & Distributed Execution (Weeks 13–18)
* [ ] **Character Identity Locking**
  * [ ] Build character reference latent caching and face-embedding adapter pipelines.
* [ ] **Async Worker Scheduler**
  * [ ] Implement task queue for offloading heavy ML inference jobs to remote GPU worker nodes.
  * [ ] Add real-time preview frame streaming over async channels back to UI.

---

## Phase 4: Agentic Studio & Production Launch (Weeks 19–24)
* [ ] **LLM Agent Orchestrator**
  * [ ] Integrate LLM harness (`studio-agent`) for multi-shot scene parsing.
  * [ ] Auto-generate multi-node render trees from raw text scripts.
* [ ] **Multi-Track Timeline**
  * [ ] Build multi-track timeline UI supporting audio-visual synchronization and clip trimming.