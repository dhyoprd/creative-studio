//! Z-Image-Turbo in the layout of its publisher's files, name by name, with
//! noise for numbers and as few of them as it can do with. The tokenizer
//! works as the publisher's does, but knows hardly any words.
//!
//! The same numbers are here quantized too, in GGUF files that ggml itself
//! made of them: `reference/z_image_gguf.py`. A block of the smaller type
//! holds 256 numbers of a row, which is why some sizes are no smaller.

use candle_nn::Activation;
use candle_transformers::models::z_image::text_encoder::TextEncoderConfig;
use candle_transformers::models::z_image::transformer::{ADALN_EMBED_DIM, Config};
use candle_transformers::models::z_image::vae::VaeConfig;

use super::Noise;
use crate::local::ZImageShape;

/// The largest picture it is asked for, in pixels.
pub(crate) const LARGEST: u32 = 128 * 128;

/// The sizes of the test build.
pub(crate) fn shape() -> ZImageShape {
    ZImageShape {
        text: TextEncoderConfig {
            vocab_size: VOCABULARY,
            hidden_size: 256,
            intermediate_size: 256,
            num_hidden_layers: 3,
            num_attention_heads: 2,
            num_key_value_heads: 1,
            head_dim: 32,
            rms_norm_eps: 1e-6,
            rope_theta: 1_000_000.0,
            attention_bias: false,
            hidden_act: Activation::Silu,
            max_position_embeddings: 512,
        },
        transformer: Config {
            in_channels: 4,
            dim: 96,
            n_layers: 2,
            n_refiner_layers: 1,
            n_heads: 3,
            n_kv_heads: 3,
            cap_feat_dim: 256,
            axes_dims: vec![8, 12, 12],
            ..Config::z_image_turbo()
        },
        vae: VaeConfig {
            latent_channels: 4,
            block_out_channels: vec![4, 4, 8, 8],
            layers_per_block: 1,
            norm_num_groups: 4,
            ..VaeConfig::z_image()
        },
    }
}

pub(super) const TEXT_ENCODER_Q8: &[u8] =
    include_bytes!("../../../tests/fixtures/z_image/text_encoder-q8.gguf");
pub(super) const TEXT_ENCODER_Q4: &[u8] =
    include_bytes!("../../../tests/fixtures/z_image/text_encoder-q4.gguf");
pub(super) const TRANSFORMER_Q8: &[u8] =
    include_bytes!("../../../tests/fixtures/z_image/transformer-q8.gguf");
pub(super) const TRANSFORMER_Q4: &[u8] =
    include_bytes!("../../../tests/fixtures/z_image/transformer-q4.gguf");

/// The text encoder's file, in bf16 as the publisher's.
pub(super) fn text_encoder(shape: &ZImageShape) -> Vec<u8> {
    super::network(&text_tensors(&shape.text), &mut Noise(127), number, true)
}

/// The transformer's, in 32 bits as the publisher's.
pub(super) fn transformer(shape: &ZImageShape) -> Vec<u8> {
    let tensors = transformer_tensors(&shape.transformer);
    super::network(&tensors, &mut Noise(128), number, false)
}

/// The decoder's half of the VAE's, in bf16 as the publisher's.
pub(super) fn vae(shape: &ZImageShape) -> Vec<u8> {
    super::network(&decoder_tensors(&shape.vae), &mut Noise(129), number, true)
}

/// The names in [`vae`].
#[cfg(test)]
pub(crate) fn decoder_names() -> impl Iterator<Item = String> {
    let tensors = decoder_tensors(&shape().vae).into_iter();
    tensors.map(|(name, _)| name)
}

/// One number of the tensor `name`: noise, of a size that neither dies away
/// nor grows from layer to layer.
fn number(name: &str, sizes: &[usize], noise: &mut Noise) -> f32 {
    let noise = noise.number();
    if name.ends_with("bias") {
        noise / 4.0
    } else if sizes.len() == 1 {
        // What a norm multiplies by.
        1.0 + noise / 2.0
    } else {
        let inputs: usize = sizes[1..].iter().product();
        let noise = noise * (3.0 / inputs as f32).sqrt();
        // Most of the picture is then neither black nor white.
        if name == "decoder.conv_out.weight" {
            noise / 3.0
        } else {
            noise
        }
    }
}

type Tensors = Vec<(String, Vec<usize>)>;

/// Every tensor of the text encoder's files.
fn text_tensors(config: &TextEncoderConfig) -> Tensors {
    let TextEncoderConfig {
        hidden_size: size,
        intermediate_size: inner,
        head_dim,
        ..
    } = *config;
    let queries = config.num_attention_heads * head_dim;
    let keys = config.num_key_value_heads * head_dim;
    let mut all = vec![
        (
            "model.embed_tokens.weight".to_owned(),
            vec![config.vocab_size, size],
        ),
        ("model.norm.weight".to_owned(), vec![size]),
    ];
    for layer in 0..config.num_hidden_layers {
        let mut add = |name: &str, sizes: &[usize]| {
            all.push((
                format!("model.layers.{layer}.{name}.weight"),
                sizes.to_vec(),
            ));
        };
        add("input_layernorm", &[size]);
        add("post_attention_layernorm", &[size]);
        add("mlp.gate_proj", &[inner, size]);
        add("mlp.up_proj", &[inner, size]);
        add("mlp.down_proj", &[size, inner]);
        add("self_attn.q_proj", &[queries, size]);
        add("self_attn.k_proj", &[keys, size]);
        add("self_attn.v_proj", &[keys, size]);
        add("self_attn.o_proj", &[size, queries]);
        add("self_attn.q_norm", &[head_dim]);
        add("self_attn.k_norm", &[head_dim]);
    }
    all
}

/// Every tensor of the transformer's files.
fn transformer_tensors(config: &Config) -> Tensors {
    let (dim, inner) = (config.dim, config.hidden_dim());
    let timed = dim.min(ADALN_EMBED_DIM);
    let side = config.all_patch_size[0];
    let patch = side * side * config.in_channels;
    let mut all = Tensors::new();
    let mut add = |name: &str, sizes: &[usize]| all.push((name.to_owned(), sizes.to_vec()));
    let mut biased = |name: &str, [to, from]: [usize; 2]| {
        add(&format!("{name}.weight"), &[to, from]);
        add(&format!("{name}.bias"), &[to]);
    };
    biased("all_x_embedder.2-1", [dim, patch]);
    biased("all_final_layer.2-1.linear", [patch, dim]);
    biased("all_final_layer.2-1.adaLN_modulation.1", [dim, timed]);
    biased("cap_embedder.1", [dim, config.cap_feat_dim]);
    biased("t_embedder.mlp.0", [1024, 256]);
    biased("t_embedder.mlp.2", [timed, 1024]);
    let groups = [
        ("context_refiner", config.n_refiner_layers, false),
        ("noise_refiner", config.n_refiner_layers, true),
        ("layers", config.n_layers, true),
    ];
    for (group, count, is_timed) in groups {
        for block in (0..count).filter(|_| is_timed) {
            biased(
                &format!("{group}.{block}.adaLN_modulation.0"),
                [4 * dim, timed],
            );
        }
    }
    add("cap_embedder.0.weight", &[config.cap_feat_dim]);
    add("cap_pad_token", &[1, dim]);
    add("x_pad_token", &[1, dim]);
    for (group, count, _) in groups {
        for block in 0..count {
            let mut add = |name: &str, sizes: &[usize]| {
                add(&format!("{group}.{block}.{name}.weight"), sizes);
            };
            for name in ["to_q", "to_k", "to_v", "to_out.0"] {
                add(&format!("attention.{name}"), &[dim, dim]);
            }
            for name in ["norm_q", "norm_k"] {
                add(&format!("attention.{name}"), &[config.head_dim()]);
            }
            for name in [
                "attention_norm1",
                "attention_norm2",
                "ffn_norm1",
                "ffn_norm2",
            ] {
                add(name, &[dim]);
            }
            add("feed_forward.w1", &[inner, dim]);
            add("feed_forward.w2", &[dim, inner]);
            add("feed_forward.w3", &[inner, dim]);
        }
    }
    all
}

/// Every tensor of the VAE's file whose name begins with `decoder.`.
fn decoder_tensors(config: &VaeConfig) -> Tensors {
    let mut all = Tensors::new();
    let mut layer = |name: &str, sizes: &[usize]| {
        all.push((format!("decoder.{name}.weight"), sizes.to_vec()));
        all.push((format!("decoder.{name}.bias"), sizes[..1].to_vec()));
    };
    let resnet = |layer: &mut dyn FnMut(&str, &[usize]), name: &str, from: usize, to: usize| {
        layer(&format!("{name}.norm1"), &[from]);
        layer(&format!("{name}.conv1"), &[to, from, 3, 3]);
        layer(&format!("{name}.norm2"), &[to]);
        layer(&format!("{name}.conv2"), &[to, to, 3, 3]);
        if from != to {
            layer(&format!("{name}.conv_shortcut"), &[to, from, 1, 1]);
        }
    };
    let channels: Vec<usize> = config.block_out_channels.iter().rev().copied().collect();
    let (widest, narrowest) = (channels[0], channels[channels.len() - 1]);
    layer("conv_in", &[widest, config.latent_channels, 3, 3]);
    for i in 0..2 {
        resnet(
            &mut layer,
            &format!("mid_block.resnets.{i}"),
            widest,
            widest,
        );
    }
    layer("mid_block.attentions.0.group_norm", &[widest]);
    for name in ["to_q", "to_k", "to_v", "to_out.0"] {
        layer(&format!("mid_block.attentions.0.{name}"), &[widest, widest]);
    }
    let mut from = widest;
    for (block, &to) in channels.iter().enumerate() {
        for i in 0..=config.layers_per_block {
            resnet(
                &mut layer,
                &format!("up_blocks.{block}.resnets.{i}"),
                from,
                to,
            );
            from = to;
        }
        if block + 1 < channels.len() {
            layer(
                &format!("up_blocks.{block}.upsamplers.0.conv"),
                &[to, to, 3, 3],
            );
        }
    }
    layer("conv_norm_out", &[narrowest]);
    layer("conv_out", &[config.out_channels, narrowest, 3, 3]);
    all
}

/// The pairs of letters its tokenizer joins, in this order. `Ġ` is a space.
const MERGES: [(&str, &str); 9] = [
    ("Ġ", "a"),
    ("h", "o"),
    ("u", "s"),
    ("ho", "us"),
    ("hous", "e"),
    ("Ġ", "l"),
    ("i", "g"),
    ("ig", "h"),
    ("igh", "t"),
];
/// What a prompt's template is written in.
const MARKS: [&str; 3] = ["<|endoftext|>", "<|im_start|>", "<|im_end|>"];
const VOCABULARY: usize = 256 + MERGES.len() + MARKS.len();

/// The publisher's `tokenizer.json`, all but its words.
pub(super) fn tokenizer() -> Vec<u8> {
    let letters = byte_letters().into_iter().map(String::from);
    let joined = MERGES.iter().map(|(left, right)| format!("{left}{right}"));
    let words = letters.chain(joined).enumerate();
    let vocabulary: serde_json::Map<_, _> = words.map(|(id, word)| (word, id.into())).collect();
    let marks = MARKS.iter().zip(256 + MERGES.len()..);
    let marks = marks.map(|(mark, id)| {
        serde_json::json!({
            "id": id, "content": mark, "single_word": false, "lstrip": false, "rstrip": false,
            "normalized": false, "special": true,
        })
    });
    let words = r"(?i:'s|'t|'re|'ve|'m|'ll|'d)|[^\r\n\p{L}\p{N}]?\p{L}+|\p{N}| ?[^\s\p{L}\p{N}]+[\r\n]*|\s*[\r\n]+|\s+(?!\S)|\s+";
    let bytes = serde_json::json!({
        "type": "ByteLevel", "add_prefix_space": false, "trim_offsets": false, "use_regex": false,
    });
    let file = serde_json::json!({
        "version": "1.0",
        "truncation": null,
        "padding": null,
        "added_tokens": marks.collect::<Vec<_>>(),
        "normalizer": { "type": "NFC" },
        "pre_tokenizer": {
            "type": "Sequence",
            "pretokenizers": [
                {
                    "type": "Split", "pattern": { "Regex": words }, "behavior": "Isolated",
                    "invert": false,
                },
                bytes,
            ],
        },
        "post_processor": bytes,
        "decoder": bytes,
        "model": {
            "type": "BPE",
            "dropout": null,
            "unk_token": null,
            "continuing_subword_prefix": "",
            "end_of_word_suffix": "",
            "fuse_unk": false,
            "byte_fallback": false,
            "ignore_merges": false,
            "vocab": vocabulary,
            "merges": MERGES.map(|(left, right)| [left, right]),
        },
    });
    file.to_string().into_bytes()
}

/// The letter each byte is written as in the vocabulary, in the order the
/// publisher's has them: those that can be seen stand for themselves, and the
/// others for the letters from 256 on.
fn byte_letters() -> Vec<char> {
    let seen = |byte: &u8| matches!(byte, b'!'..=b'~' | 0xa1..=0xac | 0xae..=0xff);
    let themselves = (0..=u8::MAX).filter(seen).map(char::from);
    let hidden = (0..=u8::MAX).filter(|byte| !seen(byte)).count() as u32;
    let others = (256..256 + hidden).map(|letter| char::from_u32(letter).expect("a letter"));
    themselves.chain(others).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The counts are those of the publisher's files: of the index files of
    /// the text encoder and the transformer, by their `total_size` in bf16 and
    /// in 32 bits, and of the header of the VAE's.
    #[test]
    fn it_is_laid_out_as_the_publishers_files_are() {
        let turbo = ZImageShape::turbo();
        let counts = |tensors: Tensors| {
            let numbers = tensors.iter().map(|(_, s)| s.iter().product::<usize>());
            (tensors.len(), numbers.sum::<usize>())
        };

        assert_eq!(counts(text_tensors(&turbo.text)), (398, 8_044_936_192 / 2));
        assert_eq!(
            counts(transformer_tensors(&turbo.transformer)),
            (521, 24_619_634_944 / 4)
        );
        assert_eq!(counts(decoder_tensors(&turbo.vae)), (138, 49_545_475));
    }
}
