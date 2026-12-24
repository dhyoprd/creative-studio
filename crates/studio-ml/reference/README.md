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
make a depth map in the app, then

```sh
venv/bin/python -I crates/studio-ml/reference/depth_anything_v2.py check \
    model.safetensors <the image> <our depth map>
```

The Model's inputs are made differently for an image larger than the Model sees
it: our reader shrinks it bilinearly, and the script by its own way. So compare
with an image whose shorter side is 518 pixels or less.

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
a prompt too, which is in the publisher's `tokenizer/tokenizer_config.json`:

```sh
cargo run -p studio-ml --features test-provider --example fixture_weights -- weights
venv/bin/python -I crates/studio-ml/reference/z_image.py make \
    weights tokenizer_config.json crates/studio-ml/tests/fixtures/z_image
```

`reference.safetensors` holds what goes in and out of each part, for the tests in
`src/local/z_image.rs`. `expected.png` is the picture, for
`crates/studio-app/tests/local_picture.rs`. Both were made in 32 bits on a CPU.
How far ours may be from them depends on what computes:

| | Numbers | Picture (of 255) | Measured on an M4 |
| --- | --- | --- | --- |
| CPU, 32 bits | 0.001 % | 1 level | 0.0002 %, 1 level |
| Metal, 32 bits | 0.001 % | 1 level | 0.0002 %, 1 level |
| Metal, bf16 | 3 % | 5 levels | 1.5 %, 3 levels |

The publisher's own pipeline is 1.8 % and 2 levels from itself when it computes
in bf16 on a CPU. A Job computes in bf16 on a GPU and in 32 bits on a CPU.
Nothing was measured on CUDA.

The real weights have not been run (#138). `z_image.py tokens` prints how the
publisher's real `tokenizer.json` reads the prompts of the tests.
