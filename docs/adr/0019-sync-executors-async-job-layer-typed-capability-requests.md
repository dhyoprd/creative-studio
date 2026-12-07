# Executors are synchronous, Provider Jobs are async in core's Job layer, and each Capability has a typed request in core

Most Node work is blocking CPU, GPU, or Wasm work: candle and ort inference, `studio-render` submits, and Wasmtime calls (ADR-0016 is synchronous). Provider adapters, by contrast, are network clients that poll or stream for minutes (ADR-0005). So `Executor::execute` stays synchronous and runs on a worker pool. Provider `submit`/`poll` are async on one tokio runtime owned by core's Job layer, and `ExecCtx::submit_job` blocks its worker until the Job reaches a terminal state. Features build a Provider-neutral request and `studio-ml` adapters consume it, so core owns one serde type per Capability (e.g. `JobRequest::TextToVideo { prompt, duration, camera, seed }`, camera in glTF, ADR-0010). A generic `JobNode` executor submits that request to the Endpoint that Routing pinned.

## Considered Options

- **Async everywhere**: rejected. Every CPU executor would need `spawn_blocking`, and Wasm/candle code gains nothing from it.
- **Sync everywhere**: rejected. Every in-flight cloud Job would hold an OS thread for minutes while it polls.
- **Untyped JSON requests with a JSON Schema per Capability**: rejected. Adding a Capability would not touch core, but nothing would check at compile time that a feature's request matches what an adapter expects. With typed requests, the serde types also generate the wire schema (ADR-0008).

## Consequences

- Adding a Capability is an additive change to `studio-core` (a new request variant), followed by adapters in `studio-ml`.
- Executors that wait on Jobs block their worker threads, so those waits must not starve CPU executors (for example, a separate pool or a cap on concurrent Job waits). Sizing is an implementation detail.
