# Research: Rust UI, embedded wgpu viewport, node-graph / timeline / gizmo crate landscape

- **Date:** 2026-12-04
- **Feeds decision ticket:** "Decide studio-ui and studio-render interactive workspace, node graph, and virtual camera contract"
- **Scope:** `studio-ui` (egui desktop app) + `studio-render` (wgpu) + GPU interop with `studio-ml` (CUDA on Linux/Windows, Metal on macOS)
- **Method:** Only primary sources. Versions, dates, licences and dependency requirements come from the crates.io API (`https://crates.io/api/v1/crates/<name>[/<ver>[/dependencies]]`). API claims come from the source at the released tags: egui `0.38.0` (commit `41b4e10d`), wgpu `v30.0.2` (commit `2b38d994`) and cudarc `v0.19.10` (commit `ec1cac71`). Repo status comes from the GitHub REST API (`gh api repos/...`). The Context7 CLI could not run (an npm cache permission error, `EACCES` on `~/.npm`). Every API statement below was read directly from source or changelogs instead.
- **Nothing was compiled or run.** All claims are "the API exists and is documented this way". Runtime behaviour is listed under [Unverified](#unverified--could-not-confirm).

---

## 1. Summary and recommendation

**Lock the graphics base now:** `wgpu 30.0.2` (with `naga 30.0.2` coming in transitively). Every egui release from 0.36 to 0.38 uses `wgpu ^30.0`, so the render side does not depend on which egui minor we choose ([egui-wgpu 0.36.0 changelog: "Upgrade wgpu to v30"](https://github.com/emilk/egui/blob/0.38.0/crates/egui-wgpu/CHANGELOG.md); crates.io deps of `egui-wgpu` [0.36.2](https://crates.io/api/v1/crates/egui-wgpu/0.36.2/dependencies) and [0.38.0](https://crates.io/api/v1/crates/egui-wgpu/0.38.0/dependencies)).

**UI target:** the `egui / eframe / egui-wgpu 0.38.0` line, using eframe's default wgpu renderer. The third-party crates for node graph and gizmo lag behind egui (section 3), so there are two options:

| | **A. Target matrix (recommended)** | **B. Zero-patch fallback (everything from crates.io today)** |
|---|---|---|
| egui / eframe / egui-wgpu / egui-winit | **0.38.0** (2026-12-01) | 0.36.2 (eframe/egui-wgpu 2026-09-08) |
| winit | 0.30.13 | 0.30.13 |
| wgpu / wgpu-hal / wgpu-types / naga | **30.0.2** (2026-11-12) | 30.0.2 |
| Panel layout | `egui_tiles 0.19.0` (egui ^0.38) or `egui_dock 0.23.0` (egui ^0.38) | `egui_tiles 0.17.1` / `egui_dock 0.21.1` |
| Node graph | `egui-snarl`: 0.13.0 needs egui ^0.37, so use a `[patch]`/git rev bumped to 0.38 | `egui-snarl 0.12.0` (egui ^0.36) |
| 3D gizmo | `transform-gizmo(-egui)`: 0.11.0 needs egui ^0.36, so `[patch]` it to 0.38. The egui glue is one ~4 KB `lib.rs` | `transform-gizmo-egui 0.11.0` |
| Timeline | Custom widget (no maintained crate fits) | Custom (or `egui_timeline 0.5.0` as a reference) |
| Plots/curves (optional) | `egui_plot 0.39.0` (egui ^0.38) | matching older `egui_plot` |
| MSRV implied | 1.96 if transform-gizmo is used (its `rust-version`), otherwise 1.95 | 1.96 |

Sources for every cell are in sections 2–4. Option B is the only egui minor where *all* published crates resolve without patches today.

**Viewport pattern:** `studio-render` renders **into its own offscreen `wgpu::Texture` on the same `wgpu::Device`/`Queue` that egui uses**. `studio-ui` shows that texture as an egui image through `egui_wgpu::Renderer::register_native_texture` / `update_egui_texture_from_wgpu_texture`, or through a thin `CallbackTrait` that blits it. Drawing the whole 3D scene directly inside egui's render pass (a "pure paint callback") should be kept for trivial overlays. Device ownership should sit in `studio-render`, handed to eframe with `WgpuSetup::Existing`, because that is the only way to enable the Vulkan interop extensions wgpu does not turn on by itself (section 5).

**Interop verdict:** zero-copy **import** into wgpu is now a real (unsafe, hal-level) API on all three native backends in wgpu 30:

- Vulkan: dma-buf, D3D11 shared handles, raw `VkImage` with external memory, and external semaphore wait/signal.
- Metal: raw `MTLTexture`/`MTLBuffer` and `MTLSharedEvent` wait/signal.
- DX12: raw resources and fence wait/signal.

There is **no safe or portable wgpu API** for it, and no export helpers. **CUDA→wgpu without a host round-trip is feasible on Linux and Windows (Vulkan)** if we allocate exportable Vulkan memory ourselves (ash), import it into CUDA (`cudarc` supports opaque-fd/Win32 memory import as a linear buffer), and synchronise with external semaphores. The realistic first version is one **GPU-side buffer→texture copy**, not true zero-copy into an optimally tiled image. **Fallback everywhere is a staging upload** (`Queue::write_texture`). That is the only option for frames coming from a separate process on another GPU or from a remote worker.

---

## 2. egui / eframe / egui-wgpu

### 2.1 Versions and maintenance

| Crate | Latest | Released | Licence | wgpu dep | Source |
|---|---|---|---|---|---|
| egui | 0.38.0 | 2026-12-01 | MIT OR Apache-2.0 | n/a | [crates.io](https://crates.io/api/v1/crates/egui) |
| eframe | 0.38.0 | 2026-12-01 | MIT OR Apache-2.0 | `wgpu ^30.0` (opt), `winit ^0.30.13` | [deps](https://crates.io/api/v1/crates/eframe/0.38.0/dependencies) |
| egui-wgpu | 0.38.0 | 2026-12-01 | MIT OR Apache-2.0 | `wgpu ^30.0` | [deps](https://crates.io/api/v1/crates/egui-wgpu/0.38.0/dependencies) |
| egui-winit | 0.38.0 | 2026-12-01 | MIT OR Apache-2.0 | n/a | [crates.io](https://crates.io/api/v1/crates/egui-winit) |

- Release cadence from the crates.io version list: 0.34.0 2026-03-26, 0.35.0 06-25, 0.36.0 08-05, 0.37.0 10-15, 0.38.0 12-01. That is a breaking minor every ~6–10 weeks ([versions](https://crates.io/api/v1/crates/egui/versions)).
- The repo is active: last push 2026-12-04, about 32.6k stars, not archived (`gh api repos/emilk/egui`).
- eframe's **default renderer is wgpu**: the `default` features include `"wgpu"`, and `Renderer::default()` returns `Wgpu` when glow is not enabled ([eframe/Cargo.toml](https://github.com/emilk/egui/blob/0.38.0/crates/eframe/Cargo.toml), [epi.rs L678](https://github.com/emilk/egui/blob/0.38.0/crates/eframe/src/epi.rs#L678)).
- egui-wgpu's default features turn on `wgpu/default`. That compiles in dx12, metal, gles, vulkan, wgsl and webgpu ([egui-wgpu/Cargo.toml](https://github.com/emilk/egui/blob/0.38.0/crates/egui-wgpu/Cargo.toml), [wgpu/Cargo.toml](https://github.com/gfx-rs/wgpu/blob/v30.0.2/wgpu/Cargo.toml)). Backend choice therefore happens at runtime through `WgpuSetupCreateNew::instance_descriptor.backends`. Set this explicitly: `VULKAN` on Linux/Windows (needed for CUDA interop), `METAL` on macOS ([setup.rs L162-208](https://github.com/emilk/egui/blob/0.38.0/crates/egui-wgpu/src/setup.rs#L162-L208)).
- Changes in 0.35–0.38 that matter for a live viewport:
  - "Configure wgpu to be low-latency by default" (#8203).
  - Runtime VSync / frame-latency configuration (#8114). The field is `WgpuConfiguration::desired_maximum_frame_latency`.
  - Surface lifecycle hang fix (#8171).
  - macOS "present egui's frame in step with embedded views" (#8945).

  Sources: [egui-wgpu CHANGELOG](https://github.com/emilk/egui/blob/0.38.0/crates/egui-wgpu/CHANGELOG.md), [lib.rs L67-100](https://github.com/emilk/egui/blob/0.38.0/crates/egui-wgpu/src/lib.rs#L67-L100).
- **New in 0.38:** `egui::EmbeddedView` places OS-native views (for example a separate `CAMetalLayer`/`NSView`) inside the egui layout. It works either *behind* a transparent egui surface or *on top* with OS clipping. The PR notes that transparent surfaces on Windows are only supported "with wgpu on dx12" ([eframe CHANGELOG 0.38.0](https://github.com/emilk/egui/blob/0.38.0/crates/eframe/CHANGELOG.md), [PR #8854](https://github.com/emilk/egui/pull/8854), [embedded_view.rs L81](https://github.com/emilk/egui/blob/0.38.0/crates/egui/src/embedded_view.rs#L81)).

### 2.2 Hooks for custom wgpu rendering (all verified in 0.38.0 source)

- **`egui_wgpu::CallbackTrait`** has three phases ([renderer.rs L44-121](https://github.com/emilk/egui/blob/0.38.0/crates/egui-wgpu/src/renderer.rs#L44-L121)):
  - `prepare(device, queue, screen_descriptor, egui_encoder, callback_resources) -> Vec<CommandBuffer>`, which runs before egui's main render pass.
  - `finish_prepare(...)`.
  - `paint(info, &mut wgpu::RenderPass<'static>, &CallbackResources)`, which draws *inside egui's render pass*.

  The trait is `Send + Sync`. Per-callback GPU resources live in a type map, `Renderer::callback_resources`. The docs say that under eframe, "the main egui command buffer, as well as all user-defined command buffers returned by this function, are guaranteed to all be submitted at once in a single call". You create a callback with `egui_wgpu::Callback::new_paint_callback(rect, impl CallbackTrait)` ([L33](https://github.com/emilk/egui/blob/0.38.0/crates/egui-wgpu/src/renderer.rs#L33)). The reference demo is [`custom3d_wgpu.rs`](https://github.com/emilk/egui/blob/0.38.0/crates/egui_demo_app/src/apps/custom3d_wgpu.rs). It stores the pipeline in `callback_resources` and builds it with `targets: [wgpu_render_state.target_format]`, so a paint-phase pipeline must match the *surface* format.
- **`PaintCallbackInfo`** provides the viewport and clip rect in points and pixels, `pixels_per_point` and `screen_size_px` ([epaint paint_callback.rs](https://github.com/emilk/egui/blob/0.38.0/crates/epaint/src/shapes/paint_callback.rs)).
- **`Renderer::register_native_texture(device, &TextureView, FilterMode) -> TextureId`** and **`update_egui_texture_from_wgpu_texture(..., id)`**, plus `_with_sampler_options` variants ([renderer.rs L865-1000](https://github.com/emilk/egui/blob/0.38.0/crates/egui-wgpu/src/renderer.rs#L865-L1000)). The documentation says the texture "must have the texture format `Rgba8Unorm`". The code does not assert it: it simply builds a bind group against egui's texture layout ([L920-966](https://github.com/emilk/egui/blob/0.38.0/crates/egui-wgpu/src/renderer.rs#L920-L966)). egui's shader also warns when the framebuffer is sRGB and "prefers Rgba8Unorm or Bgra8Unorm" ([L440-441](https://github.com/emilk/egui/blob/0.38.0/crates/egui-wgpu/src/renderer.rs#L440)). Treat `Rgba8Unorm` (gamma-encoded) as the contract for anything handed to egui. HDR or linear viewport buffers need a tonemap/encode pass into an `Rgba8Unorm` texture first.
- **Device sharing:**
  - `egui_wgpu::RenderState` exposes `adapter`, `instance`, `device`, `queue`, `target_format` and `renderer: Arc<RwLock<Renderer>>` ([lib.rs L105-130](https://github.com/emilk/egui/blob/0.38.0/crates/egui-wgpu/src/lib.rs#L105)). eframe passes it as `CreationContext::wgpu_render_state` and `Frame::wgpu_render_state()` ([epi.rs L997](https://github.com/emilk/egui/blob/0.38.0/crates/eframe/src/epi.rs#L997)).
  - `WgpuSetup::Existing(WgpuSetupExisting { instance, adapter, device, queue })` makes eframe use a device the app already created ([setup.rs L43-61, L324-332](https://github.com/emilk/egui/blob/0.38.0/crates/egui-wgpu/src/setup.rs#L324)).
  - `WgpuSetupCreateNew::device_descriptor` is a closure, so you can request extra wgpu `Features` such as `VULKAN_EXTERNAL_MEMORY_FD` ([L206](https://github.com/emilk/egui/blob/0.38.0/crates/egui-wgpu/src/setup.rs#L206)).
- **3D in the egui pass:** `NativeOptions::multisampling`, `depth_buffer` and `stencil_buffer` all default to 0. The docs say to turn on multisampling "if you are embedding 3D in egui" ([epi.rs L339-353](https://github.com/emilk/egui/blob/0.38.0/crates/eframe/src/epi.rs#L339-L353)).
- **Cross-thread wakeups:** `egui::Context` "is cheap to clone". `request_repaint()` "if called from outside the UI thread, the UI thread will wake up and run" ([context.rs L762, L2141-2147](https://github.com/emilk/egui/blob/0.38.0/crates/egui/src/context.rs#L2141)). This is how a render or IPC thread signals that a new frame is ready.
- **Pan/zoom container:** `egui::Scene` is "a container that allows you to zoom and pan". It is the built-in base for a custom node canvas or timeline ([scene.rs L43-51](https://github.com/emilk/egui/blob/0.38.0/crates/egui/src/containers/scene.rs#L43)).

---

## 3. Node graph, docking, gizmo and timeline crates

### 3.1 Node graph

| Crate | Latest (date) | egui req | Licence | Maintenance signal | Fit |
|---|---|---|---|---|---|
| **egui-snarl** | 0.13.0 (2026-11-26) | `^0.37` | MIT OR Apache-2.0 | Bumped for every egui minor since 0.34. Last commit "Update egui to v0.37" 2026-11-26. 615★, 45 open issues. 82k total / 31.5k recent downloads. CHANGELOG.md is stale (last entry 0.9.0) | **Best fit.** Typed node data `Snarl<T>`, `SnarlViewer` trait, custom pins (`impl SnarlPin`), header/body/footer, context menus, multi-connect, serde, zoom via egui layer transforms |
| egui_graph (nannou-org) | 0.19.1 (2026-10-25) | `^0.36` | MIT | Active (pushed 2026-10-25). 23★, about 2.5k recent downloads. Basis of `nannou-org/gantz` | **Credible alternative.** "Model-agnostic: no prescribed graph data structure", so the authoritative DAG can stay in studio-core. Has auto layered layout |
| egui_node_graph2 | 0.7.0 (2024-11-03) | `^0.29` | MIT | Last commit 2024-12-18 (egui 0.30 on main, unreleased). ~2 years idle | Not recommended (stale) |
| egui_node_graph (setzer22) | 0.4.0 (2022-12-10) | n/a | MIT | **All versions yanked** on crates.io. GitHub repo returns 404. The fork README says the original "has been archived" | **Do not use.** The roadmap's Phase 2 line "`egui_node_graph` crate" should be updated |
| egui_graphs | 0.32.0 (2026-08-31) | `^0.36` | MIT | **Archived** on GitHub | Graph *visualisation* (petgraph), not a node editor. Out of scope |

Sources:
- egui-snarl: [crates.io](https://crates.io/api/v1/crates/egui-snarl), [0.13.0 deps](https://crates.io/api/v1/crates/egui-snarl/0.13.0/dependencies), [README](https://github.com/zakarumych/egui-snarl/blob/main/README.md), [Cargo.toml](https://github.com/zakarumych/egui-snarl/blob/main/Cargo.toml), [CHANGELOG](https://github.com/zakarumych/egui-snarl/blob/main/CHANGELOG.md), `gh api repos/zakarumych/egui-snarl/commits`.
- egui_graph: [crates.io](https://crates.io/api/v1/crates/egui_graph/0.19.1/dependencies), [README](https://github.com/nannou-org/egui_graph).
- egui_node_graph2: [crates.io](https://crates.io/api/v1/crates/egui_node_graph2/0.7.0/dependencies), [README](https://github.com/trevyn/egui_node_graph2).
- egui_node_graph: [versions (yanked)](https://crates.io/api/v1/crates/egui_node_graph/versions), [repo 404](https://github.com/setzer22/egui_node_graph).
- egui_graphs: `gh api repos/blitzarx1/egui_graphs` → `archived=true`.

**egui lag history for snarl** (from crates.io dates): egui 0.36.0 (08-05) → snarl 0.12.0 (08-26), 21 days. egui 0.37.0 (10-15) → snarl 0.13.0 (11-26), 42 days. There is no snarl release for egui 0.38 yet.

**Trade-off:** snarl *owns* graph storage (`Snarl<T>`, slab-backed). studio-core's async DAG must be authoritative, so studio-ui would hold a mirrored view model and translate edits into IPC commands. egui_graph avoids the duplication but is smaller and less featureful. The custom option is `egui::Scene` + `Painter` beziers + pins, which is the most work but has no upgrade lag. **Recommendation:** use egui-snarl behind a `studio-ui`-internal `NodeGraphView` adapter, so swapping to egui_graph or a custom canvas stays local.

### 3.2 Panel layout (dock/tiles)

| Crate | Latest (date) | egui req | Licence | Notes |
|---|---|---|---|---|
| **egui_tiles** | 0.19.0 (2026-12-02) | `^0.38.0` | MIT OR Apache-2.0 | Rerun's "tiling layout engine with drag-and-drop and resizing". Lives in the `rerun-io/egui_crates` monorepo (pushed 2026-12-04). Released one day after egui 0.38 |
| **egui_dock** | 0.23.0 (2026-12-02) | `^0.38` | **MIT only** | Tabs, drag-to-split, "dragging tabs out into new egui windows". 652★. Released one day after egui 0.38 |

Sources: [egui_tiles deps](https://crates.io/api/v1/crates/egui_tiles/0.19.0/dependencies), [egui_crates README](https://github.com/rerun-io/egui_crates), [egui_dock deps](https://crates.io/api/v1/crates/egui_dock/0.23.0/dependencies), [egui_dock README](https://github.com/anhosh/egui_dock).

Both track egui on release day. egui_tiles matches the project's dual licence and is maintained by egui's sponsor org. egui_dock has a richer tab UX. MIT-only is compatible with an `MIT OR Apache-2.0` project; we just have to carry its notice.

### 3.3 3D transform gizmo

| Crate | Latest (date) | egui req | Licence | Notes |
|---|---|---|---|---|
| **transform-gizmo-egui** | 0.11.0 (2026-08-17) | `^0.36` | MIT OR Apache-2.0 | Thin egui glue, a single `lib.rs` of about 3.9 KB, `GizmoExt::interact(&Ui, &[Transform])` |
| transform-gizmo (core) | 0.11.0 (2026-08-17) | `emath ^0.36`, `epaint ^0.36`, `glam ^0.32`, `mint` | MIT OR Apache-2.0 | "Framework-agnostic". `Gizmo::update(GizmoInteraction)` and `Gizmo::draw` give viewport-space vertices. Math is exposed as `mint` types. MSRV 1.96.0 |
| egui-gizmo | 0.16.2 (2024-03-14) | old | crates.io shows "non-standard" | Predecessor. The GitHub repo now redirects to transform-gizmo. Do not use |

Sources: [transform-gizmo-egui deps](https://crates.io/api/v1/crates/transform-gizmo-egui/0.11.0/dependencies), [transform-gizmo deps](https://crates.io/api/v1/crates/transform-gizmo/0.11.0/dependencies), [README](https://github.com/urholaukkarinen/transform-gizmo), [workspace Cargo.toml](https://github.com/urholaukkarinen/transform-gizmo/blob/main/Cargo.toml), [egui-gizmo crate](https://crates.io/api/v1/crates/egui-gizmo).

- The egui 0.37 bump PR [#114](https://github.com/urholaukkarinen/transform-gizmo/pull/114) has been open since 2026-10-17 (GitHub reports `mergeable=true`). Upstream has not yet followed egui 0.37 or 0.38.
- History: egui 0.36.0 (08-05) → gizmo 0.11.0 (08-17).
- **Implication:** on egui 0.38 we must `[patch]` both `transform-gizmo` (because of emath/epaint) and `transform-gizmo-egui`. The diff is mechanical (see PR #114). The gizmo draws through the egui `Painter` *over* the viewport image, so it is independent of how the 3D viewport itself is rendered. Camera, view and projection matrices must come from the same source as studio-render's virtual camera. That belongs in the camera contract.

### 3.4 NLE timeline

- **No maintained NLE-grade timeline crate exists for egui.** The closest is `egui_timeline` 0.5.0 (nannou-org, 2026-10-26, egui ^0.36, MIT OR Apache-2.0, 33★, 2,610 total downloads). Its README describes it as "a general timeline widget for egui, intended for working with time-based media and control" ([crates.io](https://crates.io/api/v1/crates/egui_timeline/0.5.0/dependencies), [repo](https://github.com/nannou-org/egui_timeline)). A crates.io search for "egui timeline" turned up only unrelated animation crates ([search](https://crates.io/api/v1/crates?q=egui%20timeline)).
- **Recommendation:** build a custom widget. Pieces:
  - `ScrollArea` or `egui::Scene` for horizontal zoom and scroll.
  - A `Painter` time ruler.
  - Per-track rows with only the visible clips drawn.
  - Clip rects that use `Sense::drag` handles for trimming.
  - Thumbnails as `TextureId`s, either from `register_native_texture` or from egui-managed textures.
  - Waveforms as `epaint::Mesh`.

  `egui_timeline` and `egui_plot 0.39.0` (egui ^0.38) ([deps](https://crates.io/api/v1/crates/egui_plot/0.39.0/dependencies)) can serve as references or for curve editing.

---

## 4. wgpu / naga

| Crate | Latest | Released | Licence |
|---|---|---|---|
| wgpu, wgpu-core, wgpu-hal, wgpu-types, naga | 30.0.2 | 2026-11-12 | MIT OR Apache-2.0 |

Sources: [crates.io wgpu](https://crates.io/api/v1/crates/wgpu), [naga](https://crates.io/api/v1/crates/naga), [CHANGELOG v30.0.2](https://github.com/gfx-rs/wgpu/blob/v30.0.2/CHANGELOG.md).

- **Cadence:** "We do a major breaking release every 12 weeks … Once a new major release is cut, we stop doing patch releases for the previous major" ([release-checklist.md](https://github.com/gfx-rs/wgpu/blob/v30.0.2/docs/release-checklist.md)).
  - History: v28.0.0 2025-12-17, v29.0.0 2026-03-18, v30.0.0 2026-07-01.
  - The `v31` milestone was due 2026-10-09 and is still open (`gh api repos/gfx-rs/wgpu/milestones`). The trunk `Cargo.toml` still says `30.0.0`. **wgpu 31 is imminent but unreleased.**
- **MSRV:** wgpu workspace `rust-version = "1.93"`; egui 1.95 ([wgpu Cargo.toml](https://github.com/gfx-rs/wgpu/blob/v30.0.2/Cargo.toml), [egui Cargo.toml](https://github.com/emilk/egui/blob/0.38.0/Cargo.toml)).
- **Platform tiers:** Vulkan is first-class on Windows and Linux. Metal is first-class on macOS. Vulkan on macOS needs MoltenVK and should not be used. DX12 is first-class on Windows ([README "Supported Platforms"](https://github.com/gfx-rs/wgpu/blob/v30.0.2/README.md)).
- **Breaking changes in v30 that affect us:**
  - `VertexState::buffers` is now `&[Option<VertexBufferLayout>]`.
  - Integer shader I/O needs explicit `@interpolate(flat)`.
  - `Device::create_texture_from_hal` gained an `initial_state: TextureUses` parameter.

  Source: [CHANGELOG v30.0.0](https://github.com/gfx-rs/wgpu/blob/v30.0.2/CHANGELOG.md).
- **The metal hal is objc2-based** (`objc2-metal 0.3.2`), as are candle's Metal deps (`objc2-metal ^0.3.1` in candle-core 0.11.1). The raw Metal object types are therefore the same crate family ([wgpu Cargo.toml L216-233](https://github.com/gfx-rs/wgpu/blob/v30.0.2/Cargo.toml), [candle-core deps](https://crates.io/api/v1/crates/candle-core/0.11.1/dependencies)).

---

## 5. Viewport embedding patterns

| Pattern | How | Pros | Cons / constraints | Fit for studio-render |
|---|---|---|---|---|
| **P1: Paint callback draws the scene directly** | `CallbackTrait::paint` issues draws into egui's `RenderPass` | Zero extra texture and zero copy. Same submit as egui | Pipeline must match the **surface format** and egui's MSAA/depth settings (`multisampling`, `depth_buffer`), which are global to the window. No own depth/HDR/MSAA targets. Can't reuse the output elsewhere (thumbnails, encoder, ML input). Render cost sits on the UI thread's frame | Only for light overlays |
| **P2: Render-to-texture + registered native texture** (recommended) | studio-render owns `Texture`s on egui's `Device`. Renders in `CallbackTrait::prepare`/`finish_prepare` (same submit) or on its own thread/submit. UI shows it via `register_native_texture` / `update_egui_texture_from_wgpu_texture` + `ui.image(id)` | Fully owns formats, depth, MSAA and HDR (tonemap → `Rgba8Unorm` for egui). The same texture feeds thumbnails, export and ML. The gizmo and other egui widgets layer on top naturally. Decouples render rate from UI rate | One extra sampled blit (cheap). Needs ≥2–3 texture ring buffers if rendered off-thread, so egui never samples a texture being written. `update_egui_texture_from_wgpu_texture` rebuilds a bind group (cheap, but do it on swap, not per frame) | **Yes**: the live viewport, latent previews, compositor output |
| P2b: P2 but blitted in `paint` | `prepare` renders offscreen, `paint` draws a fullscreen quad with a custom shader | Custom sampling (exposure, false-colour latents, split view) without an extra pass | Same surface-format constraint as P1 for the blit pipeline only | For "latent visualiser" modes |
| P3: Separate native surface | `egui::EmbeddedView` (0.38) + own `CAMetalLayer`/swapchain | Independent present rate and format (HDR/EDR surfaces) | New API. Transparent-surface mode on Windows only works with DX12. Coordinate and z-order juggling. Popups over the view need cut-outs ([PR #8854](https://github.com/emilk/egui/pull/8854)) | Defer. Only if HDR present or a decoupled refresh rate is required |
| P4: CPU frames → egui texture | Decode or receive RGBA, then `TextureHandle::set` or `Queue::write_texture` into a P2 texture | Works across processes and machines, and on any GPU | One CPU→GPU upload per frame (1080p RGBA8 ≈ 8.3 MB, so about 0.5 GB/s at 60 fps) | **Required fallback** for remote workers and out-of-process studio-core |

Sources: section 2.2. The byte arithmetic is mine (1920×1080×4 B).

**Ownership and latency implications**

1. **Same device is mandatory for P1/P2.** A `wgpu::Texture` can only be bound on the `Device` that created it. studio-render must either receive `RenderState.device/queue` from eframe, or create the device itself and pass it to eframe with `WgpuSetup::Existing` (section 2.2). Because interop extensions need `wgpu_hal::vulkan::Adapter::open_with_callback` (section 6), **studio-render should own device creation**: hal adapter → `open_with_callback` → `Adapter::create_device_from_hal` → `WgpuSetupExisting` ([wgpu device.rs/adapter.rs](https://github.com/gfx-rs/wgpu/blob/v30.0.2/wgpu/src/api/adapter.rs#L77), [CHANGELOG "Enabling Vulkan Features/Extensions"](https://github.com/gfx-rs/wgpu/blob/v30.0.2/CHANGELOG.md)).
2. **Version lockstep.** studio-render's `wgpu` must be the exact major egui-wgpu uses (30 today). Each wgpu major ripples into an egui minor. Neither crate can upgrade on its own.
3. **studio-render belongs in the studio-ui process** for the interactive viewport. Anything crossing a process boundary (headless studio-core over IPC/WebSocket, remote GPU workers) arrives as CPU bytes (P4) unless we adopt the platform-specific cross-process handle sharing in section 6.
4. **Latency:** P1, and P2 rendered in `prepare`, add no frames, because egui's command buffer and the callbacks' are submitted together. P2 rendered off-thread adds at most one display frame (ring-buffer swap) but keeps UI responsiveness independent of render cost. Signal new frames with `Context::request_repaint()` from the producer thread. Tune `desired_maximum_frame_latency` (egui ≥ 0.35).

---

## 6. Texture sharing / GPU interop (wgpu 30.0.2)

### 6.1 What exists in wgpu itself

**Generic (all native backends), all `unsafe`:**
- `Device::create_texture_from_hal::<A>(hal_tex, &desc, initial_state)` and `create_buffer_from_hal` ([device.rs L341, L463](https://github.com/gfx-rs/wgpu/blob/v30.0.2/wgpu/src/api/device.rs#L341)).
- `as_hal::<A>()` guards on Instance, Adapter, Device, Queue, Texture and TextureView. These are guard-based since v26 ([CHANGELOG](https://github.com/gfx-rs/wgpu/blob/v30.0.2/CHANGELOG.md)).
- `Instance::from_hal`, `Adapter::create_device_from_hal`.

**Vulkan** ([vulkan/device.rs](https://github.com/gfx-rs/wgpu/blob/v30.0.2/wgpu-hal/src/vulkan/device.rs), [vulkan/mod.rs](https://github.com/gfx-rs/wgpu/blob/v30.0.2/wgpu-hal/src/vulkan/mod.rs), [features.rs](https://github.com/gfx-rs/wgpu/blob/v30.0.2/wgpu-types/src/features.rs)):
- `texture_from_raw(vk::Image, &desc, drop_callback, memory)` with `TextureMemory::External` meaning "memory not owned by wgpu" (L296, mod.rs L805).
- `texture_from_d3d11_shared_handle` (Windows, L453).
- `texture_from_dmabuf_fd(OwnedFd, &desc, drm_modifier, stride, offset)` (Linux, "currently only supports single-plane DMA-bufs", L525). Added in v30.
- Features `VULKAN_EXTERNAL_MEMORY_WIN32`, `VULKAN_EXTERNAL_MEMORY_FD` and `VULKAN_EXTERNAL_MEMORY_DMA_BUF` (features.rs L1210-1246). wgpu enables `VK_KHR_external_memory_{fd,win32}`, `VK_EXT_external_memory_dma_buf` and `VK_EXT_image_drm_format_modifier` automatically when supported ([adapter.rs L1340-1356](https://github.com/gfx-rs/wgpu/blob/v30.0.2/wgpu-hal/src/vulkan/adapter.rs#L1340)).
- Sync: `vulkan::Queue::add_signal_semaphore` / `add_wait_semaphore` (binary or timeline) stage semaphores on the next submit (mod.rs L1524, L1552). The changelog says these exist so that "external producers (CUDA / OpenCL / D3D12 imported via `VK_KHR_external_semaphore_*`) be waited on … without a CPU block" (v30).
- **Not auto-enabled:** `VK_KHR_external_semaphore_fd/_win32`. No reference was found in `adapter.rs`, so add them through `Adapter::open_with_callback` (L2995).
- **No export helpers.** wgpu-hal keeps the `external_memory_fd` loader private (mod.rs L330). Exporting an fd or handle (`vkGetMemoryFdKHR`) means using `ash` against `Device::raw_device()` (L826) yourself.

**Metal** ([metal/device.rs](https://github.com/gfx-rs/wgpu/blob/v30.0.2/wgpu-hal/src/metal/device.rs), [metal/mod.rs](https://github.com/gfx-rs/wgpu/blob/v30.0.2/wgpu-hal/src/metal/mod.rs)):
- `texture_from_raw(Retained<ProtocolObject<dyn MTLTexture>>, …, drop_callback)` (L415) and `buffer_from_raw(MTLBuffer, size)` (L450). Metal `DropCallback`s were added in v30.
- `metal::Queue::add_wait_event` / `add_signal_event` with `MTLSharedEvent` (mod.rs L557, L578, new in v30).
- IOSurface: there is no wgpu helper. Create an IOSurface-backed `MTLTexture` with `objc2-metal`'s `newTextureWithDescriptor_iosurface_plane` ([docs.rs](https://docs.rs/objc2-metal/latest/objc2_metal/trait.MTLDevice.html), [Apple docs](https://developer.apple.com/documentation/metal/mtldevice/maketexture(descriptor:iosurface:plane:))), then wrap it with `texture_from_raw`. Cross-process sharing goes through [`IOSurfaceCreateMachPort`](https://developer.apple.com/documentation/iosurface/iosurfacecreatemachport(_:)).

**DX12:** `texture_from_raw`, `buffer_from_raw` ([dx12/device.rs L465, L488](https://github.com/gfx-rs/wgpu/blob/v30.0.2/wgpu-hal/src/dx12/device.rs#L465)) and `dx12::Queue::add_wait_fence` / `add_signal_fence` (v30).

**`Features::EXTERNAL_TEXTURE`** (WebGPU `GPUExternalTexture`, multiplanar YCbCr) is supported on **DX12 and Metal only**, and is described as "currently in-progress" ([features.rs L1033-1045](https://github.com/gfx-rs/wgpu/blob/v30.0.2/wgpu-types/src/features.rs#L1033)). v30 also allows copying one plane of an NV12/P010 texture to a single-plane texture.

### 6.2 CUDA side

- **NVIDIA's documented Vulkan↔CUDA flow** ([CUDA Programming Guide §4.22](https://docs.nvidia.com/cuda/cuda-programming-guide/04-special-topics/graphics-interop.html)):
  1. Create and *export* the memory and semaphores in Vulkan.
  2. Select the CUDA device with the **matching device UUID**.
  3. `cudaImportExternalMemory`.
  4. Map it as a buffer (`cudaExternalMemoryGetMappedBuffer`) or as a mipmapped array.
  5. Import semaphores the same way.
- **`cudarc 0.19.10`** (MIT OR Apache-2.0, used by candle-core 0.11.1):
  - Has a safe `CudaContext::import_external_memory` → `ExternalMemory::map_all()` → `MappedBuffer`, i.e. a linear device buffer ([external_memory.rs L55, L83](https://github.com/chelsea0x3b/cudarc/blob/v0.19.10/src/driver/safe/external_memory.rs#L55)).
  - Has opaque-fd and opaque-win32 import in `driver::result` ([result.rs L1403, L1428](https://github.com/chelsea0x3b/cudarc/blob/v0.19.10/src/driver/result.rs#L1403)).
  - **External semaphores and mipmapped-array mapping exist only as raw `sys` bindings.** There is no safe wrapper (grep of `src/driver/safe`).

### 6.3 Per-platform verdict

| Path | Linux (Vulkan) | Windows (Vulkan) | macOS (Metal) | Stability |
|---|---|---|---|---|
| ML tensor (CUDA) → viewport, same process, same GPU | **Feasible, near zero-copy.** Allocate an exportable `VkBuffer` (ash) → export opaque fd → cudarc import → CUDA writes (or device-to-device memcpy from a candle/ort tensor) → `create_buffer_from_hal` → GPU `copy_buffer_to_texture` (or a compute shader unpacking latents). Sync with an exported semaphore + `add_wait_semaphore` (extension via `open_with_callback`, CUDA side via `cudarc::sys`) | Same, with an opaque Win32 handle | No CUDA. For candle Metal: wrap its `MTLBuffer` with `buffer_from_raw` if it shares wgpu's `MTLDevice` (unverified, see §8). Unified memory makes even a staging copy cheap | All hal-level `unsafe`. Signatures change across majors (v30 changed `create_texture_from_hal`). **Experimental-grade but documented** |
| Decoded video / external producer → viewport | dma-buf import (single plane) | D3D11 shared handle → Vulkan | IOSurface → `MTLTexture` → `texture_from_raw` | Same as above |
| Cross-process (headless studio-core renders, UI displays) | Opaque fd over a Unix socket (SCM_RIGHTS) + ash export/import. Our own plumbing | NT handle duplication. Our own plumbing | IOSurface mach port, the cleanest of the three | Not provided by wgpu. Heavy platform code. **Defer** |
| Remote worker / different GPU | Staging upload (P4) | Staging upload | Staging upload | Stable (`Queue::write_texture`, `StagingBelt`) |

**Conclusion:** "Zero-copy" in the architecture spec is achievable in-process on Vulkan with about one GPU-side copy and some unsafe ash/cudarc glue. Treat it as an **optimisation behind a feature flag** (`studio-render/interop-cuda`, `interop-metal`), with the staging upload as the always-available baseline.

---

## 7. Licences

All recommended crates use **MIT OR Apache-2.0**, except the MIT-only ones: `egui_dock`, `egui_graph`, `egui_node_graph2`. MIT is compatible with an `MIT OR Apache-2.0` project; include the notice. `winit` is Apache-2.0 only, which is compatible ([crates.io](https://crates.io/api/v1/crates/winit)). `egui-gizmo` 0.16.2 reports a "non-standard" licence on crates.io and is superseded, so avoid it. No copyleft licences were found among the evaluated crates. Transitive dependencies were not audited; run `cargo deny check licenses` once the workspace exists.

---

## 8. Open risks and questions for the decision ticket

1. **Ecosystem lag on egui minors.** Every ~6–10 weeks egui breaks. Snarl lagged 21–42 days and the gizmo hasn't followed 0.37 after 7 weeks. Decide: pin to 0.36.2 (option B), or 0.38 with `[patch]` forks we upstream (option A)? What is the policy for future bumps?
2. **wgpu 31 is overdue** (milestone due 2026-10-09). When it ships, egui will move in a new minor. studio-render, egui-wgpu and all hal interop code must move together. Who owns the interop code's per-major port?
3. **Device ownership contract.** If studio-render creates the device (needed for `open_with_callback` interop extensions), eframe takes it via `WgpuSetup::Existing`. Confirm this, and decide whether CUDA interop is in scope for v1.
4. **Graph authority.** Is studio-core's DAG the single source of truth with studio-ui as a projection? This favours a thin adapter over egui-snarl, or egui_graph. Also fix the roadmap reference to the dead `egui_node_graph`.
5. **Viewport texture contract.** Format: `Rgba8Unorm` for egui display, with internal HDR in studio-render. Ring-buffer depth. Who calls `update_egui_texture_from_wgpu_texture`. How latent tensors (not RGB) are visualised (compute pass → RGBA).
6. **Virtual camera contract.** transform-gizmo uses `mint`/`glam 0.32` matrices and needs view/projection plus viewport rect. studio-render and studio-core keyframes need one camera type and one handedness/depth convention (transform-gizmo has had reverse-Z fixes, [PR #108](https://github.com/urholaukkarinen/transform-gizmo/pull/108)).
7. **Process boundary.** The IPC bridge in the architecture implies frames cross processes. The recommendation is in-process studio-render and CPU frames across IPC (P4), with GPU handle sharing deferred. Confirm.
8. **HDR/EDR display** would require P3 (`EmbeddedView`/separate surface) or egui surface changes. Is it a v1 requirement?

### Unverified / could not confirm

- Nothing was compiled or run. The [patch] bumps for snarl and gizmo to egui 0.38 are assumed mechanical, judging by the prior bump PRs, but are untested.
- Whether egui's renderer displays non-`Rgba8Unorm` textures correctly. The doc requires it; the code doesn't enforce it.
- Whether candle's Metal device can be built from, or share, wgpu's `MTLDevice`, which `buffer_from_raw` interop requires.
- The end-to-end CUDA→Vulkan image path (optimal-tiling `VkImage` via CUDA mipmapped arrays) through cudarc. Only the sys bindings exist; the safe API maps linear buffers only.
- wgpu v31 release date and its breaking changes. egui's timing for picking up wgpu 31.
- Context7 docs lookup was not possible (npm cache permission error). All facts come from source and changelogs at the cited tags.
