# Plugins are deterministic WIT components with no Permissions in v1, pinned by package hash, and fed host-owned media resources

A Plugin is one package file. It holds a manifest, an optional WebAssembly component, and any WGSL files for Shader Nodes (ADR-0017). In v1 a Plugin can only add Node types. The component targets our own WIT package `studio:plugin@0.1.0`, which is synchronous and uses the Component Model on WASI 0.2. We version that package independently of Wasmtime, which `studio-wasm` pins to an LTS release (48 now, then 60). A v1 world imports only `studio:*` interfaces, logging, and a random source seeded from the Node's seed. It gets no clocks, filesystem, sockets, HTTP, environment, or threads. Wasmtime runs with NaN canonicalisation and deterministic relaxed-SIMD.

That makes a Plugin Node bit-exact by construction, which ADR-0006 needs: cheap outputs are recomputed rather than persisted, so one cache key must always produce one value. It also means v1 Plugins hold no Permissions and need no install prompt. The cache key's node version is the BLAKE3 hash of the whole package. Projects record each Plugin's id and hash, and Plugins are installed per user. If a Plugin is missing or has a different hash, its Nodes fail to compile, as with a retired Endpoint (ADR-0004), until the user installs it or re-pins the Node.

## Considered Options

- **Raw core modules with our own pointer/length ABI**: rejected. It has the lowest call overhead, but every guest language would need a hand-written shim, and host-owned resources already avoid the large copies.
- **WASI 0.3 async now**: deferred. wasmtime-wasi 51 still calls p3 experimental. A `@0.2.0` world follows once it is stable.
- **Fuel metering**: rejected. Determinism comes from the imports, not from fuel. Epoch interruption is 2–3x cheaper and is enough for cancellation.
- **Embedding Plugins in the `.studio` bundle**: rejected. Opening a project would then bring code with it.
- **Pinning by id + semver**: rejected. A Plugin update could silently change the values behind existing cache keys.
- **Provider-adapter Plugins, Export hooks, and model parsers in v1**: Provider adapters are deferred to a later world that needs network Permissions and secret handling. Export hooks and model parsers are out of scope.

## Consequences

- **Media crosses as host-owned resources, never whole values.** Frames, masks (single-channel Frames), CPU tensors staged through host memory, and media readers and writers over core's `MediaReader`/`MediaWriter` (ADR-0015) are WIT `resource`s. Guests copy in only the regions they touch and write results through writers the host allocates. Whole-frame `list<u8>` is not allowed on the WIT surface. Latents are not exposed. Plugins never submit Jobs: they reach Models only by being wired next to them (ADR-0003). A benchmark on 1080p and 4K Frames comes before implementation.
- **Execution:** Plugins run in process. Every Node execution gets a fresh `Store` and instance from a pooling allocator, so no state survives between executions. Compiled code is cached per exact engine version. Plugin Nodes run wherever the Run runs. They are not Jobs, so they are never offloaded to a Remote Worker (ADR-0005).
- **Limits:** the default memory cap is 1 GiB. A manifest may request up to 4 GiB, and the user may lower that per Plugin. Epoch interruption makes cancellation preemptive. There is no fixed timeout, but the UI flags a Node that runs far past its estimate. A trap, out-of-memory error, or cancel fails the Node, and its descendants are skipped (ADR-0006).
- **The manifest declares every Node type:** ports, typed params with ranges, cost class, and memory request. The UI and `studio-agent` list Plugin Nodes without instantiating anything, and the inspector is generated from the params. Plugins ship no UI code in v1. When a Plugin loads, the host checks that the component's exports match the manifest.
- **Authoring:** we publish the WIT package and a thin Rust guest crate, kept outside the 13-crate workspace, plus a `studio plugin pack`/`validate` subcommand in `studio-app`. Other languages can use the WIT with their own tooling, but we do not officially support them.
