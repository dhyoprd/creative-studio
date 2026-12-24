//! Depth Anything V2's network: a DINOv2 vision transformer whose features
//! at four depths a DPT head fuses into one picture of depth. It reads the
//! tensors of the publisher's `transformers` build by their own names.
//!
//! It is put together from candle's layers. `candle-transformers` has the
//! same network, but only for square pictures, enlarges by repeating pixels
//! where the publisher's code interpolates, and can't be stopped on its way.
//! This one keeps to the publisher's: `reference/depth_anything_v2.py`
//! compares the two.

use candle_core::{D, Device, IndexOp, Tensor};
use candle_nn::{
    Conv2d, Conv2dConfig, ConvTranspose2d, ConvTranspose2dConfig, LayerNorm, Linear, Module,
    VarBuilder, conv_transpose2d, conv2d, conv2d_no_bias, layer_norm, linear, ops,
};

/// The side of the square patches it cuts a picture into, in pixels.
pub(crate) const PATCH: usize = 14;

/// The sizes that tell one of its builds from another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Shape {
    /// The features of each patch.
    pub features: usize,
    pub heads: usize,
    pub blocks: usize,
    /// After which blocks, counted from 1, the head taps the transformer.
    pub taps: [usize; 4],
    /// The channels each tap is projected to.
    pub taps_to: [usize; 4],
    /// The channels the taps are fused in.
    pub fused: usize,
    /// The channels of the last layer but one.
    pub last: usize,
    /// How many patches the pictures it was trained on have a side.
    pub grid: usize,
}

impl Shape {
    /// Depth Anything V2-Small's, from its `config.json`.
    pub const SMALL: Shape = Shape {
        features: 384,
        heads: 6,
        blocks: 12,
        taps: [3, 6, 9, 12],
        taps_to: [48, 96, 192, 384],
        fused: 64,
        last: 32,
        grid: 37,
    };

    /// How many steps [`DepthAnything::depth`] takes.
    pub fn steps(&self) -> usize {
        self.blocks + self.taps.len() + 1
    }
}

/// Why there is no depth.
#[derive(Debug)]
pub(crate) enum Stopped {
    /// Whoever hears of the steps wanted no more of them.
    Cancelled,
    Failed(candle_core::Error),
}

impl From<candle_core::Error> for Stopped {
    fn from(error: candle_core::Error) -> Stopped {
        Stopped::Failed(error)
    }
}

/// The network with its weights.
pub(crate) struct DepthAnything {
    shape: Shape,
    patches: Conv2d,
    class: Tensor,
    positions: Tensor,
    blocks: Vec<Block>,
    norm: LayerNorm,
    taps: Vec<Tap>,
    fusions: Vec<Fusion>,
    narrow: Conv2d,
    refine: Conv2d,
    flatten: Conv2d,
}

impl DepthAnything {
    pub fn new(shape: Shape, weights: &VarBuilder<'_>) -> candle_core::Result<DepthAnything> {
        let Shape {
            features,
            fused,
            last,
            grid,
            ..
        } = shape;
        let backbone = weights.pp("backbone");
        let embeddings = backbone.pp("embeddings");
        let (neck, head) = (weights.pp("neck"), weights.pp("head"));
        let patches = Conv2dConfig {
            stride: PATCH,
            ..Default::default()
        };
        let blocks = backbone.pp("encoder.layer");
        let taps = shape.taps_to.iter().enumerate();
        // The first to run fuses the last tap, with nothing before it.
        let fusions = (0..shape.taps.len()).map(|i| {
            let at = neck.pp("fusion_stage.layers").pp(i);
            Fusion::new(fused, i > 0, &at)
        });
        Ok(DepthAnything {
            shape,
            patches: conv2d(
                3,
                features,
                PATCH,
                patches,
                embeddings.pp("patch_embeddings.projection"),
            )?,
            class: embeddings.get((1, 1, features), "cls_token")?,
            positions: embeddings.get((1, 1 + grid * grid, features), "position_embeddings")?,
            blocks: (0..shape.blocks)
                .map(|i| Block::new(&shape, &blocks.pp(i)))
                .collect::<Result<_, _>>()?,
            norm: layer_norm(features, EPSILON, backbone.pp("layernorm"))?,
            taps: taps
                .map(|(i, &channels)| Tap::new(i, channels, &shape, &neck))
                .collect::<Result<_, _>>()?,
            fusions: fusions.collect::<Result<_, _>>()?,
            narrow: conv2d(fused, fused / 2, 3, same_size(), head.pp("conv1"))?,
            refine: conv2d(fused / 2, last, 3, same_size(), head.pp("conv2"))?,
            flatten: conv2d(last, 1, 1, Conv2dConfig::default(), head.pp("conv3"))?,
        })
    }

    /// The depth of each pixel of `picture`, which is 1 × 3 × height × width
    /// and a whole number of patches high and wide: at least 0, with no unit
    /// and no upper end, and greater the nearer it is. It calls `step` after
    /// each of [`Shape::steps`], and stops with its error.
    pub fn depth(
        &self,
        picture: &Tensor,
        mut step: impl FnMut() -> Result<(), Stopped>,
    ) -> Result<Tensor, Stopped> {
        let (_, _, height, width) = picture.dims4()?;
        let (rows, columns) = (height / PATCH, width / PATCH);
        let patches = self.patches.forward(picture)?.flatten_from(2)?;
        let mut xs = Tensor::cat(&[&self.class, &patches.transpose(1, 2)?], 1)?;
        xs = (xs + self.positions(rows, columns)?)?;

        let mut taps = Vec::new();
        for (block, count) in self.blocks.iter().zip(1..) {
            xs = block.forward(&xs)?;
            if let Some(tap) = self.shape.taps.iter().position(|&tap| tap == count) {
                let seen = self.norm.forward(&xs)?.i((.., 1..))?;
                let seen = seen.transpose(1, 2)?.contiguous()?;
                let seen = seen.reshape((1, self.shape.features, rows, columns))?;
                taps.push(self.taps[tap].forward(&seen)?);
            }
            step()?;
        }

        let mut fused: Option<Tensor> = None;
        for (i, fusion) in self.fusions.iter().enumerate() {
            let tap = &taps[taps.len() - 1 - i];
            // To the size of the next one, and twice its own at the end.
            let (height, width) = match taps.iter().rev().nth(i + 1) {
                Some(next) => (next.dim(2)?, next.dim(3)?),
                None => (2 * tap.dim(2)?, 2 * tap.dim(3)?),
            };
            fused = Some(fusion.forward(fused.as_ref(), tap, height, width)?);
            step()?;
        }
        let fused = fused.expect("a Shape has taps");

        let depth = self.narrow.forward(&fused)?;
        let depth = depth.upsample_bilinear2d(height, width, true)?;
        let depth = self.refine.forward(&depth)?.relu()?;
        let depth = self.flatten.forward(&depth)?.relu()?;
        step()?;
        Ok(depth)
    }

    /// What tells the patches of a picture of `rows` × `columns` where they
    /// are: what was learnt for a square one, stretched to it.
    fn positions(&self, rows: usize, columns: usize) -> candle_core::Result<Tensor> {
        let grid = self.shape.grid;
        if (rows, columns) == (grid, grid) {
            return Ok(self.positions.clone());
        }
        let learnt = self.positions.i((0, 1..))?.t()?.contiguous()?;
        let learnt = learnt.reshape((self.shape.features, grid, grid))?;
        let patches = resize(&learnt, rows, columns)?.flatten_from(1)?;
        let patches = patches.t()?.unsqueeze(0)?;
        Tensor::cat(&[&self.positions.i((.., ..1))?, &patches], 1)
    }
}

/// What keeps its layer norms from dividing by 0.
const EPSILON: f64 = 1e-6;

/// A 3 × 3 convolution that keeps a picture's size.
fn same_size() -> Conv2dConfig {
    Conv2dConfig {
        padding: 1,
        ..Default::default()
    }
}

/// One block of the transformer: every patch looks at all of them, then each
/// thinks by itself.
struct Block {
    heads: usize,
    norm1: LayerNorm,
    query: Linear,
    key: Linear,
    value: Linear,
    attended: Linear,
    scale1: Tensor,
    norm2: LayerNorm,
    widen: Linear,
    narrow: Linear,
    scale2: Tensor,
}

impl Block {
    fn new(shape: &Shape, weights: &VarBuilder<'_>) -> candle_core::Result<Block> {
        let size = shape.features;
        let attention = weights.pp("attention.attention");
        Ok(Block {
            heads: shape.heads,
            norm1: layer_norm(size, EPSILON, weights.pp("norm1"))?,
            query: linear(size, size, attention.pp("query"))?,
            key: linear(size, size, attention.pp("key"))?,
            value: linear(size, size, attention.pp("value"))?,
            attended: linear(size, size, weights.pp("attention.output.dense"))?,
            scale1: weights.get(size, "layer_scale1.lambda1")?,
            norm2: layer_norm(size, EPSILON, weights.pp("norm2"))?,
            widen: linear(size, 4 * size, weights.pp("mlp.fc1"))?,
            narrow: linear(4 * size, size, weights.pp("mlp.fc2"))?,
            scale2: weights.get(size, "layer_scale2.lambda1")?,
        })
    }

    fn forward(&self, xs: &Tensor) -> candle_core::Result<Tensor> {
        let attended = self.attend(&self.norm1.forward(xs)?)?;
        let xs = (xs + attended.broadcast_mul(&self.scale1)?)?;
        let thought = self.widen.forward(&self.norm2.forward(&xs)?)?;
        let thought = self.narrow.forward(&thought.gelu_erf()?)?;
        &xs + thought.broadcast_mul(&self.scale2)?
    }

    fn attend(&self, xs: &Tensor) -> candle_core::Result<Tensor> {
        let (batch, patches, features) = xs.dims3()?;
        let size = features / self.heads;
        let split = |of: &Linear| {
            of.forward(xs)?
                .reshape((batch, patches, self.heads, size))?
                .transpose(1, 2)?
                .contiguous()
        };
        let (query, key, value) = (split(&self.query)?, split(&self.key)?, split(&self.value)?);
        let query = (query / (size as f64).sqrt())?;
        let looks = ops::softmax_last_dim(&query.matmul(&key.transpose(D::Minus2, D::Minus1)?)?)?;
        let seen = looks.matmul(&value)?.transpose(1, 2)?;
        let seen = seen.reshape((batch, patches, features))?;
        self.attended.forward(&seen)
    }
}

/// Brings one tap of the transformer to the size of its level of the head's
/// pyramid: 4, 2, 1 and ½ pixels for each patch.
struct Tap {
    project: Conv2d,
    scale: Scale,
    fuse: Conv2d,
}

enum Scale {
    Up(ConvTranspose2d),
    Keep,
    Halve(Conv2d),
}

impl Tap {
    fn new(
        level: usize,
        channels: usize,
        shape: &Shape,
        neck: &VarBuilder<'_>,
    ) -> candle_core::Result<Tap> {
        let weights = neck.pp("reassemble_stage.layers").pp(level);
        let up = |times: usize| {
            let config = ConvTranspose2dConfig {
                stride: times,
                ..Default::default()
            };
            conv_transpose2d(channels, channels, times, config, weights.pp("resize")).map(Scale::Up)
        };
        let project = weights.pp("projection");
        Ok(Tap {
            project: conv2d(
                shape.features,
                channels,
                1,
                Conv2dConfig::default(),
                project,
            )?,
            scale: match level {
                0 => up(4)?,
                1 => up(2)?,
                2 => Scale::Keep,
                _ => {
                    let half = Conv2dConfig {
                        stride: 2,
                        ..same_size()
                    };
                    Scale::Halve(conv2d(channels, channels, 3, half, weights.pp("resize"))?)
                }
            },
            fuse: conv2d_no_bias(
                channels,
                shape.fused,
                3,
                same_size(),
                neck.pp("convs").pp(level),
            )?,
        })
    }

    fn forward(&self, xs: &Tensor) -> candle_core::Result<Tensor> {
        let xs = self.project.forward(xs)?;
        let xs = match &self.scale {
            Scale::Up(up) => up.forward(&xs)?,
            Scale::Keep => xs,
            Scale::Halve(halve) => halve.forward(&xs)?,
        };
        self.fuse.forward(&xs)
    }
}

/// Adds one level of the pyramid to what the smaller ones came to.
struct Fusion {
    /// None in the first, whose weights the file has but nothing uses.
    level: Option<Residual>,
    refine: Residual,
    project: Conv2d,
}

impl Fusion {
    fn new(
        channels: usize,
        has_smaller: bool,
        weights: &VarBuilder<'_>,
    ) -> candle_core::Result<Fusion> {
        let residual = |name: &str| Residual::new(channels, &weights.pp(name));
        Ok(Fusion {
            level: has_smaller
                .then(|| residual("residual_layer1"))
                .transpose()?,
            refine: residual("residual_layer2")?,
            project: conv2d(
                channels,
                channels,
                1,
                Conv2dConfig::default(),
                weights.pp("projection"),
            )?,
        })
    }

    /// `level` and what was fused of the `smaller` ones, `height` × `width`.
    fn forward(
        &self,
        smaller: Option<&Tensor>,
        level: &Tensor,
        height: usize,
        width: usize,
    ) -> candle_core::Result<Tensor> {
        let fused = match (smaller, &self.level) {
            (Some(smaller), Some(residual)) => (smaller + residual.forward(level)?)?,
            _ => level.clone(),
        };
        let fused = self.refine.forward(&fused)?;
        let fused = fused.upsample_bilinear2d(height, width, true)?;
        self.project.forward(&fused)
    }
}

/// Two convolutions whose result is added to what they were given.
struct Residual {
    first: Conv2d,
    second: Conv2d,
}

impl Residual {
    fn new(channels: usize, weights: &VarBuilder<'_>) -> candle_core::Result<Residual> {
        let conv = |name: &str| conv2d(channels, channels, 3, same_size(), weights.pp(name));
        Ok(Residual {
            first: conv("convolution1")?,
            second: conv("convolution2")?,
        })
    }

    fn forward(&self, xs: &Tensor) -> candle_core::Result<Tensor> {
        let change = self.first.forward(&xs.relu()?)?;
        xs + self.second.forward(&change.relu()?)?
    }
}

/// `picture`, which is channels × height × width, resized to `height` ×
/// `width` by cubic interpolation as PyTorch does it: pixels are areas, and
/// shrinking skips some. It is a product with one matrix for each side.
pub(crate) fn resize(picture: &Tensor, height: usize, width: usize) -> candle_core::Result<Tensor> {
    let (_, from_height, from_width) = picture.dims3()?;
    let (rows, columns) = (cubic(from_height, height)?, cubic(from_width, width)?);
    rows.broadcast_matmul(picture)?
        .broadcast_matmul(&columns.t()?)
}

/// The `to` × `from` matrix that resizes one side of a picture.
fn cubic(from: usize, to: usize) -> candle_core::Result<Tensor> {
    /// PyTorch's and OpenCV's choice of the cubic kernel's one free number.
    const A: f64 = -0.75;
    let near = |x: f64| ((A + 2.0) * x - (A + 3.0)) * x * x + 1.0;
    let far = |x: f64| ((A * x - 5.0 * A) * x + 8.0 * A) * x - 4.0 * A;
    let mut weights = vec![0f32; to * from];
    for (i, row) in weights.chunks_exact_mut(from).enumerate() {
        let at = (i as f64 + 0.5) * from as f64 / to as f64 - 0.5;
        let past = at - at.floor();
        let shares = [
            far(1.0 + past),
            near(past),
            near(1.0 - past),
            far(2.0 - past),
        ];
        for (share, offset) in shares.into_iter().zip(-1..) {
            // Beyond the edge the picture goes on as it ends.
            let pixel = (at.floor() as i64 + offset).clamp(0, from as i64 - 1);
            row[pixel as usize] += share as f32;
        }
    }
    Tensor::from_vec(weights, (to, from), &Device::Cpu)
}
