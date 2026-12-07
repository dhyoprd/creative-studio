# The agent's own LLM calls are Jobs, and rig-core is a studio-ml adapter

`studio-agent` needs an LLM to decompose a Script, write Hook Variations and refine Shot Briefs. The obvious move is to put `rig-core` inside `studio-agent`. We didn't, because ADR-0004 makes every model call a Job, and ADR-0003 lets `studio-agent` depend only on `studio-core`. Instead, `studio-core` gains a structured-text Capability with one typed request (ADR-0019): messages plus a JSON Schema generated from the agent's serde type. The agent submits it through core's Job service, outside any Run. A single `rig-core` 0.47-backed adapter in `studio-ml`, pinned to an exact version, serves it for the Anthropic, OpenAI and Ollama (localhost) Providers. That way Routing Policy, offline/local-only mode, the budget and confirm threshold, the cost ledger and caching apply to the agent exactly as they do to Nodes, and rig-core's churn stays behind one adapter.

## Considered Options

- **`studio-agent` owns `rig-core` directly**: rejected. Agent calls would bypass Routing, the budget and offline mode, and caching and cost tracking would have to be built a second time.
- **Hybrid (rig-core in the agent, with routing and cost reported to core)**: rejected. It keeps two call paths that drift apart.
- **Reusing the fal adapter's hosted LLMs only**: rejected. It gives no offline path and no direct vendor choice.

## Consequences

- Agent Jobs go on the project's Job ledger with origin = Agent and are cached by Job fingerprint, with the prompt-template version in the key. Re-running a stage on unchanged inputs returns the identical result without re-billing, and new alternatives need an explicit re-roll. That cache-exact replay is the only determinism claimed.
- Results come back inline as JSON or text. They are never Assets and never yield Takes. Streamed tokens are ephemeral progress events.
- v1 calls are structured output only. An invalid response gets at most two repair Jobs with the validation error appended, then fails visibly. No tool calling or MCP passes through the facade.
- With no LLM Endpoint available (for example offline without Ollama), agent features are disabled with a clear message. In-process LLMs on candle are a `studio-ml` local-Model decision.
