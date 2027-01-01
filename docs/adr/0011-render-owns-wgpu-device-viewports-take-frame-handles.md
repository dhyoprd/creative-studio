# studio-render owns the wgpu device, and viewports receive frames by handle

eframe normally creates its own `wgpu` device. We have `studio-render` create the device and `studio-app` pass it to eframe with `WgpuSetup::Existing`, because that is the only way to enable the Vulkan external-memory extensions the post-v1 `interop-cuda` path (ADR-0009) needs. It also keeps device ownership with the crate that renders. Viewports never receive pixels in command/event payloads. Engine events carry an opaque frame-stream handle instead. In process, `studio-ui` resolves the handle through a `studio-render` texture registry to a ring of GPU textures, with no copy. Over the WebSocket API (ADR-0008), the same handle resolves to encoded CPU frames. The UI code path is therefore the same for desktop and headless clients, which keeps the promise of ADR-0002 without giving up the shared device.

## Considered Options

- **eframe owns the device**: rejected because it rules out CUDA↔Vulkan interop without a rework.
- **Pixels in events, even in process**: rejected because it adds an upload per frame and wastes the shared device.
- **studio-ui reads render textures outside the event API**: rejected because it bypasses the shared command/event contract.

## Consequences

- `studio-render` renders internally in linear `Rgba16Float` and tonemaps into `Rgba8Unorm` display textures, which egui's native-texture path expects. v1 is SDR only. HDR/EDR display would need a separate native surface and is deferred.
- Each viewport has a ring of three display textures, rendered on `studio-render`'s own submit and signalled with `request_repaint`. `studio-ui` registers each ring texture with egui once and swaps `TextureId`s, never rebinding per frame.
- The Set Viewport is the exception. What it shows is no frame of anything: it is drawn from the project's own data, for one client, whenever that client moves its view. So `studio-ui` asks `studio-render` to draw it, and a remote client draws its own from the same `Snapshot`. It has one texture and not three, as it is drawn on the same queue just before egui reads it. The same goes for the small pictures that 3D Assets are told apart by: the same renderer draws each once, into a texture that is kept.
- Latents are visualised by a `studio-render` compute pass that writes RGBA (false-colour or approximate decode). They never become Frames.
- Timeline playback is a real-time session, not a Run. `studio-media` decodes Frames onto the Tensor Bus and `studio-render`'s compositor consumes them, wired together in `studio-app`. Playback never produces Takes or Assets.
