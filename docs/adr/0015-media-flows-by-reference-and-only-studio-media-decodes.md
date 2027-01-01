# Media crosses the graph by reference, and only studio-media decodes or encodes it

A ten-second 1080p clip decoded to f32 RGB is about 6 GB, far too big to be a whole edge value (ADR-0006). So video and audio cross Execution DAG edges as a media reference: a blob hash plus an optional rational time range. An executor that needs pixels or samples opens a streaming `MediaReader`, which yields Frames or audio chunks on the Tensor Bus in the format the executor asks for. An executor that produces media writes it through a `MediaWriter` into the blob store. Both traits are defined in `studio-core`, implemented by `studio-media` and injected by `studio-app`. Engines such as `studio-ml` can therefore read media without depending on another engine (ADR-0003). `studio-media` is the one place where every media kind is decoded and encoded. Video and audio go through libav (ADR-0013). Stills and image sequences go through the pure-Rust `image` and `exr` crates, but for imported stills that hold real brightness (OpenEXR and Radiance HDR), which libav decodes, to linear light.

## Considered Options

- **Decoded Frame sequences as edge values**: uniform with tensors, but the memory and cache cost is prohibitive for video.
- **References, with executors calling `studio-media` directly**: simpler, but engines could not use it under ADR-0003.

## Consequences

- **Ingest**: imports and Provider outputs are copied byte-exact into the bundle as Assets, hashed while streaming and deduplicated by hash. Linked external media is post-v1. A frame index (per-frame pts, keyframes, variable frame rate) is evictable cache keyed by the blob hash. A numbered image sequence becomes one Asset with a frame rate.
- **Seeking**: jump to the nearest keyframe, then decode forward to the exact frame. A half-resolution MJPEG Proxy is queued in the background when a Clip's decoder keeps missing its deadline, or when a source exceeds the playback target. The target is 3 × 1080p Tracks or 1 × 4K Track in real time on reference hardware. Export always decodes the original.
- **Time**: every time is an exact rational value, never `f64` seconds. The Timeline has an Edit Rate and a sample rate. A Clip from another rate shows the latest source frame at or before the Timeline time. No blending or retiming in v1.
- **Frame format**: the consumer requests it. The compositor gets native NV12 or P010 planes plus colour metadata, and `studio-render` converts them to linear `Rgba16Float` on the GPU. ML consumers get RGB that `studio-media` converts with swscale.
- **Playback** (ADR-0011): the audio device clock is the master. `studio-media` owns `cpal` output and a minimal Track mixer (gain, mute, pan). Late Frames are dropped and early ones held. With no audio, a monotonic system clock drives playback. Audio effects and lip-sync are Nodes inside Shots, never part of playback.
- **Export**: an offline, frame-exact pass through `studio-render`'s compositor at the Edit Rate. `studio-render` converts to NV12 or P010 before readback, and `studio-media` encodes to a path the user picks. Export reports progress and can be cancelled over the command/event API. It is not a Run and its file is not an Asset. A history entry records the settings and the Timeline revision so it can be repeated.
- **Remote frame streams** (ADR-0011): independent JPEG or WebP frames, at a size and quality the client requests, sent as binary WebSocket messages with rational pts. A video-codec stream is post-v1.
