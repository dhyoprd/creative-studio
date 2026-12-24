"""What the publisher's own implementation of Z-Image makes, part by part.

    python -I z_image.py make   <weights> <tokenizer_config.json> <folder>
    python -I z_image.py tokens <tokenizer.json> <tokenizer_config.json>

`make` runs the pipeline on the noise of the tests, which the folder <weights>
holds, and writes what goes in and out of each part to <folder> as
`reference.safetensors`, and the picture as `expected.png`. `tokens` prints the numbers some prompts are read as. <tokenizer_config.json> is the
publisher's and has the template of a prompt. See README.md.
"""

import json
import sys
from pathlib import Path

import torch
from diffusers import AutoencoderKL, FlowMatchEulerDiscreteScheduler, ZImagePipeline, ZImageTransformer2DModel
from PIL import Image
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
    vocab_size=268, hidden_size=16, intermediate_size=32, num_hidden_layers=3, num_attention_heads=2,
    num_key_value_heads=1, head_dim=8, rms_norm_eps=1e-6, max_position_embeddings=40960,
    rope_parameters=dict(rope_type="default", rope_theta=1e6),
)  # fmt: skip
TRANSFORMER = dict(
    in_channels=4, dim=96, n_layers=2, n_refiner_layers=1, n_heads=3, n_kv_heads=3, cap_feat_dim=16,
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


def pipeline(folder, config):
    text = load_file(folder / "text_encoder.safetensors")
    text = {name.removeprefix("model."): tensor for name, tensor in text.items()}
    return ZImagePipeline(
        scheduler=FlowMatchEulerDiscreteScheduler(num_train_timesteps=1000, use_dynamic_shifting=False, shift=3.0),
        # The noise has no half that makes latent pictures of pixels.
        vae=loaded(AutoencoderKL(**VAE), load_file(folder / "vae.safetensors"), ["encoder."]),
        text_encoder=loaded(Qwen3Model(Qwen3Config(**TEXT)), text),
        tokenizer=tokenizer(str(folder / "tokenizer.json"), config),
        transformer=loaded(ZImageTransformer2DModel(**TRANSFORMER), load_file(folder / "transformer.safetensors")),
    )


def make(weights, config, folder):
    pipe = pipeline(Path(weights), config)
    out = {}
    # As our own seed 7 makes it.
    noise = load_file(Path(weights) / "latent_noise.safetensors")["noise"]
    assert noise.shape == (1, 4, HEIGHT // 8, WIDTH // 8)
    states = pipe.encode_prompt(PROMPTS[0], do_classifier_free_guidance=False)[0][0]

    def seen(_, inputs, outputs):
        out.setdefault("times", []).append(float(inputs[1][0]))
        out.setdefault("velocity", outputs[0][0].squeeze(1)[None])

    pipe.transformer.register_forward_hook(seen)
    run = dict(prompt=PROMPTS[0], width=WIDTH, height=HEIGHT, num_inference_steps=STEPS, guidance_scale=0.0)
    with torch.no_grad():
        latent = pipe(**run, latents=noise.clone(), output_type="latent").images
        times = out.pop("times")
        picture = pipe(**run, latents=noise.clone(), output_type="pt").images
    out.pop("times")
    print(f"{len(times)} steps; the picture goes from {picture.min():.3f} to {picture.max():.3f}")
    out |= dict(noise=noise, states=states[None], latent=latent, times=torch.tensor(times, dtype=torch.float32))
    out["picture"] = (picture[0] * 255).round().byte().permute(1, 2, 0)
    for i, prompt in enumerate(PROMPTS):
        out[f"tokens.{i}"] = torch.tensor(tokens(pipe.tokenizer, prompt), dtype=torch.int64)
    save_file({name: tensor.contiguous() for name, tensor in out.items()}, Path(folder) / "reference.safetensors")
    Image.fromarray(out["picture"].numpy()).save(Path(folder) / "expected.png")


def tokens(tokenizer, prompt):
    """As `ZImagePipeline._encode_prompt` has it, without the filler."""
    messages = [dict(role="user", content=prompt)]
    text = tokenizer.apply_chat_template(messages, tokenize=False, add_generation_prompt=True, enable_thinking=True)
    return tokenizer(text, max_length=512, truncation=True)["input_ids"]


def main(what, *args):
    if what == "make":
        make(*args)
    else:
        for prompt in PROMPTS:
            print(tokens(tokenizer(*args), prompt))


torch.use_deterministic_algorithms(True)
main(*sys.argv[1:])
