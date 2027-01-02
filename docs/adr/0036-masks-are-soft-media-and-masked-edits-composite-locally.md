# Masks are soft media by reference, and every masked edit composites back over the original locally

Only three video Endpoints that take a mask are not retiring (checked 2026-12-07): fal `ltx-2.3-quality/inpaint` regenerates, while Bria `video/erase/mask` and fal `void-video-inpainting` only remove. All three take a binary mask video at source size and frame count, with opposite polarities. Every cloud Model also re-encodes the whole Frame, so pixels outside the mask drift. So a **Mask** is single-channel soft coverage (0–1), aligned Frame for Frame with the media it covers. It crosses edges by reference like any video (ADR-0015) and is stored losslessly. A still Mask covers every Frame. Each adapter thresholds, resamples and flips polarity to suit its Endpoint. Every masked-edit Node then composites the Job's result over the original through the feathered Mask, locally and on by default. Outside the Mask, the output is the original. Because that composite enforces the Mask, instruction editors with no mask field (Runway Aleph, Kling and Wan 2.7 edit, Luma modify) can also serve `VideoInpaint`. They declare `mask: none` and are scored lower.

## Considered Options

- **Binary Masks**: rejected. Matting produces soft edges, and feathering would have to be re-derived at every composite.
- **Masks as prompts or shapes rasterized on demand**: rejected. Imports, matting and painting produce pixels, not shapes.
- **Trusting the Model outside the Mask**: rejected. The unmasked area would drift on every re-roll.
- **Only Endpoints with a native mask field**: rejected. One generative Endpoint would be the only route.

## Consequences

- **Capabilities** (typed requests, ADR-0019): `VideoInpaint { video, mask, prompt, refs?, seed }`, `VideoErase { video, mask }`, `ImageInpaint { image, mask, prompt, seed }`, `Segment { media, prompts[{frame, points | box, object}] } → Mask`, `Matte { media } → Mask`. The raw Job output stays a cached intermediate, and turning off the composite is a Node param.
- **v1 Mask sources**:
  - Segmentation from point or box prompts on keyframes, propagated through the video.
  - Imported grey video or image sequences.
  - One painted still Mask, held as a blob that its Node's params reference.
- **Mask ops** are CPU Cheap Nodes in `studio-editing` that use `map_frames` (ADR-0018): invert, grow/shrink, feather, union/intersect/subtract, and Masked Composite. Keyframed spline roto, text-prompted segmentation and GPU Shader Node versions come after v1.
- **Models** (catalog rules of ADR-0023):
  - Local `Segment`: EdgeTAM, using Qualcomm AI Hub's Apache-2.0 ONNX split into encoder, memory encoder and video decoder. SAM 2.1's reputable ONNX exports are image-only.
  - Local `Matte`: BiRefNet, MIT, official ONNX, run per Frame.
  - Hosted: fal `sam2/video`, `sam-3/video`, `sam-3-1/video` and `birefnet/v2/video` are further Endpoints of the same Capabilities.
  - Excluded: SAM 3 weights locally (Meta's custom SAM License), RobustVideoMatting (GPL-3.0) and MatAnyone (non-commercial).
- A Mask is not a Control Map. A Control Map steers layout, while a Mask marks where change is allowed.

## Correction, 2027-01-02 (#373 spike)

Qualcomm AI Hub's EdgeTAM ONNX export omits the memory-attention step between the memory encoder and the decoder, so it cannot follow an object through a video on ONNX Runtime alone.

- **Local `Segment` (EdgeTAM — go for stills and video following):** Pin the reviewed Apache-2.0 community video export from `clickup/edgetam-video-onnx` at `f469adda8846e60f50e030c6860667d38464bbc8` (whose `vision_encoder.onnx`, `memory_attention.onnx`, and `memory_encoder.onnx` are byte-identical to `jax-image-tools/edgetam-video-onnx` at `8ca3d3e4169938e65b552cdf14542fde25e8badb`, paired with `mask_decoder_tokens.onnx` exposing all four mask tokens for EdgeTAM's stability fallback and `memory_tensors.bin` carrying the 2,816-byte `maskmem_tpos_enc` and `no_mem_embed` float32 tensors from `yonigozlan/EdgeTAM-hf` at `c266ce53b3fc00f0f495b583f6a116c4e57f53bb`, total 69.4 MB). Tested against PyTorch `facebook/EdgeTAM` forwards, backwards, with a box, and with a second prompt in a later Frame: per-Frame IoU ≥ 0.9907 (mean ≥ 0.9959). On CPU (Intel Core i7-14700F, 12 ORT threads) streaming takes ~700–775 ms/Frame (~40 ms for a cached single-Frame preview) and 1.27 GB peak RSS; no GPU tier is required.
- **Local `Matte` (BiRefNet — go):** Ship two official MIT ONNX builds from `ZhengPeng7/BiRefNet` release `v1`, with `BiRefNet-general-bb_swin_v1_tiny-epoch_232.onnx` (224 MB, ~3.5–5.5 s/Frame CPU) as default and `BiRefNet-matting-epoch_100.onnx` (973 MB, ~8.1–9.6 s/Frame CPU) for soft edges; drop the 973 MB `general` full build. ONNX Runtime CPU sessions must disable `enable_cpu_mem_arena` and `enable_mem_pattern` to keep peak RSS around 6.3–7.1 GB (steady 0.39–1.20 GB) instead of 12.5–13.6 GB; CPU remains a working floor, with GPU acceleration optional.
- All chosen files are ONNX (plus one raw float32 tensor slice from Apache-2.0 safetensors), permissively licensed, pinned by SHA-256, and allowed by [ADR-0023] without project hosting. See #373 for exact file sizes and hashes.
