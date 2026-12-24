"""The depth map the publisher's own implementation makes of an image.

    python -I depth_anything_v2.py make  <weights> <image> <depth map>
    python -I depth_anything_v2.py check <weights> <image> <our depth map>

<weights> is a safetensors file: the Model's or the noise of the tests, which
are told apart by their sizes. `make` writes the map as a PNG. `check` says how
far ours is from it, in grey levels. See README.md.
"""

import sys

import numpy as np
import torch
from PIL import Image
from safetensors.torch import load_file
from transformers import DepthAnythingConfig, DepthAnythingForDepthEstimation

PATCH = 14
# config.json of depth-anything/Depth-Anything-V2-Small-hf, and the sizes in
# src/weights/fixtures/depth.rs.
SMALL = dict(size=384, heads=6, taps=[3, 6, 9, 12], to=[48, 96, 192, 384], fused=64, last=32, grid=37)
NOISE = dict(size=12, heads=2, taps=[1, 2, 3, 4], to=[4, 6, 8, 10], fused=8, last=4, grid=4)


def network(file):
    weights = load_file(file)
    features = weights["backbone.embeddings.cls_token"].shape[-1]
    shape = next(shape for shape in (SMALL, NOISE) if shape["size"] == features)
    config = DepthAnythingConfig(
        backbone_config=dict(
            model_type="dinov2",
            hidden_size=shape["size"],
            num_attention_heads=shape["heads"],
            num_hidden_layers=shape["taps"][-1],
            image_size=shape["grid"] * PATCH,
            patch_size=PATCH,
            out_indices=shape["taps"],
            reshape_hidden_states=False,
        ),
        reassemble_hidden_size=shape["size"],
        neck_hidden_sizes=shape["to"],
        fusion_hidden_size=shape["fused"],
        head_hidden_size=shape["last"],
    )
    # It renames tensors as it loads, and would make up what it doesn't find.
    model, loaded = DepthAnythingForDepthEstimation.from_pretrained(
        None, config=config, state_dict=weights, output_loading_info=True
    )
    amiss = {what: names for what, names in loaded.items() if names}
    assert not amiss, amiss
    return model.eval(), shape["grid"] * PATCH


def depth_map(file, image):
    """As `infer_image` and `run.py` of github.com/DepthAnything/Depth-Anything-V2
    have it, but that a grey is rounded, not cut off."""
    model, side = network(file)
    scale = side / min(image.size)
    width, height = (round(length * scale / PATCH) * PATCH for length in image.size)
    pixels = torch.from_numpy(np.array(image)).permute(2, 0, 1)[None] / 255
    # Shrinking averages, as our reader does. On small images it does nothing.
    pixels = torch.nn.functional.interpolate(
        pixels, (height, width), mode="bicubic", align_corners=False, antialias=scale < 1
    ).clamp(0, 1)
    mean, spread = (torch.tensor(three).view(3, 1, 1) for three in ([0.485, 0.456, 0.406], [0.229, 0.224, 0.225]))
    with torch.no_grad():
        depth = model(pixel_values=(pixels - mean) / spread).predicted_depth[None]
    print(f"the Model saw {width} x {height} and said {depth.min():.3f} to {depth.max():.3f}")
    depth = torch.nn.functional.interpolate(depth, image.size[::-1], mode="bilinear", align_corners=True)[0, 0]
    return ((depth - depth.min()) / (depth.max() - depth.min()) * 255).round().byte().numpy()


def main(what, weights, image, file):
    expected = depth_map(weights, Image.open(image).convert("RGB"))
    if what == "make":
        Image.fromarray(expected).convert("RGB").save(file)
    else:
        off = np.abs(np.array(Image.open(file).convert("L")).astype(int) - expected)
        print(f"ours is off by {off.mean():.3f} levels of 255 on average and {off.max()} at most")


main(*sys.argv[1:])
