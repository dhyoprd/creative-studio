"""Z-Image-Turbo in GGUF files, quantized by ggml itself.

    python -I z_image_gguf.py review   <libggml-base>
    python -I z_image_gguf.py fixtures <libggml-base> <weights> <folder>

`fixtures` quantizes the fixture weights in the folder <weights> as the builds
that users get are quantized, and writes them to <folder>.

`review` says whether the published conversion holds the publisher's numbers.
It reads the headers of the publisher's files and of both conversions, and
compares the names, sizes and count of all tensors. Then it reads a sample of
the numbers of every tensor from both sides, quantizes the publisher's as the
converter does, and compares the bytes. It reads parts of files over HTTPS,
some 300 MB in all, and keeps none. See README.md.
"""

import collections
import ctypes
import json
import struct
import sys
import threading
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import gguf
import numpy as np
import requests
from safetensors.torch import load_file

PUBLISHER = "Tongyi-MAI/Z-Image-Turbo", "f332072aa78be7aecdf3ee76d5c247082da564a6"
SHARDS = [f"transformer/diffusion_pytorch_model-0000{i}-of-00003.safetensors" for i in (1, 2, 3)]
CONVERTER = "leejet/Z-Image-Turbo-GGUF", "c61c0e422dc8b541b7548cf33a4ef8302b0f8085"
CONVERSIONS = ["z_image_turbo-Q8_0.gguf", "z_image_turbo-Q4_K.gguf"]
# ggml's number of each type, how many numbers a block has, and its bytes.
TYPES = {0: ("F32", 1, 4), 8: ("Q8_0", 32, 34), 12: ("Q4_K", 256, 144), 14: ("Q6_K", 256, 210)}
F32, Q8_0, Q4_K, Q6_K = TYPES.values()
# Three times this many rows of each large tensor are read.
ROWS = 8
SMALL = 1 << 16


class Remote:
    """A file on Hugging Face, of which parts are read."""

    each = threading.local()
    lock = threading.Lock()
    traffic = 0

    def __init__(self, repo, name):
        at = f"https://huggingface.co/{repo[0]}/resolve/{repo[1]}/{name}"
        # Where the file itself is, so that not every part asks for it anew.
        answer = self.client().head(at, allow_redirects=True, timeout=60)
        answer.raise_for_status()
        self.at, self.size = answer.url, int(answer.headers["content-length"])

    def client(self):
        """A connection of each thread's own."""
        if not hasattr(self.each, "session"):
            self.each.session = requests.Session()
            self.each.session.headers = {"user-agent": "z-image-gguf", "accept-encoding": "identity"}
        return self.each.session

    def read(self, start, length):
        if length == 0:
            return b""
        for last in (False, False, True):
            try:
                where = {"range": f"bytes={start}-{start + length - 1}"}
                answer = self.client().get(self.at, headers=where, timeout=60)
                assert answer.status_code == 206 and len(answer.content) == length, answer.status_code
                break
            except (requests.RequestException, AssertionError):
                if last:
                    raise
        with Remote.lock:
            Remote.traffic += length
        return answer.content


def safetensors(file):
    """Each tensor's sizes and where it begins."""
    length = struct.unpack("<Q", file.read(0, 8))[0]
    header = json.loads(file.read(8, length))
    header.pop("__metadata__", None)
    assert all(tensor["dtype"] == "F32" for tensor in header.values())
    return {name: (file, tuple(t["shape"]), 8 + length + t["data_offsets"][0]) for name, t in header.items()}


def conversion_of(file):
    """Each tensor's sizes, outermost first, its type, and where it begins."""
    data, at = file.read(0, 1 << 16), 0

    def take(form):
        nonlocal at
        value = struct.unpack_from("<" + form, data, at)[0]
        at += struct.calcsize("<" + form)
        return value

    def text():
        nonlocal at
        length = take("Q")
        at += length
        return data[at - length : at].decode()

    assert (take("I"), take("I")) == (0x46554747, 3)
    count, metadata = take("Q"), take("Q")
    assert metadata == 0, "the converter writes none"
    tensors = {}
    for _ in range(count):
        name = text()
        sizes = tuple(take("Q") for _ in range(take("I")))[::-1]
        tensors[name] = (sizes, TYPES[take("I")], take("Q"))
    data_from = -(-at // 32) * 32
    end = max(where + stored(sizes, kind) for sizes, kind, where in tensors.values())
    assert file.size == data_from + end, "nothing but tensors is in the file"
    return {name: (sizes, kind, data_from + where) for name, (sizes, kind, where) in tensors.items()}


def stored(sizes, kind):
    return int(np.prod(sizes)) // kind[1] * kind[2]


def expected(theirs):
    """The publisher's tensors by the converter's names. Three that are one
    there come in this order, one after the other."""
    groups = collections.defaultdict(list)
    for name in theirs:
        new = name.replace("all_x_embedder.2-1.", "x_embedder.").replace("all_final_layer.2-1.", "final_layer.")
        new = new.replace("attention.to_out.0.", "attention.out.")
        new = new.replace("attention.norm_q.", "attention.q_norm.").replace("attention.norm_k.", "attention.k_norm.")
        for i, part in enumerate(("to_q", "to_k", "to_v")):
            if f"attention.{part}." in new:
                groups[new.replace(part, "qkv")].append((i, name))
                break
        else:
            groups[new].append((0, name))
    return {new: [name for _, name in sorted(parts)] for new, parts in groups.items()}


def sizes_of(parts, theirs):
    sizes = [theirs[name][1] for name in parts]
    whole = (sum(size[0] for size in sizes), *sizes[0][1:])
    # Two learnt fillers have one row, which the converter leaves out.
    return whole[1:] if len(whole) == 2 and whole[0] == 1 else whole


class Ggml:
    def __init__(self, path):
        library = ctypes.CDLL(path)
        self.quantize = library.ggml_quantize_chunk
        self.quantize.restype = ctypes.c_size_t
        pointer = ctypes.c_void_p
        whole = ctypes.c_int64
        self.quantize.argtypes = [ctypes.c_int, pointer, pointer, whole, whole, whole, pointer]

    def bytes(self, numbers, kind):
        """`numbers` as stable-diffusion.cpp has ggml quantize them: with every
        number as important as any other."""
        if kind[0] == "F32":
            return numbers.tobytes()
        numbers = np.ascontiguousarray(numbers, dtype=np.float32)
        rows, length = numbers.shape
        out = np.zeros(stored(numbers.shape, kind), dtype=np.uint8)
        even = np.ones(length, dtype=np.float32)
        number = next(n for n, k in TYPES.items() if k == kind)
        self.quantize(number, numbers.ctypes.data, out.ctypes.data, 0, rows, length, even.ctypes.data)
        return out.tobytes()


def samples(parts, theirs):
    """Of each of `parts`: which of its rows are read, and the row of the
    whole at which the part begins."""
    begin = 0
    for name in parts:
        _, sizes, _ = theirs[name]
        rows = sizes[0] if len(sizes) == 2 else 1
        length = int(np.prod(sizes)) // rows
        if rows * length * 4 <= SMALL or rows <= 3 * ROWS:
            chunks = [(0, rows)]
        else:
            chunks = [(first, ROWS) for first in (0, (rows - ROWS) // 2, rows - ROWS)]
        for first, count in chunks:
            yield name, begin, first, count, length
        begin += rows


def compare(ggml, conversion, theirs, ours, new, parts):
    """How many numbers of a tensor were compared and how many of the
    publisher's need more bits than bf16 has, how many bytes of the conversion,
    and how many of those differ."""
    _, kind, where = ours[new]
    result = np.zeros(4, dtype=np.int64)
    for name, begin, first, count, length in samples(parts, theirs):
        file, _, at = theirs[name]
        numbers = np.frombuffer(file.read(at + first * length * 4, count * length * 4), dtype="<f4")
        numbers = numbers.reshape(count, length)
        row = stored((length,), kind)
        found = np.frombuffer(conversion.read(where + (begin + first) * row, count * row), dtype=np.uint8)
        off = np.count_nonzero(found != np.frombuffer(ggml.bytes(numbers, kind), dtype=np.uint8))
        longer = np.count_nonzero(numbers.view(np.uint32) & 0xFFFF)
        result += [numbers.size, longer, found.size, off]
    return new, kind[0], result


def review(ggml):
    theirs = {}
    for shard in SHARDS:
        theirs |= safetensors(Remote(PUBLISHER, shard))
    names = expected(theirs)
    for file in CONVERSIONS:
        conversion = Remote(CONVERTER, file)
        ours = conversion_of(conversion)
        assert set(ours) == set(names), sorted(set(ours) ^ set(names))
        wrong = [new for new, parts in names.items() if ours[new][0] != sizes_of(parts, theirs)]
        assert not wrong, wrong
        print(f"{file}: {conversion.size} bytes; the names and sizes of all {len(ours)} tensors match "
              f"the publisher's {len(theirs)}")  # fmt: skip
        with ThreadPoolExecutor(8) as pool:
            jobs = [pool.submit(compare, ggml, conversion, theirs, ours, *item) for item in names.items()]
            results = [job.result() for job in jobs]
        for kind in sorted({kind for _, kind, _ in results}):
            of_kind = [result for _, k, result in results if k == kind]
            numbers, longer, size, off = sum(of_kind)
            print(f"  {kind}: {len(of_kind)} tensors, {numbers} numbers compared, of which {longer} need "
                  f"more than bf16; {off} of {size} bytes differ")  # fmt: skip
        for new, kind, result in results:
            if result[3] > 0:
                print(f"    {new} ({kind}): {result[3]} of {result[2]} bytes differ")
    print(f"{Remote.traffic / 1e6:.0f} MB read")


# Qwen3's tensors as llama.cpp calls them.
QWEN = {
    "model.embed_tokens": "token_embd", "model.norm": "output_norm", "model.layers": "blk",
    "input_layernorm": "attn_norm", "post_attention_layernorm": "ffn_norm", "mlp.gate_proj": "ffn_gate",
    "mlp.up_proj": "ffn_up", "mlp.down_proj": "ffn_down", "self_attn.q_proj": "attn_q", "self_attn.k_proj": "attn_k",
    "self_attn.v_proj": "attn_v", "self_attn.o_proj": "attn_output", "self_attn.q_norm": "attn_q_norm",
    "self_attn.k_norm": "attn_k_norm",
}  # fmt: skip


def fitting(numbers, *kinds):
    """The first of `kinds` whose blocks fill the rows of `numbers`, which a
    fixture is too small for now and then."""
    if numbers.ndim < 2:
        return F32
    return next((kind for kind in kinds if numbers.shape[-1] % kind[1] == 0), F32)


def write(path, ggml, tensors, architecture=None):
    """A GGUF file of `tensors`, which has each one's name, numbers and type."""
    # The converter of the transformer writes no metadata at all.
    writer = gguf.GGUFWriter(path, architecture or "none")
    if architecture is None:
        writer.kv_data[0].clear()
    for name, numbers, kind in tensors:
        number = next(n for n, k in TYPES.items() if k == kind)
        data = np.frombuffer(ggml.bytes(numbers, kind), dtype=np.uint8)
        data = data.reshape(*numbers.shape[:-1], stored(numbers.shape[-1:], kind))
        writer.add_tensor(name, data, raw_dtype=gguf.GGMLQuantizationType(number))
    writer.write_header_to_file()
    writer.write_kv_data_to_file()
    writer.write_tensors_to_file()
    writer.close()


def fixtures(ggml, weights, folder):
    weights, folder = Path(weights), Path(folder)
    text = {name: t.float().numpy() for name, t in load_file(weights / "text_encoder.safetensors").items()}
    theirs = {name: t.float().numpy() for name, t in load_file(weights / "transformer.safetensors").items()}
    for build, main_kind in (("q8", Q8_0), ("q4", Q4_K)):
        tensors = []
        for name, parts in expected(theirs).items():
            numbers = np.concatenate([theirs[part] for part in parts])
            if "pad_token" in name:
                numbers = numbers[0]
            # Only the main blocks are smaller in the smaller build. The
            # converter leaves the time's two layers in 32 bits, but here they
            # would be most of the file.
            kinds = (main_kind, Q8_0) if name.startswith("layers.") else (Q8_0,)
            is_block = "refiner." in name or name.startswith(("layers.", "t_embedder."))
            tensors.append((name, numbers, fitting(numbers, *kinds) if is_block else F32))
        write(folder / f"transformer-{build}.gguf", ggml, tensors)
        tensors = []
        for name, numbers in text.items():
            for old, new in QWEN.items():
                name = name.replace(old, new)
            # As in the publisher's own Q4_K_M: more bits for the words and
            # for what matters most in the first layers.
            large = name.startswith("token_embd") or name in ("blk.0.attn_v.weight", "blk.0.ffn_down.weight")
            kinds = (Q8_0,) if build == "q8" else (Q6_K if large else Q4_K, Q8_0)
            tensors.append((name, numbers, fitting(numbers, *kinds)))
        write(folder / f"text_encoder-{build}.gguf", ggml, tensors, "qwen3")


def main(what, library, *args):
    {"review": review, "fixtures": fixtures}[what](Ggml(library), *args)


main(*sys.argv[1:])
