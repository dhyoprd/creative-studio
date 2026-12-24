# v1 local Models are analysis Models plus one image Model; video generation is cloud only, and Character Lock works by reference

The architecture spec gives `studio-ml` local DiTs (Wan, HunyuanVideo, Flux), ControlNet adapters and Soul-ID face adapters. In v1 its local Provider runs much less. It has no video DiT or VAE: candle has no Wan or HunyuanVideo, and a Wan 2.2 port is a project of its own that would put video on the critical path. There is one local image Model, Z-Image-Turbo (Apache-2.0, already in candle on CUDA and Metal). It is prompt-only, and fal serves the same Model, so same-Model fallback (ADR-0004) works between local and cloud. The rest are small permissively licensed analysis Models: Depth Anything V2-Small for depth (run per Frame), DWPose (ONNX) for pose, and YuNet + SFace (ONNX) for face detection and identity embedding. Character Lock passes the Character's reference images to cloud Endpoints that accept references. The local identity embedding only picks reference crops and scores how far a Take's identity drifts; it never conditions generation. Every permissively licensed face embedder we found is non-commercial (InsightFace, AdaFace, EdgeFace), and local identity adapters (PuLID, InstantID) depend on them.

## Considered Options

- **Port Wan 2.2 (TI2V-5B or A14B) to candle for v1**: rejected for v1 and kept as post-v1 fog. A14B needs 24 GB or more even quantized.
- **FLUX.1-schnell or FLUX.2-klein-4B as the image Model**: rejected. schnell is 12B with T5-XXL, and klein-4B is not in candle yet.
- **A local identity adapter on the image Model**: rejected. It needs a non-commercial face embedder and would only reach stills.
- **OpenPose or YOLO-pose**: rejected. OpenPose's weights are non-commercial and YOLO-pose's are AGPL-3.0.

## Consequences

- Because a Remote Worker is a headless studio-app (ADR-0005), v1 Remote Workers serve only this catalog. They help laptops and machines with AMD or Intel GPUs, not self-hosted video.
- Platform tiers are candle Metal with ort CoreML/CPU, candle CUDA with ort CUDA, and a CPU fallback that admits only lightweight analysis Models. DirectML, ROCm and Vulkan ML come after v1.
- Generation requests carry optional Control Maps (kind plus strength) and Character references as typed fields (ADR-0019). Each Endpoint declares which control kinds and how many references it accepts, and Routing hard-filters on them. The local Z-Image Endpoint declares neither, so an offline project cannot compile controlled or referenced generation.
- Canny and other deterministic preprocessors are plain Cheap Nodes, not Capabilities. Only learned Models go through Providers. fal's hosted depth and pose preprocessors are further Endpoints of the same Capabilities.
- No v1 port carries a Latent. Denoising and VAE decoding happen inside one Job, and live preview sends decoded preview Frames through `PreviewSink`.
- A local Job covers a Node's whole input, read through `MediaReader` and written through `MediaWriter`. `studio-ml` keeps one GPU queue per device and keeps Models resident in an LRU under a VRAM budget.
- Segmentation and matting (SAM 2.1, BiRefNet) are left to `studio-editing`. Temporally stable video depth and learned line maps come after v1 or route to fal.

## Z-Image-Turbo's bf16 build, 2026-12-24

- **It needs a large GPU.** The publisher's files are 32.8 GB, of which 20.5 GB are left in bf16. The text encoder, the transformer and the decoder take turns on the device if they must, so the most that is needed at once is a part and what it computes with: 14.9 GiB on Metal and 16.4 GiB on CUDA, for the largest picture. macOS lets the GPU of a Mac with 16 GB use 11.8 GiB, so this build is ruled out there. The figure for Metal comes from measurements with random numbers in a network of the real sizes, and that for CUDA is reckoned from candle's code. The real weights have to confirm both (#138).
- **Its pictures are at most 720p.** candle's convolution on Metal needs 4 GiB in one piece for a picture of 1280 × 720, and rounds up to powers of two, so the next size needs 8. Decoding in tiles would raise this.
- **It is put together from candle's blocks.** candle has the whole Model, but tells the transformer another time than the publisher does, and the difference is large. Our tests compare each part with the publisher's own pipeline on random weights (`crates/studio-ml/reference`).
- **A busy device is a phase.** Jobs wait for it in the order they came, for as long as it takes. An engine can be told to use the CPU only (`--cpu-only`), which rules out what needs more.
- **CUDA is a cargo feature**, `cuda`, off by default. It needs NVIDIA's compiler to build, and the driver to start.

## DWPose's files, 2026-12-24

- **Both are official ONNX files**, so we convert nothing. The code's own repository points to them at `yzd-v/DWPose` on Hugging Face. The person detector there is, byte for byte, the `yolox_l.onnx` of YOLOX's release 0.1.1rc0.
- **Their licence is Apache-2.0**, by the model card and by both repositories. The pose Model learnt from COCO-WholeBody and UBody. [COCO-WholeBody's README](https://github.com/jin-s13/COCO-WholeBody#terms-of-use) says that the dataset is only for research and non-commercial use, and UBody's repository gives no terms for that dataset. What this means for a Model that learnt from them is open. The manifest gives the publisher's licence, and `dwpose_l` in `crates/studio-ml/src/local/catalog.rs` has the rights in one line.
- **A Frame without people has no pose.** DWPose's code takes the whole Frame for a person then.
