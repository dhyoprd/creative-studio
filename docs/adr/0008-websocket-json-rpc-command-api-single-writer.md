# The command API is JSON-RPC 2.0 over WebSocket, defined by Rust types, applied by one writer per project

ADR-0002 fixed that the desktop UI, headless clients, and Remote Workers (ADR-0005) share one command/event API. Its wire form is JSON-RPC 2.0 over a WebSocket. Commands and queries are requests, and events are notifications on subscriptions. Binary frames carry bulk payloads (Arrow IPC for host tensors and Frames, raw chunks for blobs) and are referenced from the JSON by payload id. In process, the same Rust enums travel unserialized over channels. The `studio-core` serde types are the only schema; JSON Schema and TypeScript bindings are generated from them, the protocol version is checked at handshake, and changes within a major version are additive only. We rejected gRPC because it would add a second schema language and needs grpc-web to reach browsers.

## Consequences

- Each open project has a single writer task that applies domain commands in order. Every applied command bumps a project revision and emits a change event, and a command may name the revision it expects and is rejected on a mismatch.
- Undo and redo are commands in core, so they behave the same from the UI, the agent, and scripts. Undo history lasts only for the session; generations are already durable as Takes.
- Clients, the in-process UI included, fetch a snapshot at revision N and then apply revisioned change events, re-fetching the snapshot if they detect a gap.
- Progress and live previews are ephemeral, coalesced to the latest per Node, and never persisted. Over WebSocket, previews are encoded images at a rate and size the client requests.
- A local client imports media by path. A remote client uploads chunks, and core verifies their BLAKE3 hash before committing the Asset.
- The engine binds to localhost only and requires a bearer token from a user-only file. Exposing it on the network, as a Remote Worker for example, takes an explicit flag and TLS.
