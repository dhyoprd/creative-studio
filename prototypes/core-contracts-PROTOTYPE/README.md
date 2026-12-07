# PROTOTYPE: core cross-crate contracts spike (throwaway, never merge)

Wayfinder ticket: [Prototype core cross-crate traits and execution-DAG schema across studio-core, studio-ml, studio-render, and studio-ui](https://github.com/dhyoprd/creative-studio/issues/11).

**Question:** do the settled contracts (ADR-0001–0017) compose as 13 crates with no cycles and no forbidden edges, and where do they rub?

```sh
cargo run -p studio-app --bin tiers       # real crate graph vs the ADR-0003 tier table
cargo run -p studio-app --bin studio-app  # end-to-end scenario, 14 steps, prints state after each
```

All engines are fakes (no wgpu, libav, candle, wasmtime). The signatures in `crates/studio-core/src` are the point.

| Seam | Where |
|---|---|
| ids, rational time, Tensor Bus handle + HostStager | `studio-core/src/{ids,time,tensor}.rs` |
| MediaRef, MediaReader/MediaWriter, BlobStore | `studio-core/src/media.rs` |
| Node Graph JSON schema (persisted per Shot) | `studio-core/src/graph.rs` |
| Node types, Executor, ExecCtx, Services, map_frames, JobNode | `studio-core/src/registry.rs` |
| Provider, Capability, JobRequest, compile-time Routing | `studio-core/src/provider.rs` |
| compile: validate, route, cache keys | `studio-core/src/dag.rs` |
| scheduler, memory + disk cache | `studio-core/src/run.rs` |
| Command/Event, single writer, SessionHost, in-process channel | `studio-core/src/api.rs` |
| Plugin load: wasm executors + unbound Shader Node decls | `studio-wasm/src/lib.rs` |
| device, texture rings, ShaderNodeExecutor, stager, compositor | `studio-render/src/lib.rs` |
| local + fal Providers, glTF->OpenCV at the edge | `studio-ml/src/lib.rs` |
| composition root + scenario | `studio-app/src/main.rs` |
