# Interpolation conforms frame rate inside Shots, upscaling stops at 2160p, and the local catalog gains Real-ESRGAN x4plus and RIFE

Cloud video Models do not agree on frame rate. Wan runs at 16 fps while Veo and Seedance run at 24. Retiming never happens on the Timeline (ADR-0015). So frame interpolation is a `FrameInterpolation` Capability whose Job Node outputs a new Video inside a Shot, with the request `{media, target_rate, speed}`. Speed 1 conforms the rate and keeps the duration. A speed below 1 gives slow motion and lengthens the Take. Local RIFE computes exactly the timesteps it needs. The fal interpolation Endpoints can only multiply frames, so their adapter picks the smallest multiplier that lands on a whole multiple of the target and keeps every k-th frame (16 → 24 fps is 3× to 48 fps, keeping every second frame). Each Endpoint declares its maximum multiplier, and Routing hard-filters out Endpoints that cannot reach the target.

Upscaling is two Capabilities, because image and video requests and Endpoints differ. **ImageUpscale** runs on local RealESRGAN_x4plus, with `fal-ai/esrgan` serving the same weights as the same-Model fallback. **VideoUpscale** defaults to SeedVR2 on fal, which upscales temporally and needs H100-class GPUs, so it is cloud only. Local x4plus run per Frame is the slow offline path, ranked below SeedVR2. Output is capped at 2160p, which is ADR-0015's playback target and SeedVR2's limit. The spec's "8K" is dropped, and so is "Real-Causal-VAE", for which no model exists.

## Decisions

- **The v1 local catalog (ADR-0022) gains two Models.** RealESRGAN_x4plus (BSD-3-Clause) and RIFE v4.25 from Practical-RIFE (MIT for both code and weights). No maintained, licensed ONNX exports exist for either, so we export our own. The weights are SHA-256 pinned and hosted by the project (ADR-0023); RIFE's weights are published only on Google Drive, so we mirror them. They run through ort on the CoreML and CUDA tiers. The CPU fallback tier does not admit them.
- **Interpolation Endpoints.** Local RIFE, with `fal-ai/rife/video` as the same-Model fallback. `fal-ai/film/video` is a second Model that a Node must opt into.
- **Upscale and Interpolate are Expensive Job Nodes and are not lifted per Frame.** As in ADR-0022, a Job covers the Node's whole input. The local upscaler loops over Frames inside the Job, and interpolators read Frame pairs.

## Considered Options

- **FLAVR**: rejected. It runs at about 3 fps at 512², each multiplier is a separate Model, and its weights have no stated licence.
- **More local Real-ESRGAN weights** (realesr-general-x4v3, x4plus_anime_6B, realesr-animevideov3): not in v1. Each would be one more export to pin and host.
- **Cloud-only VideoUpscale**: rejected. Local x4plus is the only way to upscale video offline.
- **Community ESRGAN weights such as 4x-UltraSharp**: excluded, because they are licensed non-commercial (CC BY-NC-SA).
