# studio-vfx's learned operations are Capabilities, its deterministic ones are Cheap Nodes, and style transfer is not a Model

The architecture spec gives `studio-vfx` its own raster-to-vector engine, neural upscalers, RIFE/FLAVR interpolation and neural style transfer. Under ADR-0022 only learned Models go through Providers, so `studio-vfx` loads no weights. Upscaling, frame interpolation and learned vectorization are Capabilities with typed requests in core (ADR-0019), run by the generic `JobNode`. Their local Endpoints live in `studio-ml`'s local Provider and their cloud Endpoints on fal, so they get Routing, the ledger and same-Model fallback (ADR-0004). `studio-vfx` itself holds two native Cheap Nodes, Grade and Trace, plus the requests its Job Nodes build. Style transfer is split. A **look** is a Grade Node with a LUT. A **restyle** is a Recipe (ADR-0021) that regenerates through the existing generation Capabilities with Control Maps taken from the source. Feed-forward style transfer is dated and flickers on video, so no style-transfer Model ships.

## Decisions

- **Grade** is a native `studio-vfx` executor. It is lifted per Frame with `map_frames` (ADR-0018) and its cost class is Cheap. It parses the `.cube` file and runs its WGSL on `studio-render`'s device through a compute API that accepts a 3D LUT texture. The fixed order is: exposure and white balance in linear, then Rec.709 display encode, then ASC CDL (slope, offset, power) and saturation, then the LUT with a strength mix, then back to linear `Rgba16Float`. LUTs are imported Assets, so Shots share a look by referencing one LUT Asset, and the LUT's hash enters the cache key.
- **Grading happens only inside a Shot.** The Timeline does no processing in v1 (ADR-0015), so there is no Clip or Timeline grade. For the same reason Export only resamples, and 4K delivery means upscaling inside each Shot.
- **Trace** turns a still (an Image, or one Frame of a Video at a chosen time) into a **Vector Image** Asset using vtracer (MIT/Apache-2.0, pure Rust, CPU). It is Cheap. Video is never vectorized per Frame, because it flickers and an SVG sequence is not a deliverable.
- **Vectorize** is the Job Node for a `VectorizeImage` Capability. Its v1 Endpoint is `fal-ai/recraft/vectorize`, it has no local Endpoint, and it is Expensive. `fal-ai/image2svg` is vtracer hosted on fal, so it is not an Endpoint: deterministic work stays out of Routing.
- **SVG is decoded only by `studio-media`** (ADR-0015). Vector Images are ingested byte-exact and rasterized with resvg/usvg with resource loading off. Nothing is fetched from disk or the network, and no script runs. An external `href` renders as missing, and nothing is rejected at ingest.

## Considered Options

- **Local ONNX Models inside `studio-vfx`**: rejected. They would bypass Routing, cost tracking and same-Model fallback, and they would break ADR-0022's rule.
- **Widening the Shader Node layout (ADR-0017) with a LUT binding, so that Grade becomes a first-party Shader Node**: rejected for v1. It widens the Plugin surface for a single built-in Node.
- **A Clip-level grade in the compositor**: deferred. It would put processing on the Timeline, which ADR-0015 keeps out of v1.
- **A restyle Capability in v1** (`fal-ai/wan-vace-14b`, Kling video edit, FLUX Kontext): deferred to fog. The existing generation Capabilities with Control Maps already cover a first restyle Recipe.
- **One Vectorize Node with a vtracer-or-Recraft switch**: rejected. It would mix a Cheap executor and a Job inside one Node.

## Consequences

- Log-input LUTs, OCIO/ACES and HDR grading come after v1.
- An offline project can Trace but cannot compile Vectorize.
