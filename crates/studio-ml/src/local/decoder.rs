//! The decoder of Z-Image's variational autoencoder, as `candle-transformers`
//! has it but for the memory it takes.
//!
//! candle computes a convolution of 3 × 3 from a copy of its input with nine
//! numbers for each, and on Metal rounds that up to a power of two: for a
//! picture of 1280 × 720 it is 4 GiB in one piece. Here a convolution is made
//! a strip of rows at a time, each with the rows next to it that it looks at.
//! That is the same arithmetic. Everything else still sees the whole picture:
//! a norm's mean is over all of it, and in the middle each place looks at
//! every other. What a layer no longer needs is let go before the next step,
//! as at full size each of candle's copies in 32 bits is 1 GiB.

use candle_core::{DType, Module, Result, Tensor};
use candle_nn::{Conv2d, Conv2dConfig, Linear, VarBuilder, linear};
use candle_transformers::models::z_image::vae::VaeConfig;

/// The most bytes that candle's copy of a strip takes. A power of two, so that
/// rounding up wastes nothing.
const STRIP: usize = 1 << 28;

/// A convolution that keeps the size of its input.
#[derive(Debug, Clone)]
struct Conv {
    inner: Conv2d,
    /// The most bytes of a strip's copy.
    strip: usize,
}

impl Conv {
    /// One that looks at `side` × `side` numbers.
    fn new(
        (from, to): (usize, usize),
        side: usize,
        strip: usize,
        weights: VarBuilder<'_>,
    ) -> Result<Conv> {
        let config = Conv2dConfig {
            padding: side / 2,
            ..Conv2dConfig::default()
        };
        Ok(Conv {
            inner: candle_nn::conv2d(from, to, side, config, weights)?,
            strip,
        })
    }
}

impl Module for Conv {
    fn forward(&self, x: &Tensor) -> Result<Tensor> {
        let (one, channels, height, width) = x.dims4()?;
        let (to, _, side, _) = self.inner.weight().dims4()?;
        let row = side * side * channels * width * x.dtype().size_in_bytes();
        // How many rows it looks at above and below its own.
        let around = side / 2;
        let rows = (self.strip / row).saturating_sub(2 * around).max(1);
        if rows >= height {
            return x.apply(&self.inner);
        }
        let all = Tensor::zeros((one, to, height, width), x.dtype(), x.device())?;
        for first in (0..height).step_by(rows) {
            let end = (first + rows).min(height);
            let (from, until) = (first.saturating_sub(around), (end + around).min(height));
            let strip = x.narrow(2, from, until - from)?.apply(&self.inner)?;
            // candle put zeros around the strip too. The rows that were made
            // of those are left out, but at the edges of the picture.
            let strip = strip.narrow(2, first - from, end - first)?;
            all.slice_set(&strip.contiguous()?, 2, first)?;
        }
        Ok(all)
    }
}

/// candle's `GroupNorm`, step by step the same, but without keeping every step
/// until the last is done.
#[derive(Debug, Clone)]
struct Norm {
    groups: usize,
    weight: Tensor,
    bias: Tensor,
}

impl Norm {
    fn new(groups: usize, channels: usize, weights: VarBuilder<'_>) -> Result<Norm> {
        // As one number for each channel of a picture.
        let get = |name| weights.get(channels, name)?.reshape((1, channels, 1, 1));
        Ok(Norm {
            groups,
            weight: get("weight")?,
            bias: get("bias")?,
        })
    }
}

impl Module for Norm {
    fn forward(&self, picture: &Tensor) -> Result<Tensor> {
        let (one, channels, height, width) = picture.dims4()?;
        let of_group = channels / self.groups * height * width;
        // 16 bits are too few for sums over a picture.
        let mut x = picture
            .reshape((one, self.groups, of_group))?
            .to_dtype(DType::F32)?;
        let mean = (x.sum_keepdim(2)? / of_group as f64)?;
        x = x.broadcast_sub(&mean)?;
        let spread = (x.sqr()?.sum_keepdim(2)? / of_group as f64)?;
        x = x.broadcast_div(&(spread + EPS)?.sqrt()?)?;
        x = x.to_dtype(picture.dtype())?.reshape(picture.shape())?;
        x = x.broadcast_mul(&self.weight)?;
        x.broadcast_add(&self.bias)
    }
}

#[derive(Debug, Clone)]
struct Resnet {
    norms: [Norm; 2],
    convs: [Conv; 2],
    shortcut: Option<Conv>,
}

impl Resnet {
    fn new(
        (from, to): (usize, usize),
        groups: usize,
        strip: usize,
        weights: VarBuilder<'_>,
    ) -> Result<Resnet> {
        Ok(Resnet {
            norms: [
                Norm::new(groups, from, weights.pp("norm1"))?,
                Norm::new(groups, to, weights.pp("norm2"))?,
            ],
            convs: [
                Conv::new((from, to), 3, strip, weights.pp("conv1"))?,
                Conv::new((to, to), 3, strip, weights.pp("conv2"))?,
            ],
            shortcut: match from == to {
                true => None,
                false => Some(Conv::new(
                    (from, to),
                    1,
                    strip,
                    weights.pp("conv_shortcut"),
                )?),
            },
        })
    }
}

impl Module for Resnet {
    fn forward(&self, x: &Tensor) -> Result<Tensor> {
        let mut made = x.clone();
        for (norm, conv) in self.norms.iter().zip(&self.convs) {
            made = made.apply(norm)?;
            made = made.silu()?;
            made = made.apply(conv)?;
        }
        match &self.shortcut {
            Some(shortcut) => x.apply(shortcut)? + made,
            None => x + made,
        }
    }
}

/// Every place of the picture looks at every other.
#[derive(Debug, Clone)]
struct Attention {
    norm: Norm,
    q: Linear,
    k: Linear,
    v: Linear,
    out: Linear,
}

impl Attention {
    fn new(channels: usize, groups: usize, weights: VarBuilder<'_>) -> Result<Attention> {
        let linear = |weights| linear(channels, channels, weights);
        Ok(Attention {
            norm: Norm::new(groups, channels, weights.pp("group_norm"))?,
            q: linear(weights.pp("to_q"))?,
            k: linear(weights.pp("to_k"))?,
            v: linear(weights.pp("to_v"))?,
            out: linear(weights.pp("to_out").pp(0))?,
        })
    }
}

impl Module for Attention {
    fn forward(&self, x: &Tensor) -> Result<Tensor> {
        let (one, channels, height, width) = x.dims4()?;
        let places = x.apply(&self.norm)?.flatten_from(2)?;
        let places = places.transpose(1, 2)?.contiguous()?;
        let (q, k) = (places.apply(&self.q)?, places.apply(&self.k)?);
        let looks = (q.matmul(&k.t()?)? * (1.0 / (channels as f64).sqrt()))?;
        let looks = candle_nn::ops::softmax_last_dim(&looks)?;
        let seen = looks.matmul(&places.apply(&self.v)?)?.apply(&self.out)?;
        x + seen
            .transpose(1, 2)?
            .reshape((one, channels, height, width))?
    }
}

/// Some blocks, after which the picture may get twice as large.
#[derive(Debug, Clone)]
struct Up {
    resnets: Vec<Resnet>,
    larger: Option<Conv>,
}

impl Up {
    /// It takes the picture, so that nobody keeps it.
    fn forward(&self, mut x: Tensor) -> Result<Tensor> {
        for resnet in &self.resnets {
            x = x.apply(resnet)?;
        }
        match &self.larger {
            Some(conv) => {
                let (_, _, height, width) = x.dims4()?;
                x = x.upsample_nearest2d(height * 2, width * 2)?;
                x.apply(conv)
            }
            None => Ok(x),
        }
    }
}

const EPS: f64 = 1e-6;

#[derive(Debug, Clone)]
pub(super) struct Decoder {
    first: Conv,
    middle: (Resnet, Attention, Resnet),
    ups: Vec<Up>,
    norm: Norm,
    last: Conv,
}

impl Decoder {
    /// With the names of `diffusers`' files.
    pub fn new(config: &VaeConfig, weights: VarBuilder<'_>) -> Result<Decoder> {
        Decoder::in_strips(config, STRIP, weights)
    }

    /// One whose convolutions copy at most about `strip` bytes at a time.
    fn in_strips(config: &VaeConfig, strip: usize, weights: VarBuilder<'_>) -> Result<Decoder> {
        let groups = config.norm_num_groups;
        let channels: Vec<usize> = config.block_out_channels.iter().rev().copied().collect();
        let (widest, narrowest) = (channels[0], channels[channels.len() - 1]);
        let middle = weights.pp("mid_block");
        let resnet = |i: usize| {
            let weights = middle.pp("resnets").pp(i);
            Resnet::new((widest, widest), groups, strip, weights)
        };
        let conv = |channels, name| Conv::new(channels, 3, strip, weights.pp(name));
        let mut from = widest;
        let ups = channels.iter().enumerate().map(|(i, &to)| {
            let weights = weights.pp("up_blocks").pp(i);
            // One more than the encoder has in a block.
            let resnets = (0..=config.layers_per_block).map(|i| {
                let from = std::mem::replace(&mut from, to);
                Resnet::new((from, to), groups, strip, weights.pp("resnets").pp(i))
            });
            Ok(Up {
                resnets: resnets.collect::<Result<_>>()?,
                larger: match i + 1 < channels.len() {
                    true => {
                        let weights = weights.pp("upsamplers").pp(0).pp("conv");
                        Some(Conv::new((to, to), 3, strip, weights)?)
                    }
                    false => None,
                },
            })
        });
        Ok(Decoder {
            ups: ups.collect::<Result<_>>()?,
            first: conv((config.latent_channels, widest), "conv_in")?,
            middle: (
                resnet(0)?,
                Attention::new(widest, groups, middle.pp("attentions").pp(0))?,
                resnet(1)?,
            ),
            norm: Norm::new(groups, narrowest, weights.pp("conv_norm_out"))?,
            last: conv((narrowest, config.out_channels), "conv_out")?,
        })
    }
}

impl Module for Decoder {
    fn forward(&self, x: &Tensor) -> Result<Tensor> {
        let (before, attention, after) = &self.middle;
        let mut x = x.apply(&self.first)?.apply(before)?;
        x = x.apply(attention)?.apply(after)?;
        for up in &self.ups {
            x = up.forward(x)?;
        }
        x = x.apply(&self.norm)?;
        x = x.silu()?;
        x.apply(&self.last)
    }
}

#[cfg(all(test, feature = "test-provider"))]
mod tests {
    use candle_core::{D, DType, Device};
    use candle_transformers::models::z_image::vae;
    use studio_core::CancelSignal;

    use super::*;
    use crate::local::tensors::TensorFiles;
    use crate::weights::fixtures;

    fn weights(device: &Device, dtype: DType) -> VarBuilder<'static> {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), fixtures::bytes("vae.safetensors")).unwrap();
        let files = TensorFiles::open([file.path()].into_iter(), CancelSignal::default());
        // It is all read here, before the file goes.
        let files = files.unwrap().weights(dtype, device);
        let names = fixtures::z_image::decoder_names();
        let read = names.map(|name| {
            let tensor = files.get_unchecked(&name).unwrap();
            (name, tensor)
        });
        VarBuilder::from_tensors(read.collect(), dtype, device)
    }

    fn latent(device: &Device, dtype: DType, high: usize, wide: usize) -> Tensor {
        let noise = crate::local::noise(3, (4, high, wide)).unwrap();
        noise.to_device(device).unwrap().to_dtype(dtype).unwrap()
    }

    fn numbers(tensor: &Tensor) -> Vec<f32> {
        let tensor = tensor.to_dtype(DType::F32).unwrap().flatten_all().unwrap();
        tensor.to_vec1().unwrap()
    }

    /// Fails if a number of `b` is more than `units` from that of `a`. A unit is
    /// how much the largest number of `a` changes with the last bit that `dtype`
    /// has for it, at most.
    fn assert_near(a: &[f32], b: &[f32], dtype: DType, units: f32, what: &str) {
        assert_eq!(a.len(), b.len());
        let unit = match dtype {
            DType::F32 => f32::EPSILON,
            DType::BF16 => 2f32.powi(-7),
            other => panic!("{other:?} isn't computed in"),
        };
        let off = a.iter().zip(b).map(|(a, b)| (a - b).abs());
        let largest = a.iter().fold(0.0, |most: f32, a| most.max(a.abs()));
        let off = off.fold(0.0, f32::max) / (largest * unit);
        assert!(off <= units, "{what} in {dtype:?}: {off} units off");
    }

    /// What decoding in one go makes, and what it makes in strips of a few
    /// rows, of a latent picture of each height.
    fn pairs(device: &Device, dtype: DType) -> Vec<(usize, Vec<f32>, Vec<f32>)> {
        let config = fixtures::z_image::shape().vae;
        let weights = weights(device, dtype);
        let whole = Decoder::new(&config, weights.pp("decoder")).unwrap();
        // Of the widest rows, 88 pixels of 8 channels, this is 5 at a time and
        // two around them, and more of the others.
        let strip = 7 * 9 * 8 * 88 * dtype.size_in_bytes();
        let cut = Decoder::in_strips(&config, strip, weights.pp("decoder")).unwrap();
        // 8 times these are 40, 56 and 72 rows, none of them whole strips.
        let heights = [5, 7, 9].into_iter();
        let pairs = heights.map(|high| {
            let latent = latent(device, dtype, high, 11);
            let made = [&whole, &cut].map(|decoder| latent.apply(decoder).unwrap());
            assert_eq!(made[1].dims(), [1, 3, high * 8, 88]);
            (high, numbers(&made[0]), numbers(&made[1]))
        });
        pairs.collect()
    }

    /// The picture in strips was the same bit for bit on an M4 (2026-12-24,
    /// candle 0.11.1), on its CPU and its GPU. Another processor may add the
    /// same products up in another order for a strip than for the whole, and
    /// so round otherwise. A picture goes through 25 convolutions one after
    /// the other, so it may be about a unit off for each of them.
    #[test]
    fn strips_make_the_same_picture_on_a_cpu() {
        for (high, whole, cut) in pairs(&Device::Cpu, DType::F32) {
            assert_near(&whole, &cut, DType::F32, 32.0, &format!("{high} rows"));
        }
    }

    /// In 32 bits as on a CPU. In bf16 that many units would say nothing, so it
    /// is held to 4, which is the 3 % that bf16 is allowed in `z_image.rs`.
    #[test]
    fn strips_make_the_same_picture_on_the_gpu_of_a_mac() {
        let Some(device) = crate::local::devices::metal_device() else {
            return;
        };
        for (dtype, units) in [(DType::F32, 32.0), (DType::BF16, 4.0)] {
            for (high, whole, cut) in pairs(&device, dtype) {
                assert_near(&whole, &cut, dtype, units, &format!("{high} rows"));
            }
        }
    }

    /// candle's own decoder does the same sums in one go.
    #[test]
    fn it_makes_the_picture_that_candles_decoder_makes() {
        let config = fixtures::z_image::shape().vae;
        let weights = weights(&Device::Cpu, DType::F32).pp("decoder");
        let latent = latent(&Device::Cpu, DType::F32, 5, 11);
        let theirs = latent.apply(&vae::Decoder::new(&config, weights.clone()).unwrap());
        let ours = latent.apply(&Decoder::new(&config, weights).unwrap());
        let (theirs, ours) = (numbers(&theirs.unwrap()), numbers(&ours.unwrap()));
        assert_near(&theirs, &ours, DType::F32, 32.0, "ours");
    }

    /// Every way to cut a few rows, down to one row at a time, and a last strip
    /// of a single row. It was the same bit for bit on an M4, and may be some
    /// units off elsewhere: each number is a sum of 36 products.
    #[test]
    fn a_convolution_is_the_same_however_it_is_cut() {
        let (device, dtype) = (Device::Cpu, DType::F32);
        let random = |shape: &[usize]| {
            let count = shape.iter().product::<usize>();
            let noise = crate::local::noise(5, (1, 1, count)).unwrap();
            noise.reshape(shape).unwrap()
        };
        let x = random(&[1, 4, 13, 9]);
        for side in [1, 3] {
            let conv = |strip| {
                let weights = [
                    ("weight".to_owned(), random(&[6, 4, side, side])),
                    ("bias".to_owned(), random(&[6])),
                ];
                let weights = VarBuilder::from_tensors(weights.into(), dtype, &device);
                Conv::new((4, 6), side, strip, weights).unwrap()
            };
            let row = side * side * 4 * 9 * 4;
            let whole = numbers(&x.apply(&conv(STRIP)).unwrap());
            for rows in 1..=16 {
                let cut = x.apply(&conv(rows * row)).unwrap();
                assert_eq!(cut.dim(D::Minus2).unwrap(), 13);
                let what = format!("{rows} rows of {side}");
                assert_near(&whole, &numbers(&cut), dtype, 8.0, &what);
            }
        }
    }
}
