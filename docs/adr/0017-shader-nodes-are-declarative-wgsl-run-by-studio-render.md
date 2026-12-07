# Shader Nodes are declarative WGSL run by studio-render, and Wasm Nodes get no GPU access in v1

A Shader Node is WGSL plus a manifest entry in a Plugin (ADR-0016), with no Wasm code of its own. When the Plugin loads, the shader is validated with naga. A generic `studio-render` executor, registered by `studio-app`, runs it with a fixed layout: one compute entry point, N input Frames as linear `Rgba16Float` textures, one output texture, and a uniform block built from the declared params. `studio-wasm` may depend only on `studio-core` (ADR-0003), and `studio-render` owns the device (ADR-0011), so GPU work has to run there. The declarative form covers post-process filters without putting a GPU interface on the WIT surface.

## Considered Options

- **A `gpu` WIT interface that lets Wasm Nodes dispatch their own bundled kernels**: deferred. It is more flexible, but it widens the v1 sandbox surface and needs a core GPU-dispatch trait. Revisit it once we have real demand.

## Consequences

- Multi-pass shaders are post-v1.
- Like native `studio-render` Nodes, a Shader Node's output may differ by a few ULPs across GPUs and drivers under one cache key. We accept that, and Shader Nodes follow the same cost-class rules as native Nodes. Only CPU Wasm Nodes are bit-exact.
