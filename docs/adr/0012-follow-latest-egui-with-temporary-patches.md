# studio-ui follows the newest egui minor, carrying temporary patched forks of lagging widget crates

egui breaks its API every 6 to 10 weeks. `egui-snarl` (the node graph) and `transform-gizmo-egui` have lagged it by 3 to 7 weeks, and egui 0.36.2 is currently the only minor where every UI crate resolves from crates.io. We still track the newest egui minor (0.38 at the time of writing). We carry temporary `[patch]` forks of whichever widget crates lag behind, and we send each bump upstream and drop the fork once upstream releases. Pinning an old minor would leave the workspace two releases behind before v1 ships and would make each later bump larger. `wgpu` only moves when `egui-wgpu` moves, and both go in one coordinated bump. The unsafe, hal-level interop code stays in one isolated `studio-render` module, so that bump has a single place to port.

## Consequences

- egui-snarl sits behind a `NodeGraphView` adapter inside `studio-ui`, which keeps a slow or abandoned upstream a local swap (to `egui_graph` or a custom canvas).
- The panel layout uses `egui_tiles`, which ships the day after each egui release and is dual-licensed MIT OR Apache-2.0.
