# Each weight build is an Endpoint, and local weights are downloaded on first use, pinned by SHA-256, and may be project-hosted conversions

Each build of a Model's weights (bf16, GGUF Q8_0, GGUF Q4_K, INT8 ONNX) is its own local Endpoint of the same Model, not a runtime precision setting. Routing's VRAM filter picks the build that fits. Same-Model fallback can then drop to a smaller build, and the Endpoint id in the cache key and Take provenance records exactly which build ran (ADR-0004, ADR-0006). The installer bundles no weights. Each local Endpoint in the release catalog pins a manifest: URL, SHA-256, size, licence, output-rights class, format, and how the file was produced. Weights download on first use into a per-user model store that is shared across projects and separate from both the `.studio` bundle and the node cache. The SHA-256 is checked once at download (ADR-0007), the stored file is then read-only, and that hash is the model hash in cache keys. The catalog may pin reviewed community conversions. The project may also host its own conversions of Apache- or MIT-licensed weights, made in a sandboxed CI job, because several permissive Models ship only as pickle `.pth` files or as community safetensors.

## Considered Options

- **Precision as a per-device runtime setting**: rejected. The same Endpoint would then produce different outputs with nothing in provenance to say why.
- **Each build as a separate Model**: rejected. Falling back from Q8 to Q4 would need the Node to opt in to switching Models.
- **Only files from the original publisher**: rejected. It excludes Depth Anything V2-Small's safetensors and anything without an official safetensors or ONNX release.
- **Re-hashing weights on every load**: rejected. Hashing multi-GB files on every load costs seconds each time. A "repair" action re-verifies them instead.

## Consequences

- Users only ever load safetensors, GGUF or ONNX, and pickle (`.pt`, `.ckpt`, `.pth`) is always refused. ONNX may use external data files only beside the model, and custom-op libraries are not loaded.
- v1 builds: Z-Image-Turbo ships as bf16 plus GGUF Q8_0 and Q4_K, with a quantized Qwen3 text encoder; we add the quantized path to candle's `z_image`. Analysis Models ship as f16 or f32, plus INT8 ONNX only where the publisher provides it. There is no FP8 in v1, because candle's matmul and conv reject FP8 on CUDA and Metal stores FP8 without computing in it.
- A local Endpoint whose weights aren't downloaded yet stays routable online. The `Compiled` event shows the download size, and downloading is a phase of the Job. In offline mode such Endpoints are filtered out.
- Weights that aren't permissively licensed (e.g. Depth Anything V2-Large, InsightFace) may be listed. They are never defaults and need an explicit licence acceptance before download, and the commercial-rights-only Routing Policy filter excludes them.
- The project takes on hosting and redistributing the conversions it makes, keeping each one's source, source hash and licence in the manifest. User-imported weights and LoRAs come after v1.

## Correction, 2026-12-23

The publisher of Depth Anything V2-Small now offers a safetensors file of its own, in [`depth-anything/Depth-Anything-V2-Small-hf`](https://huggingface.co/depth-anything/Depth-Anything-V2-Small-hf) under Apache-2.0. The catalog pins that file, so this Model needs no conversion or hosting by the project, and it is no longer an example of what "only files from the original publisher" would exclude. The decision stands for the other Models.

## Consent to a download, 2026-12-24

A Run that would download weights is refused once with each manifest: its files, their size, source, licence and output rights. A licence that isn't permissive is a separate thing to accept. What the user agrees to is remembered for them, outside any project, in the file that also remembers accepted licences: the SHA-256, licence and output rights of each file, not the Model's name, so new weights ask again. Deleting a Model ends the consent to download it, but not the acceptance of its licence.

A headless engine downloads for a Job only when started with `--allow-model-downloads`. Without it, an Endpoint whose weights are missing is ruled out there, also for a pin. `studio-app models pull` and the Download Model command always work.

## Z-Image-Turbo's GGUF files, 2026-12-24

- **The transformer is a reviewed community conversion.** Its publisher has no GGUF files. We pin those of [`leejet/Z-Image-Turbo-GGUF`](https://huggingface.co/leejet/Z-Image-Turbo-GGUF), by the author of stable-diffusion.cpp, with the publisher's files they were made from. The review can be repeated with `crates/studio-ml/reference/z_image_gguf.py`: it compares all names and shapes, quantizes a sample of every tensor from the publisher's numbers with ggml, and found no byte that differs.
- **The text encoder is its own publisher's file.** Z-Image-Turbo's is Qwen3-4B, by the SHA-256 of all files it uses, and Qwen has GGUF files of that. The Q8_0 build has it in Q8_0, and the Q4_K build in Q4_K_M.
- **The quantized path is a module of ours** in `studio-ml`, as candle's `z_image` has none. It asks for weights the way candle's own quantized Models do, so that it can go there.

## ONNX files with their tensors beside them, 2027-01-01

- **A graph and its tensors are two files of a manifest.** Chatterbox Turbo's are published so. The store refuses a graph that looks for its tensors anywhere but in the file beside it, which has the same name with `_data` at the end. As the store calls each file by its hash, the graph is told the real name as it is opened. Nothing on the disk changes.
- **A manifest can have a note**, for what else is to be known of a build before it is used. The Models page shows it, and so does a Run before it downloads the build. Chatterbox Turbo's says that what it makes has no watermark: the publisher's own program adds one, and that part isn't among the files.

## Chatterbox Multilingual's ONNX files, 2027-01-01

- **They are a reviewed community conversion.** The publisher has ONNX files of Turbo only. We pin those of [`onnx-community/chatterbox-multilingual-ONNX`](https://huggingface.co/onnx-community/chatterbox-multilingual-ONNX) with the publisher's files they were made from. They are of its first multilingual network, and there are later ones without a conversion.
- **The numbers are the publisher's.** `crates/studio-ml/reference/chatterbox_onnx.py` holds every tensor against the publisher's. `crates/studio-ml/reference/README.md` has what it found, and #276 how the speech of both compares.
- **The conversion hears a voice less well than the publisher's code.** One token that stands for the whole voice is the same for everybody in it, and it makes another embedding of the voice. What it says is as easy to understand, and a little less like the recording. We keep it as it is: working both out by ourselves made the voice more alike, and some languages harder to understand.
