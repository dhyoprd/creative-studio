# Research: cloud generative APIs, remote GPU workers, rig-core, and the Wasmtime Component Model

- **Date checked:** 2026-12-04. Every version, price and limit below was read from the linked source on that date.
- **Feeds:** "Decide hybrid cloud provider abstraction, scored model routing, and remote worker offload" and "Decide studio-wasm plugin ABI, WIT surface, and capability sandboxing". It also covers the `rig-core` vs `reqwest` choice for `studio-agent`.
- **Method:** Primary sources only: provider API docs and OpenAPI pages, pricing pages, crates.io and docs.rs, GitHub repos and issues, the Hugging Face model API, docs.wasmtime.dev, and the WebAssembly/component-model spec. Context7 was not used because its MCP server failed to connect this session. Claims that could not be confirmed from a primary source are marked **[unverified]**.

---

## 1. Summary and recommendation

**Cloud routing (`studio-core`)**

- Write our own small provider adapters on `reqwest`, behind one `JobProvider` trait. Make **polling (or SSE where offered) the baseline** completion signal. Treat webhooks as an optional speed-up for server deployments.
- The reason: the six providers share only a submit → job id → status → output URL shape. Their completion signals, signature schemes and output-URL lifetimes all differ. A desktop studio usually has no public URL to receive webhooks.
- None of the six ships an official Rust SDK except ElevenLabs, whose `elevenlabs-rust-sdk` 1.0.0 was published on 2026-11-30.
- **Download every output into our own content-addressed store as soon as the job completes.** Some lifetimes are short: Replicate deletes API outputs after 1 hour, RunPod keeps `/run` results for 30 minutes, and fal can stop retrying webhooks after about 6 minutes.

**Scoring signals**

- The APIs give us cost, latency and lifecycle data, but no quality data.
  - fal has a pricing API (`GET /v1/models/pricing`) and a `retires_at`/`replacement` field on each model.
  - Tripo, Meshy and ElevenLabs return per-task cost in credits or characters.
  - Replicate and RunPod return compute seconds, which we multiply by a published per-second price.
- The quality columns of the "score matrix" must come from our own evaluations.

**Model names in the spec are stale**

- **WAN 2.1 → Wan 2.2.** Wan 2.2 (Apache-2.0) is the newest Wan release with downloadable weights. Wan 2.5, 2.6, 2.7 and 3.0 are served by providers, but no weights have been published.
- **HunyuanVideo → HunyuanVideo-1.5.** Its licence is not an OSI licence.
- **Flux → FLUX.2 and FLUX.3.** Most FLUX.2 and FLUX.3 weights have non-commercial or "Kommunity" licences. The exceptions are FLUX.2-klein-4B and FLUX.1-schnell, which are Apache-2.0.

**LLM layer (`studio-agent`)**

- Use **`rig-core` 0.47.x behind our own `LlmClient` facade**, with an exact version pin.
- It does what we need: schema-checked structured output with reprompting, tool calling, streaming, MCP through `rig-rmcp`, more than 20 providers, and a runtime `vendor/model` catalog that includes token prices. It is MIT licensed.
- The cost is churn. It is pre-1.0, had 10 minor releases between May and December 2026, and its CHANGELOG has about 290 entries marked `[breaking]`.
- The fallback is a thin `reqwest` + `schemars` + `jsonschema` client for one or two providers. It is only worth it if we want zero churn.

**Plugins (`studio-wasm`)**

- Use the **Component Model and WIT, targeting WASI 0.2 imports** (Tier 1 in Wasmtime).
- Build a deny-by-default `WasiCtx`: no directories, no network, no environment variables.
- Cap memory with `StoreLimits`. Set CPU deadlines with **epoch interruption**, and switch to fuel only if we need determinism.
- **Pass images and tensors as host-owned `resource` handles**, not as whole-frame `list<u8>`. Every `list<u8>` that crosses the boundary is copied. The component model has no shared memory or caller-supplied buffers yet: those are listed as future or gated features.
- Use typed `bindgen!` APIs, never the dynamic `Val` API. A Wasmtime issue measured `Val` as 100–200x slower for large `list<u8>`.
- Version our own WIT package (`studio:plugin@x.y.z`) independently of Wasmtime's monthly major versions. Track Wasmtime LTS releases.

---

## 2. Cloud generative APIs and remote GPU platforms

### 2.1 Provider comparison

| | **fal.ai** | **Replicate** | **RunPod Serverless** | **Tripo3D** | **Meshy** | **ElevenLabs (TTS)** |
|---|---|---|---|---|---|---|
| **Job model** | Queue: `POST https://queue.fal.run/{owner}/{app}` returns `request_id` plus status, result and cancel URLs. A sync `fal.run` path also exists. [1] | Async prediction: `POST /v1/predictions`. `Prefer: wait=n` (1–60 s) holds the request open, otherwise it returns in `starting`. `Cancel-After` sets a deadline. [6] | `/run` (async) and `/runsync` (sync). `policy.executionTimeout` defaults to 10 min (maximum 7 days); `ttl` defaults to 24 h. [10] | Async task: `POST https://openapi.tripo3d.com/v3/generation/text-to-model` returns `task_id`. [13] | Async task: `POST /openapi/v2/text-to-3d` returns 202 with a `PENDING` task. [17] | Synchronous: `POST /v1/text-to-speech/{voice_id}` returns audio bytes. HTTP chunked streaming and WebSocket variants also exist. [21][22] |
| **Completion signal** | Poll `GET …/requests/{id}/status`, or **SSE** at `…/status/stream`, or a webhook via `?fal_webhook=`. [1] | Poll, **SSE** (`urls.stream` when the model streams), or a webhook. `webhook_events_filter` takes `start`, `output`, `logs` and `completed`; `output` and `logs` are throttled to one every 500 ms. [6][7] | Poll `/status/{id}`, stream from `/stream/{id}` (JSON chunks of at most 1 MB), or a top-level `webhook` field. [10][11] | Poll the Task Query API, or webhooks (`task.completed`, `task.failed`, `balance.low`). [13][14] | Poll `GET /openapi/v2/tasks/{id}`, or `…/tasks/{id}/stream` (protocol not described on the page), or account-wide dashboard webhooks (at most 5 active). [17][18] | No job: the response is the audio. Webhooks exist only for async speech-to-text and agent features. [23] |
| **Webhook signing** | **Ed25519.** Headers `X-Fal-Webhook-{Request-Id,User-Id,Timestamp,Signature}`. The signed message is `id\nuser\nts\nsha256hex(body)`. Keys come from the JWKS at `https://rest.fal.ai/.well-known/jwks.json` (cache for at most 24 h). Timestamp tolerance ±300 s. [2] | **HMAC-SHA256** in the Standard Webhooks layout: `webhook-id`, `webhook-timestamp`, `webhook-signature`. The secret is a `whsec_` key from `GET /v1/webhooks/default/secret`. The docs give no tolerance value. [8] | **None documented.** RunPod's own migration guide suggests putting a secret token in the URL and re-checking `/status`. [12] | **HMAC-SHA256** over `{t}.{raw_body}`. Header `Tripo-Webhook-Signature: t=…,v1=…`. Replay check of about 300 s is optional. [14] | **No signature.** A shared secret is echoed in `X-MESHY-API-WEBHOOK-SECRET-KEY`. [18] | HMAC through the `ElevenLabs-Signature` header (STT webhooks). [23] |
| **Webhook retries** | 2xx expected. Up to 31 retries with backoff. Retries stop when the stored result expires: about 1 h, or about 6 min if the result is 10 KB or larger. Redirects are not followed. [2] | Retried on network failure. Redirects are not followed. [6] | 2 retries, 10 s apart. [10] | Automatic retries. Deduplicate on `Tripo-Webhook-Delivery`. Respond within about 5 s. [14] | Up to 4 retries for in-progress updates and 9 for final ones. Deactivated after 20 consecutive failures. Deliveries can arrive out of order. [18] | Delivered once by default. Retries are optional and deduplicated on `ElevenLabs-Webhook-Delivery-Id`. [23] |
| **Output formats** | Varies by model. Media comes back as URLs on fal's CDN (for example `v3b.fal.media`). [3] | Varies by model. Files are served from `replicate.delivery`. [6] | Whatever our worker returns. Payload limit is 10 MB for `/run` and 20 MB for `/runsync`. Larger files should go to S3 via `s3Config`. [11] | GLB by default. `quad=true` forces FBX. The convert endpoint outputs GLTF, FBX, USDZ, OBJ, STL and 3MF. [13][15] | `target_formats` defaults to glb, obj, fbx, stl and usdz, and also accepts 3mf. PBR texture maps are returned as separate URLs. [17] | mp3 (22.05–44.1 kHz, 32–192 kbps), opus 48 kHz, pcm 8–48 kHz, wav 8–48 kHz, μ-law and A-law. 44.1 kHz pcm and wav need the Pro tier. [21] |
| **Output URL lifetime** | "At least 7 days" by default. Configurable per request with `X-Fal-Object-Lifecycle-Preference`. [3] | **Inputs, outputs, files and logs are deleted after 1 hour** for API predictions. [6][9] | Results last **30 min** after `/run` and 1 min (at most 5) after `/runsync`. RunPod-hosted public endpoints keep URLs for 7 days. [10][25] | 7-day asset retention, with `files_expire_at` and `files_expired` fields. A community Go SDK claims URLs expire after about 5 min **[unverified]**. [14] | Signed URLs with an `Expires` parameter. The **task is deleted 3 days** after it finishes, except on enterprise accounts. `expires_at` is null for text-to-3D. [17] | Not applicable: audio is returned inline. |
| **Cost metadata from the API** | `metrics.inference_time` in status responses. `X-Fal-Billable-Units` response header **[only partly verified: listed among platform response headers; not confirmed on queue results]**. Platform API: `GET https://api.fal.ai/v1/models/pricing?endpoint_id=…` returns `unit_price`, `unit` and `currency`. Also `/models/pricing/estimate`, `/models/usage` and billing events. [1][4][5] | `metrics.predict_time` and `total_time`. No price field in responses and no pricing API. Prices are per second of hardware or per output, published on the pricing page. [6][16] | `delayTime` and `executionTime` in ms on `/status`. Billing is per second from worker start to full stop. [11][19] | `credits_consumed`, and on webhooks also `cost_amount` and `currency`. [13][14] | `consumed_credits` on the task; refunded on failure. A price table in credits is published. [17][20] | A `character-cost` response header, plus `request-id`. [24] |
| **Rate limits** | Per-account concurrency: 2 at the start, rising automatically to 40 as credits are bought. Requests over the limit are queued. [3] | 600 creates per minute and 3,000 other requests per minute. 429 when exceeded. Accounts with only granted credit are limited to 6 per minute. [6][26] | Per endpoint, per 10 s: `/run` 1000 (200 concurrent), `/runsync` 2000 (400), `/status` 2000 (400). Default spend cap is $80/h. [10][19] | `X-RateLimit-*` headers; numbers not published. Default concurrency per account: H-series 10, P-series 5. 429 with code 1007 (rate) or 2000 (concurrency). [27] | 20 requests/s on every self-serve plan (100 on Enterprise). Concurrent tasks: Pro 10, Premium 30, Studio 60, Ultra 100. [28] | Concurrency by plan, for example Pro: Multilingual v2 10, Flash 20. Scale and Business: 15 and 30. [22] |
| **Rust SDK** | None official. Official SDKs cover Python, JS/TS, Swift, Java/Kotlin and Dart. Community crate `fal` 0.3.6 (MIT OR Apache-2.0), last released 2025-03. [29][30] | None official. Official SDKs cover Node, Python, Swift and Go, plus an MCP server. An OpenAPI schema is published. Community crate `replicate` 2.0.2 (MIT). [31][30] | None official. Official SDKs cover Python, JS and Go. Community crates `runpod` 0.1.30 and `runpod-sdk` 0.9.0 (MIT). [32][30] | None official. Community crate `tripo3d` 0.4.0 (MIT), last released 2025-07. [30] | None official. The `meshy` crate is a 0.0.1-Alpha placeholder. [30] | **Official:** `elevenlabs-rust-sdk` 1.1.0 (MIT), repo `elevenlabs/elevenlabs-rust`, first published 2026-11-30. [33][30] |

**Aggregation note.** fal's public model registry also hosts Tripo, Meshy, ElevenLabs, Wan 2.2–3.0, FLUX.2 and FLUX.3 endpoints. Examples: `tripo3d/h3.1/text-to-3d`, `meshy/v7.1/text-to-3d`, `elevenlabs/tts/eleven-v4`, `alibaba/wan-3.0/text-to-video` and `blackforestlabs/flux-3/text-to-video` [34]. One fal adapter can therefore reach every modality in the spec. Whether fal's prices for these third-party models match the vendors' own prices was **not verified**.

### 2.2 Open-weight models named in the spec vs current

| Named in spec | Current open-weight successor (weights published) | Licence (HF metadata) | Hosted on providers |
|---|---|---|---|
| WAN 2.1 | **Wan 2.2** (T2V/I2V-A14B, TI2V-5B; 2025-07). Later open releases are specialised models only: Wan2.2-Animate-2-14B (2026-07/08) and Wan-Dancer-14B (2026-07). No weights for 2.5, 2.6, 2.7 or 3.0 appear in the Wan-AI HF org or the Wan-Video GitHub org. [35][36] | Apache-2.0 [35] | fal: `fal-ai/wan/v2.2-a14b/*` is active but **`retires_at` 2027-01-04**, with a suggested replacement. fal also serves API-only `wan/v2.6/*`, `fal-ai/wan/v2.7/*` and `alibaba/wan-3.0/*` [34]. RunPod public endpoints: Wan 2.1, 2.2, 2.5 and 2.6 [25]. Replicate: a Wan 2.2 collection under `wan-video` [37]. |
| HunyuanVideo | **HunyuanVideo-1.5** (8.3B, HF 2025-11-18) [35] | `tencent-hunyuan-community` (not OSI) [35] | On fal, the old `hunyuan-video*` endpoints are deprecated and no 1.5 endpoint was found [34]. Replicate shows only the original `tencent/hunyuan-video` [37]. **Hosted 1.5 availability is unverified.** We would need to self-host on RunPod. |
| Flux (FLUX.1) | **FLUX.2** (dev, klein-4B and 9B; 2025-11 to 2026-01) and **FLUX.3 image-klein** (2026-10) [35] | FLUX.2-dev and klein-9B: `flux-non-commercial-license`. **FLUX.2-klein-4B: Apache-2.0.** flux-3-image-klein: `flux-kommunity-license`. FLUX.1-schnell: Apache-2.0. [35] | fal: `fal-ai/flux-2*` and `blackforestlabs/flux-3*`, including FLUX.3 video endpoints [34]. RunPod: Flux Dev and Schnell [25]. Replicate: FLUX 1.1 Pro, Dev and Schnell at listed per-image prices [16]. |

The licence on the weights matters only if we **self-host** a model, for example on RunPod. When we call a hosted API, the provider's terms and the per-model licence apply. fal publishes a `license_type` field for each model (for example, `"commercial"` on Wan 2.2) [34].

### 2.3 What this means for a provider-agnostic `studio-core` job and routing layer

**Common denominator.** Every provider supports this shape:

```
submit(input) -> ProviderJobId
status(id)    -> Queued{position?} | Running{progress?} | Succeeded{outputs: Vec<RemoteAsset>} | Failed{error} | Cancelled
cancel(id)    -> best-effort   (fal 200/202/400 semantics; Replicate cancel; RunPod /cancel; Meshy: only DELETE task documented, cancel semantics not checked; Tripo: not checked)
```

Design implications:

1. **Polling is the canonical completion path.** SSE (fal, Replicate, RunPod stream) and webhooks are optional ways to get there faster. A desktop app cannot receive webhooks without a relay. RunPod and Meshy webhooks cannot be authenticated cryptographically [12][18]. Webhook payloads should only be trusted after re-reading the status with our own API key.
2. **Persist outputs immediately.** The shortest lifetimes are Replicate's 1 h [9], RunPod's 30 min [10], and fal's roughly 6-minute webhook retry window for large results [2]. A `RemoteAsset → LocalAsset` step should run as part of completion, not later on demand.
3. **Make jobs idempotent and deduplicate on the job id.** fal, Tripo, Meshy and ElevenLabs all document duplicate or out-of-order deliveries [2][14][18][23].
4. **Implement four signature verifiers:** Ed25519 with JWKS (fal), Standard-Webhooks HMAC (Replicate), Stripe-style `t=,v1=` HMAC (Tripo), and HMAC (ElevenLabs). The crates `ed25519-dalek` 3.0.0 (BSD-3-Clause) and `hmac` 0.13.0 (MIT OR Apache-2.0) cover them [30].
5. **Rate limits are static per plan.** Only Tripo returns `X-RateLimit-*` headers [27]. Keep a per-provider token bucket and concurrency semaphore that reads its limits from config, and treat 429 (with `Retry-After` where sent) as backpressure.

**Scoring signals we can actually get**

| Signal | Source |
|---|---|
| **Price before the run** | fal `GET /v1/models/pricing` (per image, video or GPU-second) and `/pricing/estimate` [4][5]. For the others, a static table taken from pricing pages: Replicate per-second hardware or per-output prices [16]; RunPod $/h by GPU class [19]; Meshy credits per task [20]; ElevenLabs $/1K chars [38]. |
| **Price after the run** | Tripo `credits_consumed`/`cost_amount` [14]; Meshy `consumed_credits` [17]; ElevenLabs `character-cost` [24]; Replicate `predict_time` × hardware $/s [6][16]; RunPod `executionTime` × GPU $/s [11][19]; fal billable units or usage API [4][5]. |
| **Latency** | Queue wait vs compute is separable on fal (`queue_position`, `metrics.inference_time`) [1], Replicate (`created_at`/`started_at`/`completed_at`, `predict_time`) [6], and RunPod (`delayTime`, `executionTime`) [11]. We need to measure this ourselves and keep a rolling p50/p95 per endpoint. |
| **Availability and lifecycle** | fal model registry `status`, `retires_at` and `replacement` (public, no key needed, but rate-limited) [34]. Health from RunPod `/health` [10]. |
| **Quality and capability fit** | **Not exposed by any API.** The routing matrix (faces → model A, text rendering → model B, and so on) must come from our own eval set and stay versioned in-repo. |

**Remote worker offload.** RunPod Serverless is the only platform in this set where we deploy *our own* worker image, for self-hosted open weights such as HunyuanVideo-1.5 or Wan 2.2. Per-second billing runs from worker start to stop and includes cold-start model loading, with a 5 s default idle timeout [19]. `/run` payloads are capped at 10 MB, so large inputs and outputs need presigned S3 URLs [11]. Replicate deployments (`hardware`, `min_instances`, `max_instances`) are the managed alternative [6]. The spec's "gRPC/REST" wording should read **REST/HTTPS + JSON**: none of these providers documents a gRPC job API.

---

## 3. LLM orchestration: `rig-core` vs a thin `reqwest` client

| | **rig-core 0.47.2** | **Thin reqwest client** |
|---|---|---|
| Version and cadence | 0.47.2 released 2026-12-02. Releases 0.37 (2026-05-13) through 0.47 (2026-11-20) come roughly every 2–3 weeks. The repo was last pushed 2026-12-04; it has about 9.4k stars and 83 open issues [39][40]. | `reqwest` 0.13.5 (2026-09-08) [30] |
| Licence | **MIT** (the `rig` facade and `rig-core`) [39][41]. `rig-rmcp` uses `rmcp` 3.12.1, which is Apache-2.0 [30]. | `reqwest`: MIT OR Apache-2.0. `schemars` 1.2.3: MIT. `jsonschema` 0.64.1: MIT. [30] |
| Providers | More than 20 behind one interface [41]. Built-in modules include anthropic, azure, cohere, deepseek, gemini, groq, huggingface, minimax, mistral, moonshot, ollama, openai, openrouter, perplexity, together, xai, zai and llamacpp. Bedrock, Vertex AI and Candle (local) ship as companion crates [42]. | Whatever we write. Most vendors offer OpenAI-compatible endpoints, so one adapter can cover many. |
| Multi-provider routing | `Catalog::builtin().connect("vendor/model")` builds a model at runtime from a string reference. `ProviderConfig` can be serialized. The catalog carries `ModelFacts` with context window, modalities and **prices** (`cost.input`, `cost.output`, `cache_read`, and so on) [43][44]. | Hand-rolled. |
| Structured output | `structured_output` module. A synthetic `final_result` output tool or a prompted JSON-schema mode is used. Since 0.47.0 (breaking change), an answer that fails the schema causes a reprompt until the retry budget runs out, then an error [44][45]. | `schemars` builds the schema, the request uses the provider's native JSON-schema mode, and `jsonschema` validates. We write the retry loop. |
| Tool calling | Agents with tools and `on_invalid_tool_call` handling. `ToolChoice` is supported [41][45]. | Hand-rolled per provider dialect. |
| Streaming | Yes: streaming agents and a websocket transport (`rig-tungstenite`) [41]. | SSE parsing, for example with `reqwest-eventsource` 0.6.0 (unmaintained since 2024-03) [30]. |
| MCP | `rig-rmcp` (MCP protocol 2025-11-25 via rmcp 3.9+) [45]. | Use `rmcp` directly. |
| Other | OpenTelemetry GenAI conventions. Image, audio and transcription model traits. Builds for browser WASM. MSRV is **1.97.1** [41][46]. | |
| Lock-in and risk | Pre-1.0: "releases break APIs" [41]. About 290 `[breaking]` CHANGELOG entries since 0.37 [45]. Much recent work goes into the `rig` coding-agent CLI and its Bevy plugins rather than the library. Release cadence is fast. | We own every provider quirk: tool-call formats, reasoning blocks, caching headers. |

**Recommendation.** Wrap `rig-core` in a `studio-agent::LlmClient` trait that exposes only `complete_structured<T: JsonSchema>()`, `complete_with_tools()` and `stream()`. Pin an exact version (`rig-core = "=0.47.2"`) and upgrade deliberately. Use rig's catalog prices as the LLM-side input to scoring. Do **not** use rig for media providers: its image and audio traits do not model the async job queues in §2.

Alternatives such as `genai` (0.8.0-alpha, MIT OR Apache-2.0) and `async-openai` (0.43.0, MIT) exist but were not evaluated in depth [30].

---

## 4. Wasm plugin sandboxing: Wasmtime

### 4.1 Versions and cadence

- **Current release:** `wasmtime` and `wasmtime-wasi` **51.0.0** (2026-11-20), licensed **Apache-2.0 WITH LLVM-exception** [30].
- **Cadence:** a new major on the 20th of every month [47][48]. Every release whose number is a multiple of 12 is an **LTS supported for 24 months**; other releases are supported for 2 months. Security fixes are always backported [47].
- **Supported lines on this date:** 36 LTS (patch 36.0.23) and **48 LTS** (released 2026-08-20, so supported until about 2028-08). The next LTS is 60, due about 2027-08 [47][48].
- **Precompiled code:** `.cwasm` files are tied to the exact Wasmtime patch version and must be recompiled after an upgrade [47]. We should cache compiled plugins keyed by engine version.

### 4.2 Component Model (WIT) vs raw core-module host functions

| | Component Model + WIT | Core module + `Linker::func_wrap` |
|---|---|---|
| Interface | Typed WIT: records, variants, `list<T>`, `string`, `resource`, and in WASI 0.3 also `stream<T>`, `future<T>` and `async func` [49][50]. Host bindings come from `wasmtime::component::bindgen!`, which supports `with` resource mapping, per-function `async`/`trappable`/`store`, and `ownership: Owning|Borrowing` [51]. Guests use `wit-bindgen` 0.64.0 (Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT) [30]. | Only i32/i64/f32/f64 values. We would design our own (pointer, length) ABI and memory-ownership rules for each language. |
| Stability tier | Component model, WASI 0.2 (io, filesystem, sockets, http) and `component-model-async` are all **Tier 1** [52]. | Tier 1. |
| Isolation | Shared-nothing: each component has its own linear memory, and parameters are copied between memories [53]. | Same memory isolation, but the host reads guest memory directly. |
| Call overhead | Higher per call. There are no official Bytecode Alliance benchmarks. A 2026-11 Wasmtime issue measured the **dynamic `Val` API at 100–200x slower** than `TypedFunc` for large `list<u8>`. The maintainer's reply was to use typed APIs or component composition, because `Val` "is not an efficient representation" [54]. | Lowest. The host can borrow guest memory as a slice with no copy. |
| Languages | Any language with a component toolchain (`wit-bindgen`, `wasm-tools` 1.264.0) [30]. | Any language that compiles to Wasm, but each needs our custom ABI shim. |

**Decision input:** the Component Model is the better fit for a third-party, multi-language plugin ABI. Raw core modules only win on per-call overhead, and host-owned resources (§4.4) cancel most of that advantage for large data.

### 4.3 Capability sandboxing knobs (wasmtime 51)

- **WASI capabilities (`WasiCtxBuilder`) [55]:**
  - A fresh context has no preopened directories, no environment variables and no arguments. Stdin is closed and stdout/stderr are discarded.
  - Filesystem access is opt-in per directory with `preopened_dir(host, guest, perms)`.
  - Network is opt-in through `allow_tcp`, `allow_udp` and `allow_ip_name_lookup`. TCP, UDP and name lookup are all **off by default**. `socket_addr_check` takes a per-address callback, and `inherit_network` opens everything.
  - Clocks and the RNG can be replaced, for example to make runs deterministic.
  - We can also **leave WASI imports out of the linker altogether**, so a plugin can only reach our own `studio:*` interfaces.
- **Memory:** `StoreLimitsBuilder::memory_size` caps each linear memory, with defaults of 10k instances, tables and memories. `trap_on_grow_failure` turns a failed grow into a trap [56]. A custom `ResourceLimiter` or `ResourceLimiterAsync` can make policy decisions. It does not count Wasmtime's own or the embedder's allocations [57].
- **CPU:**
  - `Config::epoch_interruption` is designed for malicious guests and is cheaper. The docs say "epoch-based interruption results in faster execution", up to 2–3x vs fuel.
  - `Config::consume_fuel` gives exact, deterministic limits, but "fuel instrumentation is somewhat expensive" [58].
  - Deterministic execution needs fuel, NaN canonicalisation and deterministic relaxed-SIMD [59].
- **Stack:** `max_wasm_stack` defaults to 512 KiB [58].
- **Many instances:** `InstanceAllocationStrategy::Pooling`. `memory_reservation` defaults to 4 GiB of virtual address space and `memory_guard_size` to 32 MiB on 64-bit [58].

### 4.4 Passing images and tensors: the cost of each option

| Option | Copies | Status |
|---|---|---|
| `list<u8>` parameter or result | **One copy for each boundary crossing.** Lifting and lowering is specified as a fused copy from the source memory into the destination memory through the guest's `realloc` [53][60]. Host → guest → host means 2 full-frame copies. | Stable. |
| `WasmList<u8>::as_le_slice` (host reading a list returned by a guest) | Can skip the copy into the host: it gives the host a slice straight into guest memory [61]. | Stable. Only on the `TypedFunc` path. |
| **Host-owned `resource` handles** (for example `resource image { width: func() -> u32; read-rows: func(y: u32, n: u32) -> list<u8>; ... }`) | Pixels stay in host or GPU memory, and only an index crosses the boundary. Plugins copy in only the tiles they need. Resources are mapped to host Rust types through `bindgen!` `with` and `ResourceTable` [51]. | Stable. **Recommended.** It also fits the spec's "zero-copy tensor bus", since GPU buffers never enter guest memory. |
| `stream<u8>` (WASI 0.3) | Copies in chunks between the reader's and writer's buffers. The spec says explicit buffer types "may be added" later [62]. | Component-model async is Tier 1 [52]. However, `wasmtime-wasi`'s `p3` module says "experimental, unstable and incomplete" [63]. |
| Shared memory or caller-supplied buffers | Zero-copy. | **Not available.** The explainer says `realloc` "will likely be replaced" by caller-supplied buffers and lazy copying in a future ABI iteration [64]. Shared-everything threading built-ins (🧵②) are gated and "not enabled by default, may have breaking changes" [49]. Core wasm threads are only Tier 2 in Wasmtime [52]. |

**Implication:** design the WIT surface around **host-owned media resources plus small descriptors**. Plugins that do pixel-level compute accept one bounded copy of a region and return the result through the same resource API. Re-check caller-supplied buffers when the component model reaches 1.0.

### 4.5 WASI 0.2 vs 0.3 and plugin ABI stability

- **WASI 0.3.0 was ratified on 2026-06-11.** wasi.dev lists 0.3 as "Stable, current" and 0.2 as "superseded by 0.3". 0.3.1 added `map<K,V>` on 2026-08-06 [50][65].
- The Bytecode Alliance said Wasmtime 46 would ship WASI 0.3 and component-model async enabled by default [50]. **However**, the `wasmtime-wasi` 51 docs still call p3 "experimental, unstable and incomplete" [63]. The two sources conflict; prototype before relying on p3.
- WASI 1.0 has no date; it "would follow full standardization" [65].
- **Recommendation:**
  - Define `studio:plugin@0.1.0` WIT worlds that import only our interfaces plus, optionally, a small allow-listed WASI 0.2 subset (clocks, random, logging).
  - Keep the plugin ABI version separate from the Wasmtime version: Wasmtime's monthly majors change the *host Rust API*, not the component binary format.
  - Plan a `@0.2.0` world when p3 async in `wasmtime-wasi` leaves experimental status.

---

## 5. Licences

| Component | Licence | Compatible with an MIT OR Apache-2.0 project? |
|---|---|---|
| `wasmtime`, `wasmtime-wasi`, `wasmtime-wasi-http` 51 | Apache-2.0 WITH LLVM-exception [30] | Yes, as a dependency. Apache's NOTICE requirements apply to binaries we distribute. |
| `wit-bindgen`, `wasm-tools` | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT [30] | Yes. |
| `rig-core` / `rig` 0.47.2 | MIT [39] | Yes. `rig-rmcp` → `rmcp`: Apache-2.0 [30]. |
| `reqwest`, `hmac` | MIT OR Apache-2.0 [30] | Yes. |
| `schemars`, `jsonschema` | MIT [30] | Yes. |
| `ed25519-dalek` 3.0.0 | BSD-3-Clause [30] | Yes (permissive). |
| `elevenlabs-rust-sdk`, community `replicate`, `runpod`, `runpod-sdk`, `tripo3d` crates | MIT [30] | Yes. `fal` (community): MIT OR Apache-2.0. |
| Wan 2.2 weights | Apache-2.0 [35] | Yes, if self-hosted. |
| HunyuanVideo-1.5, FLUX.2-dev, FLUX.2-klein-9B, FLUX.3-klein weights | Tencent community / FLUX non-commercial / FLUX Kommunity [35] | **Not open source.** Do not bundle them or make them a default. Self-hosting needs a separate review of each licence. |

**Output-rights points from provider documents.** Only the clearly stated points are listed.

- **ElevenLabs:**
  - The Terms say that, as between the user and ElevenLabs, the user retains rights in their Output.
  - Free plans are **non-commercial only, with attribution required**.
  - Paid plans include a commercial licence, except for Beta services [66].
- **Meshy:**
  - Help-centre and pricing pages say free-plan outputs are **CC BY 4.0** and must be credited "Model created with Meshy – CC BY 4.0 License".
  - Paid plans grant ownership, as long as the assets are not published to the Meshy community [67]. The Terms of Use text itself was not read.
- **Tripo:** its pricing page, Terms and help pages **conflict** on free-plan rights [68]. Treat these as unverified and use paid API keys only.
- **fal and Replicate:** rights depend on each model's licence. fal exposes `license_type` per endpoint [34]. Their general ToS text was **not reviewed**.

Practical rule for the studio: users bring their own API keys, and the UI shows the provider and model licence on each generated asset.

---

## 6. Open risks and questions for the decision tickets

**Decide hybrid cloud provider abstraction, scored model routing, and remote worker offload**

1. **Webhook delivery in a desktop app.** Do we run a relay service, which brings hosting cost and trust questions, or go poll/SSE-only on desktop? Recommendation: poll/SSE first, and add the relay later for server mode.
2. **Quality scores do not exist in any API.** Who owns the eval harness and the versioned score matrix? How often is it re-run as fal retires models? `fal-ai/wan/v2.2-a14b/*` retires on 2027-01-04 [34].
3. **One aggregator vs direct adapters.** fal hosts Tripo, Meshy, ElevenLabs, Wan and FLUX [34]. Price parity, feature parity (for example Tripo's convert-to-USDZ, Meshy's PBR maps) and webhook semantics through fal are **unverified**.
4. **Static rate limits.** Only Tripo returns rate headers [27]. Per-plan concurrency (fal 2→40 [3], Meshy 10–100 [28], ElevenLabs 2–30 [22]) must be configured by the user or discovered from 429s.
5. **Storage of outputs.** Short retention (1 h, 30 min, 3 days) means `studio-core` must have a local or S3 asset store from day one.
6. **Spec text corrections.** Replace "gRPC/REST" with REST/HTTPS. Update WAN 2.1 → Wan 2.2, HunyuanVideo → 1.5, Flux → FLUX.2/FLUX.3, and add the licence caveats.

**Decide studio-wasm plugin ABI, WIT surface, and capability sandboxing**

1. **Large media.** The proposed approach is host-owned `resource` handles with region reads and writes. We need a benchmark on our own frame sizes (for example 4K RGBA ≈ 33 MB) before committing. There are no official Bytecode Alliance numbers; the only data point is a 2026-11 issue [54].
2. **WASI 0.3 adoption timing.** Docs disagree between "enabled by default in 46" and "p3 experimental in wasmtime-wasi 51" [50][63]. Should v1 plugins be synchronous WASI 0.2 only?
3. **Wasmtime upgrade policy.** Pin to LTS 48 (supported until about 2028-08) and jump to LTS 60, or follow monthly releases? Either way, cached `.cwasm` must be invalidated whenever the engine changes [47].
4. **Epoch vs fuel.** Epoch gives wall-clock deadlines at lower overhead; fuel gives reproducible renders. Do we need bit-exact determinism across machines [58][59]?
5. **GPU access from plugins.** "Shaders" are in the spec, but WASI has no GPU interface at Tier 1 or 2. `wasi-nn` is Tier 3 [52]. The likely route is host-side shader compilation through a WIT interface, which is an open design question.

---

## Sources

1. fal Queue API: https://fal.ai/docs/model-apis/model-endpoints/queue
2. fal Webhooks (payload, Ed25519/JWKS, retries): https://fal.ai/docs/model-apis/model-endpoints/webhooks
3. fal Model APIs FAQ (concurrency 2→40, media retention ≥7 days): https://fal.ai/docs/model-apis/faq
4. fal Platform API, model pricing: https://fal.ai/docs/platform-apis/v1/models/pricing.md and https://fal.ai/docs/model-apis/pricing (estimate: https://fal.ai/docs/platform-apis/v1/models/pricing/estimate ; usage: https://fal.ai/docs/platform-apis/v1/models/usage.md)
5. fal common parameters (`X-Fal-Billable-Units` response header): https://fal.ai/docs/documentation/model-apis/common-parameters ; billing events: https://fal.ai/docs/platform-apis/v1/models/billing-events
6. Replicate HTTP API reference: https://replicate.com/docs/reference/http
7. Replicate set up webhooks: https://replicate.com/docs/topics/webhooks/setup-webhook ; overview: https://replicate.com/docs/topics/webhooks ; lifecycle: https://replicate.com/docs/topics/predictions/lifecycle
8. Replicate verify webhooks: https://replicate.com/docs/topics/webhooks/verify-webhook
9. Replicate data retention: https://replicate.com/docs/topics/predictions/data-retention
10. RunPod endpoint operations (retention, webhooks, rate limits, policy): https://docs.runpod.io/serverless/endpoints/operations ; https://docs.runpod.io/serverless/endpoints/send-requests
11. RunPod operation reference (payload limits, `delayTime`/`executionTime`): https://docs.runpod.io/serverless/endpoints/operation-reference
12. RunPod "Migrate from Replicate" (webhook has no signature; workaround): https://docs.runpod.io/migrate/replicate
13. Tripo text-to-model (H series): https://developers.tripo3d.com/en/docs/generation-text-to-model/standard
14. Tripo webhooks: https://developers.tripo3d.com/en/docs/webhooks.md
15. Tripo model format conversion: https://developers.tripo3d.com/en/docs/models-convert.md
16. Replicate pricing: https://replicate.com/pricing
17. Meshy Text to 3D API: https://docs.meshy.ai/en/api/text-to-3d
18. Meshy webhooks: https://docs.meshy.ai/en/api/webhooks
19. RunPod Serverless pricing: https://docs.runpod.io/serverless/pricing ; GPU rates: https://www.runpod.io/pricing
20. Meshy API pricing (credits): https://docs.meshy.ai/en/api/pricing
21. ElevenLabs TTS convert: https://elevenlabs.io/docs/api-reference/text-to-speech/convert ; streaming: https://elevenlabs.io/docs/api-reference/streaming.md ; WebSocket AsyncAPI: https://elevenlabs.io/docs/asyncapi.yaml
22. ElevenLabs models and concurrency: https://elevenlabs.io/docs/overview/models.md
23. ElevenLabs webhooks: https://elevenlabs.io/docs/eleven-api/resources/webhooks ; async STT: https://elevenlabs.io/docs/eleven-api/guides/how-to/speech-to-text/batch/webhooks
24. ElevenLabs API introduction (`character-cost`, `request-id` headers): https://elevenlabs.io/docs/api-reference/introduction.md
25. RunPod Public Endpoints: https://docs.runpod.io/public-endpoints/overview ; Wan pages e.g. https://docs.runpod.io/public-endpoints/models/wan-2-6-t2v , https://docs.runpod.io/public-endpoints/models/wan-2-2-i2v
26. Replicate rate limits: https://replicate.com/docs/topics/predictions/rate-limits
27. Tripo rate limits and concurrency: https://developers.tripo3d.com/en/docs/rate-limits.md
28. Meshy rate limits: https://docs.meshy.ai/en/api/rate-limits
29. fal client setup (official languages): https://fal.ai/docs/clients ; index: https://fal.ai/docs/llms.txt
30. crates.io API, queried 2026-12-04: https://crates.io/api/v1/crates/{rig-core, wasmtime, wasmtime-wasi, wasmtime-wasi-http, wit-bindgen, wasm-tools, reqwest, reqwest-eventsource, schemars, jsonschema, rmcp, hmac, ed25519-dalek, genai, async-openai, fal, replicate, runpod, runpod-sdk, tripo3d, meshy, elevenlabs-rust-sdk}
31. Replicate client libraries: https://replicate.com/docs/reference/client-libraries ; OpenAPI: https://replicate.com/docs/reference/openapi
32. RunPod SDKs: https://docs.runpod.io/sdks/overview
33. ElevenLabs libraries (official Rust SDK): https://elevenlabs.io/docs/eleven-api/resources/libraries.md ; https://crates.io/crates/elevenlabs-rust-sdk
34. fal public model registry API, queried 2026-12-04 (`status`, `license_type`, `retires_at`, `replacement`): https://api.fal.ai/v1/models?q=wan , `?q=flux-3`, `?q=tripo`, `?q=meshy`, `?q=elevenlabs`, `?q=hunyuan-video`, `?endpoint_id=fal-ai/wan/v2.2-a14b/text-to-video`
35. Hugging Face model API: https://huggingface.co/api/models?author=Wan-AI , https://huggingface.co/api/models/Wan-AI/Wan2.2-T2V-A14B , https://huggingface.co/api/models/tencent/HunyuanVideo-1.5 , https://huggingface.co/api/models?author=black-forest-labs , https://huggingface.co/api/models/black-forest-labs/FLUX.2-dev , https://huggingface.co/api/models/black-forest-labs/FLUX.2-klein-4B , https://huggingface.co/api/models/black-forest-labs/flux-3-image-klein
36. Wan-Video GitHub org repos: https://github.com/Wan-Video (via `gh api orgs/Wan-Video/repos`)
37. Replicate model pages: https://replicate.com/tencent/hunyuan-video , https://replicate.com/collections/text-to-video
38. ElevenLabs API pricing: https://elevenlabs.io/pricing/api
39. rig-core on crates.io: https://crates.io/crates/rig-core ; docs.rs: https://docs.rs/rig-core/0.47.2
40. rig GitHub repo and releases: https://github.com/0xPlaygrounds/rig , https://github.com/0xPlaygrounds/rig/releases
41. rig README: https://github.com/0xPlaygrounds/rig/blob/main/README.md
42. rig-core providers directory: https://github.com/0xPlaygrounds/rig/tree/main/crates/rig-core/src/providers ; crates: https://github.com/0xPlaygrounds/rig/tree/main/crates
43. rig-core provider registry: https://github.com/0xPlaygrounds/rig/blob/main/crates/rig-core/src/providers/registry.rs
44. rig-core catalog and structured output: https://github.com/0xPlaygrounds/rig/tree/main/crates/rig-core/src/catalog , https://github.com/0xPlaygrounds/rig/blob/main/crates/rig-core/src/structured_output.rs
45. rig CHANGELOG: https://github.com/0xPlaygrounds/rig/blob/main/CHANGELOG.md
46. rig workspace Cargo.toml (`rust-version = "1.97.1"`): https://github.com/0xPlaygrounds/rig/blob/main/Cargo.toml
47. Wasmtime release process and LTS: https://docs.wasmtime.dev/stability-release.html
48. Wasmtime releases: https://github.com/bytecodealliance/wasmtime/releases ; https://crates.io/crates/wasmtime/versions
49. Component Model Text.md (shipped vs gated features): https://github.com/WebAssembly/component-model/blob/main/design/mvp/Text.md
50. Bytecode Alliance, "WASI 0.3": https://bytecodealliance.org/articles/WASI-0.3
51. wasmtime `bindgen!` macro: https://docs.rs/wasmtime/51.0.0/wasmtime/component/macro.bindgen.html
52. Wasmtime stability tiers: https://docs.wasmtime.dev/stability-tiers.html
53. Component Model Explainer (direct memory-to-memory copy): https://github.com/WebAssembly/component-model/blob/main/design/mvp/Explainer.md
54. wasmtime issue #15105, `list<u8>` via `Val` 100–200x slower (closed, maintainer reply): https://github.com/bytecodealliance/wasmtime/issues/15105
55. `wasmtime_wasi::WasiCtxBuilder`: https://docs.rs/wasmtime-wasi/51.0.0/wasmtime_wasi/struct.WasiCtxBuilder.html
56. `wasmtime::StoreLimitsBuilder`: https://docs.rs/wasmtime/51.0.0/wasmtime/struct.StoreLimitsBuilder.html
57. `wasmtime::ResourceLimiter`: https://docs.rs/wasmtime/51.0.0/wasmtime/trait.ResourceLimiter.html
58. `wasmtime::Config`: https://docs.rs/wasmtime/51.0.0/wasmtime/struct.Config.html
59. Wasmtime deterministic execution: https://docs.wasmtime.dev/examples-deterministic-wasm-execution.html
60. Canonical ABI (fused single copy; `realloc`): https://github.com/WebAssembly/component-model/blob/main/design/mvp/CanonicalABI.md
61. `wasmtime::component::WasmList`: https://docs.rs/wasmtime/51.0.0/wasmtime/component/struct.WasmList.html
62. Canonical ABI "Buffer State" (buffers only implicit in streams and futures today): https://github.com/WebAssembly/component-model/blob/main/design/mvp/CanonicalABI.md#buffer-state
63. `wasmtime_wasi` crate docs (p3 "experimental, unstable and incomplete"): https://docs.rs/wasmtime-wasi/51.0.0/wasmtime_wasi/index.html
64. Component Model Explainer, caller-supplied buffers and lazy copying: https://github.com/WebAssembly/component-model/blob/main/design/mvp/Explainer.md
65. WASI releases: https://wasi.dev/releases
66. ElevenLabs Terms: https://elevenlabs.io/terms-of-use ; help: https://help.elevenlabs.io/hc/en-us/articles/13313564601361-Can-I-publish-the-content-I-generate-on-the-platform
67. Meshy commercial use: https://help.meshy.ai/en/articles/16102098-can-i-use-meshy-assets-commercially ; https://www.meshy.ai/pricing
68. Tripo terms and help: https://www.tripo3d.ai/terms ; https://www.tripo3d.ai/help/privacy-policy/can-i-use-models-commercially
