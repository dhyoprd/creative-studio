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

- **It needs a large GPU.** The publisher's files are 32.8 GB, of which 20.5 GB are left in bf16. The text encoder, the transformer and the decoder take turns on the device if they must, so the most that is needed at once is a part and what it computes with: 15.0 GiB on Metal and 16.4 GiB on CUDA, for the largest picture. macOS lets the GPU of a Mac with 16 GB use 11.8 GiB, so this build is ruled out there. The figure for Metal comes from measurements with random numbers in a network of the real sizes, and that for CUDA is reckoned from candle's code. The real weights have to confirm both (#138).
- **Its pictures are at most 720p.** The first version needed 13 GB to decode one of 1280 × 720 on Metal, because candle copies the input of a convolution nine times and rounds that up to a power of two. Since the quantized builds below, the decoder is ours, and makes its convolutions in strips of rows, which gives the same picture. It now needs 5.3 GB for that size, no longer the most of any part. Larger pictures would fit, but the limit is still to be raised.
- **It is put together from candle's blocks.** candle has the whole Model, but tells the transformer another time than the publisher does, and the difference is large. Our tests compare each part with the publisher's own pipeline on random weights (`crates/studio-ml/reference`).
- **A busy device is a phase.** Jobs wait for it in the order they came, for as long as it takes. An engine can be told to use the CPU only (`--cpu-only`), which rules out what needs more.
- **CUDA is a cargo feature**, `cuda`, off by default. It needs NVIDIA's compiler to build, and the driver to start.

## Z-Image-Turbo's quantized builds, 2026-12-24

- **The largest build that fits is used.** A build in Q8_0 needs 9.9 GiB on Metal and 9.2 GiB on CUDA, and one in Q4_K 7.4 GiB and 6.6 GiB. So a Mac with 16 GB, whose GPU may use 11.8 GiB, gets Q8_0. Every build declares the Model's own rating, that of fal's Endpoint, as nobody has rated the quantized ones. Among the local builds of one Model, neither quality scores nor speed nor what is downloaded already makes Routing choose a smaller one. The user can still pin one.
- **The needs leave room for others.** Those for Metal are what was measured with made up numbers in a network of the real sizes, and 2 GB more for macOS, the app's own Preview and other programs. Those for CUDA are reckoned. An M4 ran steps of each with all 30 blocks. By those a picture of 1280 × 720 takes five to six minutes there. Q8_0 did as much with its real weights on 2026-12-25: 299 s, and 8.83 GB at most without that room (`crates/studio-ml/reference/README.md`). Q4_K and CUDA still have to be confirmed (#138).
- **Quantized products compute in 32 bits.** candle's kernels for them take nothing else, so a step takes 0.2 GB more than in bf16 beside the smaller weights. Decoding is in bf16 in each build.

## DWPose's files, 2026-12-24

- **Both are official ONNX files**, so we convert nothing. The code's own repository points to them at `yzd-v/DWPose` on Hugging Face. The person detector there is, byte for byte, the `yolox_l.onnx` of YOLOX's release 0.1.1rc0.
- **Their licence is Apache-2.0**, by the model card and by both repositories. The pose Model learnt from COCO-WholeBody and UBody. [COCO-WholeBody's README](https://github.com/jin-s13/COCO-WholeBody#terms-of-use) says that the dataset is only for research and non-commercial use, and UBody's repository gives no terms for that dataset. What this means for a Model that learnt from them is open. Checked again on 2026-12-25, the terms were the same, and the project owner decided to follow the publisher's licence for v1. Get legal advice before selling work that relies on poses. The manifest gives the publisher's licence, and `dwpose_l` in `crates/studio-ml/src/local/catalog.rs` has the rights in one line.
- **A Frame without people has no pose.** DWPose's code takes the whole Frame for a person then.

## Chatterbox Turbo, 2027-01-01

- **v1 has a local speech Model too.** ADR-0027 chose it. It speaks English like somebody in a recording, on ONNX Runtime with the publisher's own files (#274).
- **Two builds.** The one in 4 bits runs on any CPU. It is the one Model that makes something there, as it is small and nearly as fast as it speaks; the CPU tier is otherwise still for analysis Models. With an NVIDIA GPU that has 4.5 GB the one in 16-bit floats is offered, and goes before the other as the largest that fits. Both have the encoder in 4 bits, which keeps a voice better and listens on the CPU, once for a Job. CUDA itself has to be built in, as for the other Models.
- **What was measured with the app's own code**, on a Core i7-14700F and an RTX 5060 with 8 GB. A paragraph with 13 seconds of speech took the CPU 17 s, loading included, with 1.6 GB at most. It took the GPU 7 s, and 17 s the first time. No text took more than 2.3 GB of the GPU's memory, as it says at most 300 characters in one go. The figure asked for leaves room for slow speakers, the driver and the app's own Preview.
- **Nothing stays loaded on a CPU**, as with the other Models, so each Job there loads it again in some three seconds.

## Chatterbox Multilingual, 2027-01-01

- **The same Model for other languages**, on the code that Turbo runs on (#276). Two builds again: 4 bits for any CPU, and 16-bit floats for an NVIDIA GPU that has 6 GB.
- **It speaks 20 of the publisher's 23 languages.** The other three can't be understood unless their text is prepared first. Chinese needs the keys that type each character and the words kept apart, Japanese needs how its characters are read, and Hebrew its vowels. The publisher does that with other packages, of which the one for Japanese is GPL. Russian is spoken without its stresses, as the publisher's code does too unless one more package is there. It can be understood, but may stress a word wrongly that is spelt like another. #276 has the list.
- **The language has to be told**, as it reads each letter in the way of one language. A Node that doesn't say it rules this Model out with that reason.
- **English goes to Turbo.** Multilingual speaks it too, for a Node that is pinned to it, but is rated lower, and no build of it says that it is faster than one of Turbo.
- **What was measured with the app's own code**, as for Turbo. A line of some hundred characters took the CPU about 20 s, loading included, with 3.5 GB at most. It took the GPU 5 s, and 16 s the first time. The longest text it says in one go took 3.6 GB of the GPU's memory.
