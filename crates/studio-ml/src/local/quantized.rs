//! The parts of Z-Image that are quantized: the blocks of its transformer, and
//! Qwen3 as its text encoder. `candle-transformers` 0.11.1 has neither, so
//! it was offered to it in
//! [huggingface/candle#4345](https://github.com/huggingface/candle/pull/4345).
//! It needs nothing of this crate but [`Gguf`], which is asked as candle's
//! `quantized_var_builder` is.
//!
//! The names of the tensors are those that GGUF files have. For the
//! transformer they are the ones from before `diffusers`, where the queries,
//! keys and values of a block are one tensor. For Qwen3 they are llama.cpp's.
//!
//! A product with a quantized matrix is computed in 32 bits, which candle's
//! kernels for Metal ask for, and so is all else here.

use std::sync::Arc;

use candle_core::quantized::QTensor;
use candle_core::{D, DType, Device, Module, Result, Tensor};
use candle_nn::RmsNorm;
use candle_transformers::models::z_image::text_encoder::TextEncoderConfig;
use candle_transformers::models::z_image::transformer::{
    ADALN_EMBED_DIM, Config, apply_rotary_emb,
};
use candle_transformers::quantized_nn::Linear;
use candle_transformers::utils::{build_additive_causal_mask, repeat_kv};

use super::gguf::Gguf;

/// How many heads of the transformer attend at a time where there is no
/// kernel for all of attention. Each has a number for each two tokens, so all
/// 30 at once would take 2 GB three times for a picture of 1280 × 720.
const HEADS_AT_ONCE: usize = 5;

fn linear(from: usize, to: usize, weights: &Gguf) -> Result<Linear> {
    let bias = weights.get(to, "bias")?.dequantize(weights.device())?;
    Linear::from_arc(weights.get((to, from), "weight")?, Some(bias))
}

fn linear_no_bias(from: usize, to: usize, weights: &Gguf) -> Result<Linear> {
    Linear::from_arc(weights.get((to, from), "weight")?, None)
}

fn rms_norm(size: usize, eps: f64, weights: &Gguf) -> Result<RmsNorm> {
    let weight = weights.get(size, "weight")?.dequantize(weights.device())?;
    Ok(RmsNorm::new(weight, eps))
}

/// Attention without a kernel of its own, a few heads at a time. `mask` is
/// added to how much each token of `q` looks at each of `k`.
fn attention(
    q: &Tensor,
    k: &Tensor,
    v: &Tensor,
    scale: f64,
    mask: Option<&Tensor>,
) -> Result<Tensor> {
    let heads = q.dim(1)?;
    let some = |first: usize| {
        let of = |all: &Tensor| all.narrow(1, first, HEADS_AT_ONCE.min(heads - first));
        let looks = (of(q)?.matmul(&of(k)?.t()?)? * scale)?;
        let looks = match mask {
            Some(mask) => looks.broadcast_add(mask)?,
            None => looks,
        };
        candle_nn::ops::softmax_last_dim(&looks)?.matmul(&of(v)?)
    };
    let all: Vec<_> = (0..heads)
        .step_by(HEADS_AT_ONCE)
        .map(some)
        .collect::<Result<_>>()?;
    Tensor::cat(&all, 1)
}

/// `SwiGLU`, the second half of a block of either network.
#[derive(Debug, Clone)]
struct FeedForward {
    gate: Linear,
    up: Linear,
    down: Linear,
}

impl Module for FeedForward {
    fn forward(&self, x: &Tensor) -> Result<Tensor> {
        let gate = x.apply(&self.gate)?.silu()?;
        (gate * x.apply(&self.up)?)?.apply(&self.down)
    }
}

/// A block of Z-Image's transformer.
#[derive(Debug, Clone)]
pub(super) struct Block {
    qkv: Linear,
    out: Linear,
    q_norm: RmsNorm,
    k_norm: RmsNorm,
    heads: usize,
    feed_forward: FeedForward,
    attention_norms: [RmsNorm; 2],
    ffn_norms: [RmsNorm; 2],
    modulation: Option<Linear>,
}

impl Block {
    /// The block with `weights`. The time scales what a `timed` one does.
    pub fn new(config: &Config, timed: bool, weights: &Gguf) -> Result<Block> {
        let (dim, inner) = (config.dim, config.hidden_dim());
        let (attention, mlp) = (weights.pp("attention"), weights.pp("feed_forward"));
        let norm = |name| rms_norm(dim, config.norm_eps, &weights.pp(name));
        let head_norm = |name| rms_norm(config.head_dim(), 1e-5, &attention.pp(name));
        let modulation = weights.pp("adaLN_modulation").pp(0);
        Ok(Block {
            qkv: linear_no_bias(dim, 3 * dim, &attention.pp("qkv"))?,
            out: linear_no_bias(dim, dim, &attention.pp("out"))?,
            q_norm: head_norm("q_norm")?,
            k_norm: head_norm("k_norm")?,
            heads: config.n_heads,
            feed_forward: FeedForward {
                gate: linear_no_bias(dim, inner, &mlp.pp("w1"))?,
                up: linear_no_bias(dim, inner, &mlp.pp("w3"))?,
                down: linear_no_bias(inner, dim, &mlp.pp("w2"))?,
            },
            attention_norms: [norm("attention_norm1")?, norm("attention_norm2")?],
            ffn_norms: [norm("ffn_norm1")?, norm("ffn_norm2")?],
            modulation: match timed {
                true => Some(linear(dim.min(ADALN_EMBED_DIM), 4 * dim, &modulation)?),
                false => None,
            },
        })
    }

    /// `x` one block on, at positions with `cos` and `sin`. A timed block
    /// needs the `time`.
    pub fn forward(
        &self,
        x: &Tensor,
        cos: &Tensor,
        sin: &Tensor,
        time: Option<&Tensor>,
    ) -> Result<Tensor> {
        let scales = match (&self.modulation, time) {
            (Some(modulation), Some(time)) => {
                let all = time.apply(modulation)?.unsqueeze(1)?;
                Some(all.chunk(4, D::Minus1)?)
            }
            (Some(_), None) => candle_core::bail!("a timed block needs the time"),
            (None, _) => None,
        };
        let part = |x: &Tensor,
                    norms: &[RmsNorm; 2],
                    at: usize,
                    inner: &dyn Fn(&Tensor) -> Result<Tensor>| {
            let inside = norms[0].forward(x)?;
            match &scales {
                Some(scales) => {
                    let inside = inside.broadcast_mul(&(&scales[at] + 1.0)?)?;
                    let made = norms[1].forward(&inner(&inside)?)?;
                    x + scales[at + 1].tanh()?.broadcast_mul(&made)?
                }
                None => x + norms[1].forward(&inner(&inside)?)?,
            }
        };
        let x = part(x, &self.attention_norms, 0, &|x| self.attend(x, cos, sin))?;
        part(&x, &self.ffn_norms, 2, &|x| self.feed_forward.forward(x))
    }

    fn attend(&self, x: &Tensor, cos: &Tensor, sin: &Tensor) -> Result<Tensor> {
        let (one, tokens, dim) = x.dims3()?;
        let head = dim / self.heads;
        let all = x.apply(&self.qkv)?;
        let part = |at: usize| {
            let part = all.narrow(D::Minus1, at * dim, dim)?;
            part.contiguous()?.reshape((one, tokens, self.heads, head))
        };
        let turned = |x: &Tensor| apply_rotary_emb(x, cos, sin)?.transpose(1, 2)?.contiguous();
        let q = turned(&self.q_norm.forward(&part(0)?)?)?;
        let k = turned(&self.k_norm.forward(&part(1)?)?)?;
        let v = part(2)?.transpose(1, 2)?.contiguous()?;
        let scale = 1.0 / (head as f64).sqrt();
        let seen = if x.device().is_metal() {
            candle_nn::ops::sdpa(&q, &k, &v, None, false, scale as f32, 1.0)?
        } else {
            attention(&q, &k, &v, scale, None)?
        };
        seen.transpose(1, 2)?
            .reshape((one, tokens, dim))?
            .apply(&self.out)
    }
}

/// Qwen3 up to the output of its last layer but one, which is what Z-Image
/// reads. The last layer and the norm after it aren't loaded.
#[derive(Debug, Clone)]
pub(super) struct TextEncoder {
    words: Arc<QTensor>,
    layers: Vec<Layer>,
    cos: Tensor,
    sin: Tensor,
    device: Device,
}

#[derive(Debug, Clone)]
struct Layer {
    q: Linear,
    k: Linear,
    v: Linear,
    out: Linear,
    q_norm: RmsNorm,
    k_norm: RmsNorm,
    heads: usize,
    key_heads: usize,
    feed_forward: FeedForward,
    attention_norm: RmsNorm,
    ffn_norm: RmsNorm,
}

impl TextEncoder {
    pub fn new(config: &TextEncoderConfig, weights: &Gguf) -> Result<TextEncoder> {
        let layers = 0..config.num_hidden_layers - 1;
        let layers = layers.map(|layer| Layer::new(config, &weights.pp("blk").pp(layer)));
        let device = weights.device().clone();
        let turns = (0..config.head_dim).step_by(2).map(|i| {
            let share = i as f64 / config.head_dim as f64;
            1.0 / config.rope_theta.powf(share) as f32
        });
        let turns = Tensor::from_iter(turns, &device)?.unsqueeze(0)?;
        let positions = Tensor::arange(0u32, config.max_position_embeddings as u32, &device)?;
        let positions = positions.to_dtype(DType::F32)?.unsqueeze(1)?;
        let angles = positions.matmul(&turns)?;
        Ok(TextEncoder {
            words: weights.get((config.vocab_size, config.hidden_size), "token_embd.weight")?,
            layers: layers.collect::<Result<_>>()?,
            cos: angles.cos()?,
            sin: angles.sin()?,
            device,
        })
    }

    /// What it makes of `tokens`: 1 × tokens × features.
    pub fn forward(&self, tokens: &Tensor) -> Result<Tensor> {
        let count = tokens.dim(1)?;
        let mask = build_additive_causal_mask(count, 0, None, &self.device, DType::F32)?;
        let mut x = self.words.embedding(tokens)?;
        for layer in &self.layers {
            x = layer.forward(&x, &self.cos, &self.sin, &mask)?;
        }
        Ok(x)
    }
}

impl Layer {
    fn new(config: &TextEncoderConfig, weights: &Gguf) -> Result<Layer> {
        let TextEncoderConfig {
            hidden_size: size,
            intermediate_size: inner,
            num_attention_heads: heads,
            num_key_value_heads: key_heads,
            head_dim: head,
            ..
        } = *config;
        let linear = |from, to, name| linear_no_bias(from, to, &weights.pp(name));
        let norm = |size, name| rms_norm(size, config.rms_norm_eps, &weights.pp(name));
        Ok(Layer {
            q: linear(size, heads * head, "attn_q")?,
            k: linear(size, key_heads * head, "attn_k")?,
            v: linear(size, key_heads * head, "attn_v")?,
            out: linear(heads * head, size, "attn_output")?,
            q_norm: norm(head, "attn_q_norm")?,
            k_norm: norm(head, "attn_k_norm")?,
            heads,
            key_heads,
            feed_forward: FeedForward {
                gate: linear(size, inner, "ffn_gate")?,
                up: linear(size, inner, "ffn_up")?,
                down: linear(inner, size, "ffn_down")?,
            },
            attention_norm: norm(size, "attn_norm")?,
            ffn_norm: norm(size, "ffn_norm")?,
        })
    }

    fn forward(&self, x: &Tensor, cos: &Tensor, sin: &Tensor, mask: &Tensor) -> Result<Tensor> {
        let seen = self.attend(&self.attention_norm.forward(x)?, cos, sin, mask)?;
        let x = (x + seen)?;
        let made = self.ffn_norm.forward(&x)?.apply(&self.feed_forward)?;
        x + made
    }

    fn attend(&self, x: &Tensor, cos: &Tensor, sin: &Tensor, mask: &Tensor) -> Result<Tensor> {
        let (one, tokens, _) = x.dims3()?;
        // As one × heads × tokens × the numbers of a head.
        let split = |all: Tensor, heads: usize, norm: Option<&RmsNorm>| {
            let all = all.reshape((one, tokens, heads, ()))?;
            let all = match norm {
                Some(norm) => norm.forward(&all)?,
                None => all,
            };
            all.transpose(1, 2)?.contiguous()
        };
        let q = split(x.apply(&self.q)?, self.heads, Some(&self.q_norm))?;
        let k = split(x.apply(&self.k)?, self.key_heads, Some(&self.k_norm))?;
        let v = split(x.apply(&self.v)?, self.key_heads, None)?;
        let cos = cos.narrow(0, 0, tokens)?;
        let sin = sin.narrow(0, 0, tokens)?;
        let q = candle_nn::rotary_emb::rope(&q, &cos, &sin)?;
        let k = candle_nn::rotary_emb::rope(&k, &cos, &sin)?;
        let each = self.heads / self.key_heads;
        let k = repeat_kv(k, each)?.contiguous()?;
        let v = repeat_kv(v, each)?.contiguous()?;
        let scale = 1.0 / (q.dim(D::Minus1)? as f64).sqrt();
        attention(&q, &k, &v, scale, Some(mask))?
            .transpose(1, 2)?
            .reshape((one, tokens, ()))?
            .apply(&self.out)
    }
}
