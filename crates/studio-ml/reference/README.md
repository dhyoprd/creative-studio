# What the local Models are checked against

A local Model here is a network put together from candle's layers. That it is the
publisher's network, and not one that is almost it, is checked against the
publisher's own implementation in Python. Nothing here is built, shipped or run
in CI: it makes a file that is checked in, and the tests compare with that.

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
