# What the local Models are checked against

A local Model here is a network put together from candle's layers, or an ONNX
file with our own code before and after it. That it does what the publisher's
does, and not almost that, is checked against the publisher's own implementation
in Python. Nothing here is built, shipped or run in CI: it makes a file that is
checked in, and the tests compare with that.

Once, in a folder outside this repo:

```sh
python3 -m venv venv
venv/bin/pip install -r <repo>/crates/studio-ml/reference/requirements.txt
```

## Depth Anything V2

`depth_anything_v2.py` uses `transformers`' implementation, to which the
publisher's model card points.

`tests/fixtures/depth/expected.png` is the depth map it makes of `image.png`
beside it with the fixture weights. `image.png` is a piece of
`tests/fixtures/rembrandt.png`. To make the map again, after a change of the
fixture weights:

```sh
cargo run -p studio-ml --features test-provider --example fixture_weights -- weights
venv/bin/python -I crates/studio-ml/reference/depth_anything_v2.py make \
    weights/depth.safetensors \
    crates/studio-ml/tests/fixtures/depth/image.png \
    crates/studio-ml/tests/fixtures/depth/expected.png
```

`crates/studio-app/tests/local_depth.rs` then compares.

To check the real weights, after a change of the network or of candle's version:
download the file that `crates/studio-ml/src/local/catalog.rs` names, make the
publisher's map outside this repo, and compare:

```sh
venv/bin/python -I crates/studio-ml/reference/depth_anything_v2.py make \
    model.safetensors <an image> <the publisher's map>
DEPTH_WEIGHTS=<model.safetensors> DEPTH_IMAGE=<the image> \
    DEPTH_EXPECTED=<the publisher's map> \
    cargo test --release -p studio-app --test local_depth -- --ignored --nocapture
```

Give full paths. The Model's inputs are made differently for an image larger than
the Model sees it: our reader shrinks it bilinearly, and the script by its own
way. So compare with an image whose shorter side is 518 pixels or less.

On 2026-12-24, on an M4, in grey levels of 255:

| Image | Off on average | At most | Took |
| --- | --- | --- | --- |
| `tests/fixtures/rembrandt.png`, 256 × 288 | 0.0003 | 1 | 0.8 s |
| `lighthouse.png` of `studio-app`'s fixtures, shrunk to 896 × 504 | 0.0001 | 1 | 1.4 s |
| the same at its own 1280 × 720, too large to be compared | 0.23 | 8 | 1.4 s |

## Faces

`faces.py` uses OpenCV's `FaceDetectorYN` and `FaceRecognizerSF`, which are what
the publisher of YuNet and SFace runs them with.

YuNet's real weights are checked in, so the tests always run on them. What OpenCV
finds with them is in `crates/studio-ml/tests/onnx_runtime.rs` and
`crates/studio-app/tests/local_faces.rs`.

`tests/fixtures/face/expected.json` is the embedding of the face in
`rembrandt.png` with the fixture weights that stand in for SFace. To make it
again, after a change of them:

```sh
cargo run -p studio-ml --features test-provider --example fixture_weights -- weights
venv/bin/python -I crates/studio-ml/reference/faces.py \
    crates/studio-ml/tests/fixtures/yunet/face_detection_yunet_2026may.onnx \
    weights/face.onnx \
    crates/studio-ml/tests/fixtures/rembrandt.png \
    crates/studio-ml/tests/fixtures/face/expected.json
```

To check SFace's real weights, after a change of the code around it or of ONNX
Runtime's version: download the file that
`crates/studio-ml/src/local/catalog.rs` names, run `faces.py` with it to make a
file outside this repo, and then

```sh
SFACE_WEIGHTS=<the file> SFACE_EXPECTED=<what faces.py made> \
    cargo test -p studio-app --test local_faces -- --ignored --nocapture
```

It prints how much alike the two embeddings are, from -1 to 1. On 2026-12-24 that
was 0.999999. Delete both files afterwards: the embedding of a face identifies a
person.

## Poses

`dwpose.py` runs the publisher's own `onnxdet.py` and `onnxpose.py`, from the
folder that `crates/studio-ml/src/local/dwpose.rs` names. Put them in a folder of
their own.

`tests/fixtures/pose/expected.json` is what they find in `image.png` beside it
with the fixture weights. To make it again, after a change of them:

```sh
cargo run -p studio-ml --features test-provider --example fixture_weights -- weights
venv/bin/python -I crates/studio-ml/reference/dwpose.py \
    <their folder> weights/people.onnx weights/pose.onnx \
    crates/studio-ml/tests/fixtures/pose/image.png \
    crates/studio-ml/tests/fixtures/pose/expected.json
```

`crates/studio-app/tests/local_poses.rs` then compares.

To check the real weights, after a change of the code around them or of ONNX
Runtime's version: download the two files that
`crates/studio-ml/src/local/catalog.rs` names, run `dwpose.py` with them on
`tests/fixtures/rembrandt.png` to make a file outside this repo, and then

```sh
DWPOSE_DETECTOR=<yolox_l.onnx> DWPOSE_POSE=<dw-ll_ucoco_384.onnx> \
    DWPOSE_EXPECTED=<what dwpose.py made> \
    cargo test -p studio-app --test local_poses -- --ignored --nocapture
```

On 2026-12-24 every keypoint it was at least 0.3 sure of was within 0.6 pixels of
the publisher's, in the photo of 256 × 288.

The publisher's code gives both Models the picture in the same order of colours,
but they learnt from different ones: the detector from blue first, the pose Model
from red first (`bgr_to_rgb=True` in its training configuration). In 40 crops of
the photo the detector was surer with blue first each time, by 0.03 on average.
The pose Model hardly minds.

## Z-Image-Turbo

`z_image.py` runs `diffusers`' `ZImagePipeline`, to which the publisher's model
card points, on the fixture weights. Their folder also gets our own noise of the
seed 7, as PyTorch makes other noise of a seed. The script needs the template of
a prompt too, which is in the publisher's `tokenizer/tokenizer_config.json`.

The fixture weights of the quantized builds are quantized by ggml itself, which
`z_image_gguf.py` calls. Build its library once, without fused multiply-add: on
ARM that rounds a few numbers another way than on the x86 the published files
were made on.

```sh
git clone https://github.com/ggml-org/ggml && cd ggml
git checkout 2d3876d554551d35c06dccc5852be50d5fd2a275
cmake -B build -DCMAKE_C_FLAGS=-ffp-contract=off -DGGML_METAL=OFF -DGGML_BLAS=OFF
cmake --build build --target ggml-base   # makes libggml-base in build/src
```

Then:

```sh
cargo run -p studio-ml --features test-provider --example fixture_weights -- weights
venv/bin/python -I crates/studio-ml/reference/z_image_gguf.py fixtures \
    libggml-base.dylib weights crates/studio-ml/tests/fixtures/z_image
venv/bin/python -I crates/studio-ml/reference/z_image.py make \
    weights tokenizer_config.json crates/studio-ml/tests/fixtures/z_image
```

`reference.safetensors` holds what goes in and out of each part, for the tests in
`src/local/z_image.rs`. `expected.png` is the picture, for
`crates/studio-app/tests/local_picture.rs`. All were made in 32 bits on a CPU.
For the quantized builds (`q8.*`, `q4.*`, `expected-q8.png`, `expected-q4.png`)
the publisher's pipeline ran with the numbers that the quantized weights stand
for. How far ours may be from them depends on what computes:

| | Numbers | Picture (of 255) | Measured on an M4 |
| --- | --- | --- | --- |
| CPU, 32 bits | 0.001 % | 1 level | 0.0002 %, 1 level |
| Metal, 32 bits | 0.001 % | 1 level | 0.0002 %, 1 level |
| Metal, bf16 | 3 % | 5 levels | 1.6 %, 3 levels |
| CPU, Q8_0 | 4 % | | 2.0 % |
| CPU, Q4_K | 4 % | | 2.5 % |
| Metal, Q8_0 | 0.2 % | | 0.07 % |
| Metal, Q4_K | 1 % | | 0.6 % |

The first two rows also hold for our quantized network when it is handed the
numbers that the quantized weights stand for. What is left is how candle
multiplies: on a CPU it rounds the other factor to 8 bits too, as ggml does, and
on Metal it makes 16-bit numbers of the weights. The text encoder's last state is
the furthest off in each row, and the picture is decoded in bf16 in each build.

The publisher's own pipeline is 1.8 % and 2 levels from itself when it computes
in bf16 on a CPU. A Job computes in bf16 on a GPU and in 32 bits on a CPU.
Nothing was measured on CUDA.

`z_image.py tokens` prints how the
publisher's real `tokenizer.json` reads the prompts of the tests.

### On the real weights

A test makes a picture with a build that users get. It downloads the weights
from where the app does, checks them, and keeps them in a folder. It needs a Mac
with room for the build:

```sh
mkdir models out
export Z_IMAGE_MODELS=$PWD/models Z_IMAGE_OUT=$PWD/out \
    Z_IMAGE_BUILD=local/z-image-turbo-q8_0 Z_IMAGE_WIDTH=512 Z_IMAGE_HEIGHT=512 \
    Z_IMAGE_PROMPT='A lighthouse on a rocky coast at dusk'
cargo test --release -p studio-app --test local_picture -- \
    --ignored --nocapture with_its_real_weights
venv/bin/python -I crates/studio-ml/reference/z_image.py real \
    models/models tokenizer_config.json out q8 'A lighthouse on a rocky coast at dusk'
```

The second command makes the same picture with the publisher's pipeline, of the
same noise and of the numbers that the quantized weights stand for, in 32 bits
on the GPU. One block is there at a time, as they don't fit in 16 GB together.

On 2026-12-25, on an M4 with 16 GB, for a prompt of a lighthouse with a sign that
reads "OPEN":

| Build | Picture | Time | Most memory | Off, of 255 |
| --- | --- | --- | --- | --- |
| Q8_0 | 512 × 512 | 82 s | | 0.23 on average, 33 at most, 0.02 % by more than 8 |
| Q8_0 | 1280 × 720 | 299 s | 8.83 GB | |
| Q4_K | 512 × 512 | 90 s | 7.27 GB | 1.35 on average, 178 at most, 2.5 % by more than 8 |
| Q4_K | 1280 × 720 | 404 s, 444 s | 9.59 GB, 9.46 GB | |

Q4_K was run on 2026-12-28, with other programs open. All of them show the
lighthouse, and the sign can be read. The time includes loading the weights. The
memory is what macOS counts for the whole process, looked at once a second.

By the catalog Q8_0 needs 8.65 GB, and Q4_K 5.84 GB, and 2 GB more for other
programs. Q4_K took more than it needs, and more than Q8_0, because parts stay
loaded while there is room: its text encoder fits beside its transformer on this
Mac, and that of Q8_0 doesn't. By the sizes of the parts that makes 8.33 GB for
the steps and 9.36 GB for decoding, where 8.6 GB and 9.6 GB were seen at most. It
has not been run where there is only the room it needs.

Q4_K is further from the publisher's picture than Q8_0. To the eye the two of
Q4_K are the same picture; they differ along the edges of the lighthouse and the
rocks, and hardly in the sky. One pass through the network with the fixture
weights is further off in Q4_K too, by the table above. Where the rest comes from
was not looked into.

bf16 has not been run on its real weights, and nothing has on CUDA (#181).

### The review of the GGUF files

The publisher has no GGUF files, so the catalog pins somebody else's, from
[`leejet/Z-Image-Turbo-GGUF`](https://huggingface.co/leejet/Z-Image-Turbo-GGUF)
at c61c0e42 (ADR-0023). This says whether they hold the publisher's numbers:

```sh
venv/bin/python -I crates/studio-ml/reference/z_image_gguf.py review libggml-base.dylib
```

It compares the names, shapes and count of all tensors from the files' headers.
Then it reads a sample of the numbers of every tensor from both sides, quantizes
the publisher's with ggml as the converter's stable-diffusion.cpp does, and
compares the bytes. The sample is the whole of a small tensor, and the first,
the middle and the last 8 rows of a large one. On 2026-12-24 it read 285 MB:

| File | Tensors | Numbers compared | Bytes that differ |
| --- | --- | --- | --- |
| `z_image_turbo-Q8_0.gguf` | 251 in F32 | 1,237,568 | 0 of 4,950,272 |
| | 202 in Q8_0 | 27,353,088 | 0 of 29,062,656 |
| `z_image_turbo-Q4_K.gguf` | 251 in F32 | 1,237,568 | 0 of 4,950,272 |
| | 180 in Q4_K | 24,145,920 | 0 of 13,582,080 |
| | 22 in Q8_0 | 3,207,168 | 0 of 3,407,616 |

All 453 tensors were there: the publisher's 521, of which three at a time are
one. The publisher's files have not changed since they were first uploaded, in
8baca7fb, so these are the ones it was made from. The sample is under 1 % of the
numbers, so it shows how the files were made, and not that no number of the rest
was changed. All of the publisher's numbers in it fit in bf16.

The text encoder's GGUF files are Qwen's own, of Qwen3-4B. Two of
Z-Image-Turbo's three files are that Model's, by their SHA-256. The third holds
the last layer and the norm after it, which Z-Image-Turbo doesn't use.

## Chatterbox

Turbo's networks are the publisher's own ONNX files, and the code around them was
compared with the publisher's in <https://github.com/dhyoprd/creative-studio/issues/274>.
That around Multilingual's was in <https://github.com/dhyoprd/creative-studio/issues/276>.
To hear the real weights, after a change of that code or of ONNX Runtime's
version: put the files of a build that `crates/studio-ml/src/local/catalog.rs`
names in one folder, and then

```sh
CHATTERBOX_BUILD=local/chatterbox-turbo-q4 CHATTERBOX_WEIGHTS=<that folder> \
    CHATTERBOX_VOICE=<somebody speaking for six seconds or more.wav> \
    CHATTERBOX_TEXT="Nobody had lit the lamp for eleven years." CHATTERBOX_LANGUAGE=en \
    CHATTERBOX_MADE=<where the sound goes.wav> \
    cargo test -p studio-app --test local_speech -- --ignored --nocapture
```

It says the text twice, prints how long each took, and fails if the second isn't
the same sound. What the first one says has to be heard. Delete the recording
afterwards, unless it is of yourself.

### The review of Multilingual's ONNX files

The publisher has none of this Model, so the catalog pins somebody else's, from
[`onnx-community/chatterbox-multilingual-ONNX`](https://huggingface.co/onnx-community/chatterbox-multilingual-ONNX)
at 452d3f43 (ADR-0023). This says whether they hold the publisher's numbers:

```sh
venv/bin/python -I crates/studio-ml/reference/chatterbox_onnx.py <their folder> <the publisher's folder>
```

It looks for the tensors of the ONNX files among those of the publisher's that
the catalog names with them. On 2027-01-01 it read all of both:

| File | Numbers compared | What it found |
| --- | --- | --- |
| `language_model_fp16.onnx` | 511,769,600 | each is the publisher's, rounded to 16 bits |
| `language_model_q4.onnx` | 511,769,600 | each is within one step of 4 bits of the publisher's |
| `embed_tokens.onnx` | 17,097,728 | each is the publisher's |
| `conditional_decoder.onnx` | 133,507,152 | 107,676,656 are the publisher's, and 20,627,328 more with a norm folded in |
| `speech_encoder.onnx` | 147,832,032 | 142,723,200 are the publisher's, and 4,738,336 more with a norm folded in |

An export folds a norm into the weights of the layer beside it, which multiplies
each row of them by a number. The script works that out from the publisher's
norms, and takes a thousandth for the same.

The rest are 5.2 million numbers of the decoder and 0.4 million of the encoder.
By their names and shapes they are what an export works out beforehand: tables of
sines and cosines, windows and bands of a spectrum, what the steps in time make
of each block, what the `Snake` activations divide by, and the offsets that go
with the folded norms. The script lists them, and counts what it didn't look for:
whole numbers, and floats of fewer than 64. That all of this does what the
publisher's code does shows only in the sound, which #276 compares.
