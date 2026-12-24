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
