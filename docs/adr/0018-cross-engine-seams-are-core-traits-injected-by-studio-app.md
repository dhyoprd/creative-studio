# Work that spans engines goes through core traits that studio-app implements or injects

Engines never depend on each other (ADR-0003), yet several paths need two of them: a Frame rendered on `studio-render`'s GPU has to be encoded by `studio-media`, playback has to feed `studio-media`'s decoder into `studio-render`'s compositor, and a Plugin's Shader Node has to run on `studio-render` although `studio-wasm` loaded it. Every such path is a trait in `studio-core`. An engine implements it, and `studio-app` injects the implementation into one `Services` value or the engine. Executors therefore see `MediaReader`/`MediaWriter` (ADR-0015), a `HostStager` per device-owning engine, a `PreviewSink` that `studio-render` implements, and the Provider registry, never another engine. A throwaway spike ([branch `prototype/core-cross-crate-contracts`](https://github.com/dhyoprd/creative-studio/tree/prototype/core-cross-crate-contracts/prototypes/core-contracts-PROTOTYPE)) built all 13 crates this way, with no cycles and no edge outside ADR-0003's table.

## Considered Options

- **Producers always hand over host memory, with no staging trait**: rejected. GPU-resident values could then never cross an edge, and each producer would carry its own readback code. One `HostStager` seam also gives the post-v1 interop paths (ADR-0009) a place to plug in.
- **The scheduler lifts per-frame Nodes automatically**: rejected. It hides the `MediaRef` from executors that need temporal windows.
- **A core executor-factory registry, so that `studio-wasm` registers Plugin Nodes itself**: rejected. It contradicts "only `studio-app` registers executors" (ADR-0003) for no gain.
- **App-level handlers for some Command variants**: rejected in favour of a typed trait.

## Consequences

- **Staging.** `HostStager { stages(device), to_host(tensor) }` lives in core. `studio-render` implements it for Vulkan/Metal textures and `studio-ml` for CUDA. `ExecCtx::to_host` picks the stager that owns the tensor's device. `studio-media` and Wasm guests only ever read host memory.
- **Per-frame Nodes.** A `Frames` port accepts a Video or Image reference. The core helper `ExecCtx::map_frames` opens the reader in the format the consumer asks for, maps each Frame, stages it, writes it through `MediaWriter`, previews the first Frame, and checks for cancellation. Shader Nodes, Wasm Nodes and native per-frame executors all use it. Executors that need several Frames at once open readers themselves.
- **Plugins.** `studio-wasm` loads and validates a package and returns its Wasm executors plus unbound Shader Node declarations. `studio-app` registers the Wasm executors and binds each Shader Node declaration to `studio-render`'s generic Shader Node executor (ADR-0017). The node registry is an immutable snapshot behind an `Arc`. Installing a Plugin mid-session builds a new snapshot and swaps it in through a command, and each compile uses the snapshot current at that moment.
- **Multi-engine sessions.** Core defines `SessionHost` with methods for playback and Export. `studio-app` implements it by wiring `studio-media`'s decoder or encoder to `studio-render`'s compositor. The project writer calls it for `StartPlayback` and Export commands, so both stay in core's command API (ADR-0002, ADR-0011, ADR-0015).
- **Previews.** Events carry a `FrameStreamId` from `PreviewSink`, never pixels (ADR-0011).
