# The agent drafts Shot Briefs that deterministic Recipes compile into Node Graphs, and never runs anything

Turning a Script into Storyboard Node Graphs takes two stages. First, the LLM decomposes the Script into Scenes and Shots, each carrying a Shot Brief, and picks a Recipe for every Shot. Second, a pure Rust compiler expands each Brief through its Recipe into the Shot's Node Graph. The LLM never emits raw Nodes or edges, so every agent-made graph is valid against the registry, reproducible from (Brief, Recipe version, registry snapshot), and testable without a model. Everything the agent produces is a Draft: an ephemeral batch of core commands against a base project revision, which the user applies atomically as one undo step or discards. The agent never applies a Draft, starts a Run, or re-rolls by itself, so all mutation and all spending on generation stays an explicit user action.

## Considered Options

- **The LLM writes graphs from a registry manifest, with a validate-and-repair loop**: rejected for v1. It is less predictable, harder to test, and fails in ways the user cannot fix.
- **Recipe plus bounded LLM graph patches**: deferred. It adds a second authoring path before the first one is proven.
- **Single-pass Script → graphs**: rejected. The user could not review the Storyboard before graphs (and costs) exist.
- **Persisted Drafts or a shadow project**: rejected. Revision-checked command batches (ADR-0008) already give atomic apply and undo without a second copy of project state.
- **An autonomous refine loop with a VLM critic**: rejected for v1. It would spend money without a user action.

## Consequences

- Once generated, a Shot's Node Graph is authoritative. Editing its Brief only offers a regenerate Draft and never rewrites the graph automatically.
- Recipes are versioned declarative data embedded in `studio-agent`, naming node types by registry id (ADR-0003). A Recipe is offered only when every node type it needs is in the current registry snapshot. Plugins cannot add Recipes in v1. The Brief's Camera Moves become the graph's Camera Path. Recipes leave seeds unset, so core assigns and records them.
- The Script is one project document, changed by a command. Each Brief keeps its source excerpt. Re-decomposing an edited Script produces a diff Draft that adds Shots and updates Briefs, and turns Shots it would drop into unplaced Shots. Shots and Takes are never deleted.
- Decomposition matches Characters by name and proposes new ones without references. A Recipe adds Character Lock only for Characters that have references, and warns otherwise.
- Hook Variations are text Drafts of the Script's opening. The project keeps one Storyboard.
- In v1 the agent is reachable only in-process from `studio-ui`. Draft, Brief and command types are core serde types, so exposing drafting to headless clients later is additive.
