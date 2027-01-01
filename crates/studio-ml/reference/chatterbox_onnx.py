"""Whether the community's ONNX files of Chatterbox Multilingual hold the
publisher's numbers.

    python -I chatterbox_onnx.py <folder of the ONNX files> <folder of the publisher's>

The first folder has the files that `src/local/catalog.rs` names, and the second
`t3_23lang.safetensors`, `s3gen.safetensors` and `ve.safetensors`, which it says
they were made from. Every tensor of an ONNX file is looked for among the
publisher's: as it is there, or turned, which a matrix product needs. Those of
the language network are held against the ones they have to be. What an export
has of its own, such as sizes, is only counted: whole numbers, and floats of
fewer than 64. See README.md.
"""

import json
import sys
from pathlib import Path

import numpy as np
import onnx
from onnx import numpy_helper

# The numbers of one block that the 4-bit files have a scale for.
BLOCK = 32


def publishers(path):
    """The tensors of a safetensors file, by name."""
    kinds = {"F32": "<f4", "F16": "<f2", "I64": "<i8", "I32": "<i4"}
    with open(path, "rb") as file:
        size = int.from_bytes(file.read(8), "little")
        header = json.loads(file.read(size))
    data = np.memmap(path, "u1", "r", offset=8 + size)
    header.pop("__metadata__", None)
    for name, tensor in header.items():
        start, end = tensor["data_offsets"]
        if tensor["dtype"] in kinds:
            numbers = data[start:end].view(kinds[tensor["dtype"]])
            yield name, numbers.reshape(tensor["shape"])


def tensors(folder, name):
    """The tensors of an ONNX file, by name."""
    path = Path(folder) / f"{name}.onnx"
    model = onnx.load(path, load_external_data=False)
    onnx.load_external_data_for_model(model, folder)
    return {t.name: numpy_helper.to_array(t) for t in model.graph.initializer}


def language(folder, name, theirs):
    """Holds each tensor of the language network against the publisher's."""
    ours = tensors(folder, name)
    own = {"cos_cache", "sin_cache"}
    compared, apart, worst = 0, 0, 0.0
    wanted = {}
    for layer in range(30):
        at, of = f"model.layers.{layer}", f"tfmr.layers.{layer}"
        query = [theirs[f"{of}.self_attn.{part}_proj.weight"] for part in "qkv"]
        wanted[f"{at}.attn.qkv_proj.MatMul"] = np.concatenate(query).T
        wanted[f"{at}.attn.o_proj.MatMul"] = theirs[f"{of}.self_attn.o_proj.weight"].T
        for part in ("gate", "up", "down"):
            wanted[f"{at}.mlp.{part}_proj.MatMul"] = theirs[f"{of}.mlp.{part}_proj.weight"].T
        for part in ("input_layernorm", "post_attention_layernorm"):
            wanted[f"{at}.{part}"] = theirs[f"{of}.{part}.weight"]
    wanted["final_norm_layernorm"] = theirs["tfmr.norm.weight"]
    wanted["lm_head.MatMul"] = theirs["speech_head.weight"].T
    used = set()
    for part, numbers in wanted.items():
        found = [key for key in ours if key not in own and part in key]
        used.update(found)
        if len(found) == 1:
            mine = ours[found[0]]
            same = mine == numbers.astype(mine.dtype)
            compared, apart = compared + same.size, apart + int((~same).sum())
            continue
        # In 4 bits: two numbers a byte, and a scale for each block of a column.
        quantized = ours[next(key for key in found if ours[key].dtype == np.uint8)]
        scales = ours[next(key for key in found if "scale" in key.lower())]
        columns = numbers.T
        pairs = quantized.reshape(columns.shape[0], -1)
        whole = np.stack([pairs & 15, pairs >> 4], -1).reshape(columns.shape[0], -1, BLOCK)
        scales = scales.reshape(columns.shape[0], -1, 1)
        made = (whole.astype("f4") - 8) * scales
        off = np.abs(made.reshape(columns.shape) - columns)
        # The nearest of sixteen steps is half a step off at most, but for the
        # end that has one step fewer.
        steps = (off.reshape(made.shape) / np.maximum(np.abs(scales), 1e-12)).max()
        worst = max(worst, float(steps))
        compared += off.size
    left = set(ours) - used - own
    print(f"{name}: {len(wanted)} tensors, {compared:,} numbers, {apart} that differ,", end=" ")
    print(f"{worst:.3f} steps off at most in 4 bits; not looked for: {sorted(left)}")


def normed(theirs):
    """The weights that the publisher keeps as how long each row is and where it
    points to, by the name of the layer, and the numbers that each of its batch
    norms multiplies by. An export folds both into the weights."""
    weights, factors = {}, []
    for key, numbers in theirs.items():
        layer, _, part = key.rpartition(".")
        if part == "original0":
            points = theirs[f"{layer}.original1"]
            weights[layer] = numbers * points / lengths(points)
        if part == "running_var":
            # That of PyTorch has this much more in it, so as not to divide by 0.
            spread = np.sqrt(numbers + 1e-5)
            factors.append(theirs.get(f"{layer}.weight", np.ones_like(spread)) / spread)
    return weights, factors


def lengths(tensor):
    """How long each row of a tensor is."""
    long = np.linalg.norm(np.asarray(tensor, "f4").reshape(len(tensor), -1), axis=1)
    return long.reshape(-1, *[1] * (tensor.ndim - 1))


def near(ours, theirs):
    return ours.shape == theirs.shape and np.allclose(ours, theirs, rtol=1e-3, atol=1e-6)


def folded(tensor, theirs, weights, factors):
    """Which of the publisher's `tensor` is with a norm folded in."""
    for key, numbers in weights.items():
        if near(tensor, numbers):
            return key
    for key, numbers in theirs.items():
        if numbers.shape != tensor.shape:
            continue
        for factor in factors:
            if len(factor) == len(tensor):
                if near(tensor, numbers * factor.reshape(-1, *[1] * (tensor.ndim - 1))):
                    return key
    return None


def parts(folder, name, theirs):
    """Looks for each large tensor of another network among the publisher's."""
    ours = tensors(folder, name)
    known = {}
    for key, numbers in theirs.items():
        numbers = np.asarray(numbers)
        known[numbers.tobytes()] = key
        if numbers.ndim == 2:
            known[numbers.T.tobytes()] = key
    weights, factors = normed(theirs)
    found, numbers, norms, small, others = set(), 0, 0, 0, []
    for key, tensor in ours.items():
        if tensor.size < 64 or tensor.dtype.kind != "f":
            small += 1
        elif of := known.get(tensor.tobytes()):
            found.add(of)
            numbers += tensor.size
        elif tensor.ndim > 1 and (of := folded(tensor, theirs, weights, factors)):
            found.add(of)
            norms += tensor.size
        else:
            others.append((key, tensor))
    print(f"{name}: {numbers:,} numbers are the publisher's, and {norms:,}", end=" ")
    print(f"with a norm folded in, of {len(found)} tensors;", end=" ")
    print(f"{sum(t.size for _, t in others):,} in {len(others)} tensors aren't;", end=" ")
    print(f"{small} small ones or of whole numbers weren't looked for")
    return others


def main(ours, theirs):
    speaks = dict(publishers(Path(theirs) / "t3_23lang.safetensors"))
    hears = dict(publishers(Path(theirs) / "ve.safetensors"))
    sounds = dict(publishers(Path(theirs) / "s3gen.safetensors"))
    for name in ("language_model_fp16", "language_model_q4"):
        language(ours, name, speaks)
    every = {**speaks, **hears, **sounds}
    for name in ("embed_tokens", "conditional_decoder", "speech_encoder"):
        for key, tensor in parts(ours, name, every):
            print("   ", key, list(tensor.shape))


if __name__ == "__main__":
    main(*sys.argv[1:])
