# Every model call is a Job routed to an Endpoint at compile time, with all Provider adapters in studio-ml

Local inference, cloud generation APIs, and Remote Workers all sit behind one `Provider` abstraction: the local machine is a Provider like any other, so caching, replay, persistence, cost tracking, and fallback follow a single Job path instead of two. A Node asks for a Capability, and Routing resolves it to an Endpoint (one Model on one Provider) when the Node Graph is compiled, pinning the choice into the immutable Execution DAG so cost can be estimated before a Run and a Take's provenance is exact; any runtime fallback is recorded on the Run and never rewrites the DAG. The trait, Job records, registry, and Router live in `studio-core`; every adapter, local (`candle`/`ort`) or cloud (fal, ElevenLabs, behind cargo features), lives in `studio-ml`, which becomes the Model execution engine rather than a local-only ML crate, keeping the workspace at 13 crates.

## Considered Options

- **Local inference as a separate executor path, Provider meaning external only**: rejected, because the router would then choose between two unrelated abstractions and every cross-cutting concern would be built twice.
- **Routing at dispatch time**: rejected. It reacts to live load, but the DAG would no longer say what will run, cost could not be estimated before a Run, and replay would be ambiguous.
- **A 14th `studio-cloud` engine crate, or adapters in `studio-app`**: rejected. Nodes reach Providers only through core's registry, so features never depend on wherever the adapters live, and a separate crate bought nothing but one more box.

## Consequences

- When the Routing Policy or the curated quality table changes, or an Endpoint retires, Routing happens again at the next compile. Existing Takes are untouched, a Node pinned to a retired Endpoint fails to compile, and re-routing never marks a Shot Stale.
- Automatic fallback stays within the same Model. Falling back to a different Model needs the Node to opt in, and local VRAM contention makes a Job wait rather than spend money on a remote Endpoint.
