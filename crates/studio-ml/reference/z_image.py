"""What the publisher's own implementation of Z-Image makes, part by part.

    python -I z_image.py make   <weights> <tokenizer_config.json> <folder>
    python -I z_image.py tokens <tokenizer.json> <tokenizer_config.json>
    python -I z_image.py real   <models> <tokenizer_config.json> <folder> <build> <prompt>

`make` runs the pipeline on the noise of the tests, which the folder <weights>
holds, and writes what goes in and out of each part to <folder> as
`reference.safetensors`, and the picture as `expected.png`. It does the same with
the numbers that the quantized weights in <folder> stand for, whose names have
the build's. `tokens` prints
the numbers some prompts are read as. <tokenizer_config.json> is the
publisher's and has the template of a prompt.

`real` runs the pipeline with the numbers that a quantized build's real weights
stand for, on the GPU of a Mac in 32 bits, and says how far our picture is from
it. <models> is the folder our weight store keeps them in, and <folder> has our
`picture.png` and the `noise.safetensors` it was made of. See README.md.
"""

import functools
import json
import sys
from pathlib import Path

import gguf
import numpy
import torch
from accelerate import init_empty_weights
from diffusers import AutoencoderKL, FlowMatchEulerDiscreteScheduler, ZImagePipeline, ZImageTransformer2DModel
from PIL import Image
from safetensors.torch import load as load_bytes
from safetensors.torch import load_file, save_file
from transformers import PreTrainedTokenizerFast, Qwen3Config, Qwen3Model

# The prompts of src/local/z_image.rs's tests: contractions, digits, spaces
# and line ends, an accent that is written as two letters, and other scripts.
PROMPTS = [
    "a house in the light",
    "  They'll see 1024 houses,\n\n\tnot  one!  ",
    "Cafe\u0301 \u6d77\u8fb9\u7684\u706f\u5854 \U0001f5fc",
    "",
]
# The sizes in src/weights/fixtures/z_image.rs.
TEXT = dict(
    vocab_size=268, hidden_size=256, intermediate_size=256, num_hidden_layers=3, num_attention_heads=2,
    num_key_value_heads=1, head_dim=32, rms_norm_eps=1e-6, max_position_embeddings=40960,
    rope_parameters=dict(rope_type="default", rope_theta=1e6),
)  # fmt: skip
TRANSFORMER = dict(
    in_channels=4, dim=96, n_layers=2, n_refiner_layers=1, n_heads=3, n_kv_heads=3, cap_feat_dim=256,
    axes_dims=[8, 12, 12], axes_lens=[1536, 512, 512],
)  # fmt: skip
VAE = dict(
    latent_channels=4, block_out_channels=[4, 4, 8, 8], layers_per_block=1, norm_num_groups=4,
    down_block_types=["DownEncoderBlock2D"] * 4, up_block_types=["UpDecoderBlock2D"] * 4,
    scaling_factor=0.3611, shift_factor=0.1159, use_quant_conv=False, use_post_quant_conv=False,
)  # fmt: skip
# Neither the picture nor the prompt is a whole number of 32 tokens.
WIDTH, HEIGHT = 112, 80
STEPS = 8


def tokenizer(file, config):
    template = json.loads(Path(config).read_text())["chat_template"]
    return PreTrainedTokenizerFast(tokenizer_file=file, chat_template=template, pad_token="<|endoftext|>")


def loaded(model, weights, but=()):
    """`model` with `weights`, all of them and nothing made up, in 32 bits."""
    result = model.load_state_dict({name: t.float() for name, t in weights.items()}, strict=False)
    missing = [name for name in result.missing_keys if not name.startswith(tuple(but))]
    assert not missing and not result.unexpected_keys, (missing, result.unexpected_keys)
    return model.eval()


def dequantized(file, names, only=lambda name: True):
    """The numbers of a GGUF file, by the names in `names`."""
    tensors = {}
    for tensor in filter(lambda tensor: only(tensor.name), file_tensors(file)):
        numbers = torch.from_numpy(gguf.quants.dequantize(tensor.data, tensor.tensor_type).copy())
        name = tensor.name
        for old, new in names.items():
            name = name.replace(old, new)
        if ".qkv." in name:
            tensors |= zip([name.replace("qkv", f"to_{part}") for part in "qkv"], numbers.chunk(3))
        else:
            tensors[name] = numbers[None] if "pad_token" in name else numbers
    return tensors


@functools.cache
def file_tensors(file):
    return gguf.GGUFReader(file).tensors


# From the names that GGUF files have to the publisher's.
DIT_NAMES = {
    "x_embedder.": "all_x_embedder.2-1.", "final_layer.": "all_final_layer.2-1.", "attention.out.": "attention.to_out.0.",
    "q_norm": "norm_q", "k_norm": "norm_k",
}  # fmt: skip
TEXT_NAMES = {
    "token_embd": "embed_tokens", "output_norm": "norm", "blk": "layers", "attn_norm": "input_layernorm",
    "ffn_norm": "post_attention_layernorm", "ffn_": "mlp.", "gate.": "gate_proj.", "up.": "up_proj.",
    "down.": "down_proj.", "attn_output": "self_attn.o_proj", "attn_q_norm": "self_attn.q_norm",
    "attn_k_norm": "self_attn.k_norm", "attn_q.": "self_attn.q_proj.", "attn_k.": "self_attn.k_proj.",
    "attn_v.": "self_attn.v_proj.",
}  # fmt: skip


def pipeline(folder, config, quantized=None):
    """With the weights of <folder>, or those that a pair of GGUF files hold."""
    if quantized:
        text = dequantized(quantized[0], TEXT_NAMES)
        transformer = dequantized(quantized[1], DIT_NAMES)
    else:
        text = load_file(folder / "text_encoder.safetensors")
        text = {name.removeprefix("model."): tensor for name, tensor in text.items()}
        transformer = load_file(folder / "transformer.safetensors")
    return ZImagePipeline(
        scheduler=FlowMatchEulerDiscreteScheduler(num_train_timesteps=1000, use_dynamic_shifting=False, shift=3.0),
        # The noise has no half that makes latent pictures of pixels.
        vae=loaded(AutoencoderKL(**VAE), load_file(folder / "vae.safetensors"), ["encoder."]),
        text_encoder=loaded(Qwen3Model(Qwen3Config(**TEXT)), text),
        tokenizer=tokenizer(str(folder / "tokenizer.json"), config),
        transformer=loaded(ZImageTransformer2DModel(**TRANSFORMER), transformer),
    )


def run(pipe, noise):
    """What goes in and out of each part of `pipe`."""
    out = {}
    states = pipe.encode_prompt(PROMPTS[0], do_classifier_free_guidance=False)[0][0]

    def seen(_, inputs, outputs):
        out.setdefault("times", []).append(float(inputs[1][0]))
        out.setdefault("velocity", outputs[0][0].squeeze(1)[None])

    pipe.transformer.register_forward_hook(seen)
    how = dict(prompt=PROMPTS[0], width=WIDTH, height=HEIGHT, num_inference_steps=STEPS, guidance_scale=0.0)
    with torch.no_grad():
        latent = pipe(**how, latents=noise.clone(), output_type="latent").images
        times = out.pop("times")
        picture = pipe(**how, latents=noise.clone(), output_type="pt").images
    out.pop("times")
    print(f"{len(times)} steps; the picture goes from {picture.min():.3f} to {picture.max():.3f}")
    out |= dict(states=states[None], latent=latent, times=torch.tensor(times, dtype=torch.float32))
    out["picture"] = (picture[0] * 255).round().byte().permute(1, 2, 0)
    return out


def make(weights, config, folder):
    weights, folder = Path(weights), Path(folder)
    # As our own seed 7 makes it.
    noise = load_file(weights / "latent_noise.safetensors")["noise"]
    assert noise.shape == (1, 4, HEIGHT // 8, WIDTH // 8)
    pipe = pipeline(weights, config)
    out = run(pipe, noise) | dict(noise=noise)
    for build in ("q8", "q4"):
        quantized = [folder / f"{part}-{build}.gguf" for part in ("text_encoder", "transformer")]
        of_it = run(pipeline(weights, config, quantized), noise)
        for name in ("states", "velocity", "latent", "picture"):
            off = (of_it[name].float() - out[name].float()).abs().max() / out[name].float().abs().max()
            print(f"{build}: {name} is {off:.2%} from what the weights make before they are quantized")
            if name != "picture":
                out[f"{build}.{name}"] = of_it[name]
        save(of_it["picture"], folder / f"expected-{build}.png")
    for i, prompt in enumerate(PROMPTS):
        out[f"tokens.{i}"] = torch.tensor(tokens(pipe.tokenizer, prompt), dtype=torch.int64)
    save_file({name: tensor.contiguous() for name, tensor in out.items()}, folder / "reference.safetensors")
    save(out["picture"], folder / "expected.png")


def save(picture, file):
    Image.fromarray(picture.numpy()).save(file)


def tokens(tokenizer, prompt):
    """As `ZImagePipeline._encode_prompt` has it, without the filler."""
    messages = [dict(role="user", content=prompt)]
    text = tokenizer.apply_chat_template(messages, tokenize=False, add_generation_prompt=True, enable_thinking=True)
    return tokenizer(text, max_length=512, truncation=True)["input_ids"]


# What our weight store calls the files of the real weights: their SHA-256.
REAL_VAE = "f5b59a26851551b67ae1fe58d32e76486e1e812def4696a4bea97f16604d40a3"
REAL_TOKENIZER = "aeb13307a71acd8fe81861d94ad54ab689df773318809eed3cbe794b4492dae4"
REAL_BUILDS = {
    "q8": ("8c2f07f26af9747e41988551106f149b03eb9b5cb6df636027b6bf6278473300",
           "df1c5baa86d1398c979495a6072dbcee79444fdb884a2445582ba0769c44e9a1"),
    "q4": ("7485fe6f11af29433bc51cab58009521f205840f5b4ae3a32fa7f92e8534fdf5",
           "14b375ab4f226bc5378f68f37e899ef3c2242b8541e61e2bc1aff40976086fbd"),
}  # fmt: skip
# The `config.json` of the publisher's text encoder and VAE.
REAL_TEXT = dict(
    vocab_size=151936, hidden_size=2560, intermediate_size=9728, num_hidden_layers=36, num_attention_heads=32,
    num_key_value_heads=8, head_dim=128, rms_norm_eps=1e-6, max_position_embeddings=40960,
    rope_parameters=dict(rope_type="default", rope_theta=1e6),
)  # fmt: skip
REAL_VAE_SIZES = dict(
    latent_channels=16, block_out_channels=[128, 256, 512, 512], layers_per_block=2, norm_num_groups=32,
    down_block_types=["DownEncoderBlock2D"] * 4, up_block_types=["UpDecoderBlock2D"] * 4,
    scaling_factor=0.3611, shift_factor=0.1159, use_quant_conv=False, use_post_quant_conv=False,
)  # fmt: skip


def streamed(make, file, names, groups):
    """A network whose blocks are there, in 32 bits, only while they compute."""
    with init_empty_weights(include_buffers=False):
        network = make().eval()

    def fill(module, prefix, weights):
        weights = {name.removeprefix(prefix): t.float().to("mps") for name, t in weights.items()}
        module.load_state_dict(weights, assign=True, strict=bool(prefix))

    blocks = tuple(names_in_file + "." for names_in_file in groups)
    rest = dequantized(file, names, lambda name: not name.startswith(blocks))
    fill(network, "", rest)
    for in_file, ours in groups.items():
        for number, block in enumerate(getattr(network, ours)):
            of_file, prefix = f"{in_file}.{number}.", f"{ours}.{number}."

            def before(block, _, of_file=of_file, prefix=prefix):
                fill(block, prefix, dequantized(file, names, lambda name: name.startswith(of_file)))

            block.register_forward_pre_hook(before)
            block.register_forward_hook(lambda block, *_: block.to("meta") and None)
    left = {name.split(".")[0] for name, t in network.named_parameters() if t.is_meta}
    assert left == set(groups.values()), left
    return network


def real(models, config, folder, build, prompt):
    files, folder = Path(models) / "files", Path(folder)
    text, transformer = (str(files / name) for name in REAL_BUILDS[build])
    pipe = ZImagePipeline(
        scheduler=FlowMatchEulerDiscreteScheduler(num_train_timesteps=1000, use_dynamic_shifting=False, shift=3.0),
        vae=loaded(AutoencoderKL(**REAL_VAE_SIZES), load_bytes((files / REAL_VAE).read_bytes())).to("mps"),
        text_encoder=streamed(lambda: Qwen3Model(Qwen3Config(**REAL_TEXT)), text, TEXT_NAMES, {"blk": "layers"}),
        tokenizer=tokenizer(str(files / REAL_TOKENIZER), config),
        transformer=streamed(
            lambda: ZImageTransformer2DModel(axes_lens=[1536, 512, 512]), transformer, DIT_NAMES,
            {name: name for name in ("noise_refiner", "context_refiner", "layers")},
        ),
    )  # fmt: skip
    noise = load_file(folder / "noise.safetensors")["noise"]
    height, width = (side * 8 for side in noise.shape[2:])
    how = dict(width=width, height=height, num_inference_steps=STEPS, guidance_scale=0.0, output_type="pt")
    with torch.no_grad():
        picture = pipe(prompt=prompt, **how, latents=noise.to("mps")).images[0]
    theirs = (picture.cpu() * 255).round().byte().permute(1, 2, 0)
    save(theirs, folder / "expected.png")
    ours = numpy.asarray(Image.open(folder / "picture.png").convert("RGB")).astype(int)
    off = numpy.abs(ours - theirs.numpy())
    print(f"off by {off.mean():.3f} of 255 on average, {off.max()} at most; {(off > 8).mean():.3%} by more than 8")


def main(what, *args):
    if what == "make":
        make(*args)
    elif what == "real":
        real(*args)
    else:
        for prompt in PROMPTS:
            print(tokens(tokenizer(*args), prompt))


torch.use_deterministic_algorithms(True)
main(*sys.argv[1:])
