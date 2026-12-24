# The Execution DAG is content-addressed, passes whole values, and reuses paid results

Every Node output is cached under a BLAKE3 key over its node type and version, params, seed, routed Endpoint (ADR-0004), model hash, and input keys. An edit therefore invalidates exactly its downstream keys without dirty flags. Undo and earlier variants hit the cache again, and two Runs needing the same key share one execution. A matching key reuses the cached result even for non-reproducible cloud Jobs. A new result needs an explicit re-roll, which changes the seed and therefore the key, so a Run never silently re-bills a Provider. Nodes run once per Run on complete values rather than streaming chunks, so caching, cancellation, and Provider Jobs (which are whole-value anyway) share one simple model. Long media moves as file- or Asset-backed frame sequences that are decoded on demand.

## Considered Options

- **Dirty-flag invalidation**: rejected. Undo and variant switching recompute, and nothing is reused across sessions.
- **Always resubmitting Provider Jobs**: rejected. Re-running an unchanged graph would spend money for a different random result the user did not ask for.
- **Streaming frame/chunk ports between Nodes**: rejected for v1. Pipelining long local video is not worth complicating the cache keys, cancellation, and the mix with cloud Nodes.

## Consequences

- A Run may cover only part of the DAG. Only a successful Run that completes the Shot's Output Nodes yields a Take. Output Node results and any intermediates the user pins become Assets by adding a manifest entry over the existing blob.
- On failure, the failed Node's descendants are skipped and independent branches still run, so their results are cached for the retry.
- Cancellation is cooperative. A paid result that arrives after cancel is still cached, and partial outputs never are.
- Runs are not durable. After a crash the cache holds every finished Node, and reattaching to remote Jobs is the Job layer's concern (ADR-0004).
- Executors declare a cost class. Only expensive outputs (Provider Jobs, ML inference) persist to the per-user disk cache, and cheap transforms are recomputed.
- What identifies a person, such as a face embedding, is the exception. It is biometric data, so it stays in the memory of the open project and is never written to the disk cache, which every project shares and which outlives them all. The Provider that made it is told to forget it once the project has it, so closing the project deletes it, and making it again costs a moment of local work.
- What an analysis finds is a value and not media: its places, confidences and vectors are whole millionths, rounded once when the Model's answer is taken in. Floats have no reliable equality and more than one way to be written, and a cached value must read back as the same one.
