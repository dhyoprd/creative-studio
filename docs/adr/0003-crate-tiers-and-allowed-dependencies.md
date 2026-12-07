# Crates are layered in strict tiers with no edges between siblings in a feature tier

Building on ADR-0001, the workspace is layered so every dependency points downward and features compose only as nodes in an Execution DAG, never by calling each other:

| Tier | Crates | May depend on |
|---|---|---|
| Composition root | `studio-app` (binary only: desktop by default, `--headless` daemon) | everything |
| Presentation | `studio-ui` | `studio-core`, `studio-render`, `studio-agent` |
| Orchestration | `studio-agent` | `studio-core` |
| Features | `studio-3d`, `studio-audio`, `studio-editing`, `studio-vfx`, `studio-biz` | `studio-core` + any engine; never another feature |
| Engines | `studio-ml`, `studio-render`, `studio-media` | `studio-core` only; never another engine |
| Plugin host | `studio-wasm` | `studio-core` only |
| Kernel | `studio-core` | no workspace crate |

Engines exchange data only through core's Tensor Bus. `studio-agent` refers to node types by registry identifier, so it has no compile-time dependency on features. `studio-ui` may call `studio-agent` directly only for local, non-mutating drafting (streaming script/chat drafts, proposed Storyboards and Node Graphs); every project mutation goes through the command API (ADR-0002). `studio-app` is the only place executors are registered.

## Consequences

- The Script Hook Generator moves from `studio-biz` into `studio-agent`, because a feature may not depend on the orchestration tier; `studio-biz` keeps Hook Strength analytics and Format Adapters.
- Plugin nodes in `studio-wasm` are indistinguishable from native nodes; they reach other capabilities only by being wired next to them in an Execution DAG or through host capabilities granted by the WIT surface.
