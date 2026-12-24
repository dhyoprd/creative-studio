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
