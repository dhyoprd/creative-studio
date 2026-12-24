//! Z-Image-Turbo's network: a language Model that reads the prompt, a
//! transformer that takes the noise out of a small latent picture in a few
//! steps, and a decoder that makes pixels of it. It reads the tensors of the
//! publisher's files by their own names.
//!
//! It is put together from the blocks of `candle-transformers`, or from those
//! in `quantized.rs` if its weights are quantized. The decoder is our own, as
//! candle's takes far more memory. It does two things otherwise than the whole
//! Model of candle's, to end up where the publisher's code does
//! (`reference/z_image.py`):
//!
//! - The publisher fills the prompt and the picture up to multiples of 32
//!   tokens with a learnt filler that the rest looks at. candle hides the
//!   filler of the one and has none for the other.
//! - The publisher tells the transformer the time after the schedule was
//!   shifted. candle's scheduler tells it the time before, and its steps are
//!   a little off too.

use candle_core::{D, DType, Device, Tensor};
use candle_nn::{Linear, Module, RmsNorm, VarBuilder, linear, rms_norm};
use candle_transformers::models::z_image::text_encoder::{TextEncoderConfig, ZImageTextEncoder};
use candle_transformers::models::z_image::transformer::{
    ADALN_EMBED_DIM, Config, FinalLayer, RopeEmbedder, SEQ_MULTI_OF, TimestepEmbedder,
    ZImageTransformerBlock, create_coordinate_grid, patchify, unpatchify,
};
use candle_transformers::models::z_image::vae::VaeConfig;
use rand_chacha::ChaCha20Rng;
use rand_chacha::rand_core::SeedableRng;
use rand_distr::{Distribution, StandardNormal};

use super::decoder::Decoder;
use super::gguf::Gguf;
use super::{Stopped, quantized};

/// How many pixels a side one number of a latent picture stands for.
pub(crate) const LATENT: usize = 8;
/// How many a side one token of the transformer does: the sides of a picture
/// are multiples of it.
pub(crate) const TOKEN: usize = 2 * LATENT;
/// The most tokens of a prompt that are read, as in the publisher's pipeline.
const LONGEST_PROMPT: usize = 512;
/// The steps the Model was distilled to.
pub(crate) const STEPS: usize = 8;
/// How far the schedule leans towards much noise: `scheduler_config.json`.
const SHIFT: f64 = 3.0;

/// The sizes that tell one build of the network from another.
#[derive(Debug, Clone)]
pub(crate) struct Shape {
    pub text: TextEncoderConfig,
    pub transformer: Config,
    pub vae: VaeConfig,
}

impl Shape {
    /// Z-Image-Turbo's, from its `config.json` files.
    pub fn turbo() -> Shape {
        Shape {
            text: TextEncoderConfig {
                // No prompt is longer, and the table of positions is this long.
                max_position_embeddings: LONGEST_PROMPT,
                ..TextEncoderConfig::z_image()
            },
            transformer: Config::z_image_turbo(),
            vae: VaeConfig::z_image(),
        }
    }

    /// How many steps [`Transformer::velocity`] takes.
    pub fn blocks(&self) -> usize {
        self.transformer.n_refiner_layers + self.transformer.n_layers
    }
}

/// `prompt` as the Model was taught to be asked, which is what
/// `tokenizer_config.json`'s template makes of one message.
pub(crate) fn asked(prompt: &str) -> String {
    format!("<|im_start|>user\n{prompt}<|im_end|>\n<|im_start|>assistant\n")
}

/// The first of `tokens`, as many as the Model reads.
pub(crate) fn read(tokens: &[u32]) -> &[u32] {
    &tokens[..tokens.len().min(LONGEST_PROMPT)]
}

/// What a part of the network is loaded from.
pub(crate) enum Weights {
    /// The publisher's files, as numbers of the type that is computed in.
    Plain(VarBuilder<'static>),
    /// A GGUF file. Whatever is quantized in it, it is computed in 32 bits.
    Quantized(Gguf),
}

impl Weights {
    /// All of them as plain numbers.
    fn plain(&self) -> VarBuilder<'static> {
        match self {
            Weights::Plain(weights) => weights.clone(),
            Weights::Quantized(weights) => weights.plain(),
        }
    }
}

/// The language Model.
pub(crate) enum TextEncoder {
    Plain(ZImageTextEncoder),
    Quantized(quantized::TextEncoder),
}

impl TextEncoder {
    pub fn new(shape: &Shape, weights: &Weights) -> candle_core::Result<TextEncoder> {
        Ok(match weights {
            Weights::Plain(weights) => {
                TextEncoder::Plain(ZImageTextEncoder::new(&shape.text, weights.clone())?)
            }
            Weights::Quantized(weights) => {
                TextEncoder::Quantized(quantized::TextEncoder::new(&shape.text, weights)?)
            }
        })
    }

    /// What it makes of `tokens`: 1 × tokens × features.
    pub fn states(&self, tokens: &[u32], device: &Device) -> candle_core::Result<Tensor> {
        let tokens = Tensor::new(tokens, device)?.unsqueeze(0)?;
        match self {
            TextEncoder::Plain(encoder) => encoder.forward(&tokens),
            TextEncoder::Quantized(encoder) => encoder.forward(&tokens),
        }
    }
}

/// One of the transformer's blocks.
enum Block {
    Plain(ZImageTransformerBlock),
    Quantized(quantized::Block),
}

impl Block {
    fn forward(
        &self,
        tokens: &Tensor,
        (cos, sin): (&Tensor, &Tensor),
        time: Option<&Tensor>,
    ) -> candle_core::Result<Tensor> {
        match self {
            Block::Plain(block) => block.forward(tokens, None, cos, sin, time),
            Block::Quantized(block) => block.forward(tokens, cos, sin, time),
        }
    }
}

/// The transformer.
pub(crate) struct Transformer {
    config: Config,
    /// What it computes in.
    dtype: DType,
    time: TimestepEmbedder,
    caption_norm: RmsNorm,
    caption: Linear,
    patches: Linear,
    caption_filler: Tensor,
    picture_filler: Tensor,
    caption_blocks: Vec<Block>,
    picture_blocks: Vec<Block>,
    blocks: Vec<Block>,
    last: FinalLayer,
    positions: RopeEmbedder,
}

/// A prompt as the transformer looks at it, the same at every step.
pub(crate) struct Caption {
    tokens: Tensor,
    positions: Tensor,
}

impl Transformer {
    pub fn new(shape: &Shape, weights: &Weights) -> candle_core::Result<Transformer> {
        let config = shape.transformer.clone();
        let (dim, numbers) = (config.dim, patch_numbers(&config));
        let blocks = |name: &str, count: usize, timed: bool| {
            let blocks = (0..count).map(|i| {
                Ok(match weights {
                    Weights::Plain(weights) => {
                        let weights = weights.pp(name).pp(i);
                        Block::Plain(ZImageTransformerBlock::new(&config, timed, weights)?)
                    }
                    Weights::Quantized(weights) => {
                        let weights = weights.pp(name).pp(i);
                        Block::Quantized(quantized::Block::new(&config, timed, &weights)?)
                    }
                })
            });
            blocks.collect::<candle_core::Result<Vec<_>>>()
        };
        // All but the blocks is small, and the same whatever they are.
        let is_plain = matches!(weights, Weights::Plain(_));
        let weights = weights.plain();
        let caption = weights.pp("cap_embedder");
        // The publisher names the one size of patches the Model has, 2 × 2 of
        // one Frame. GGUF files don't.
        let of_patches = |name: &str| match is_plain {
            true => weights.pp(format!("all_{name}")).pp("2-1"),
            false => weights.pp(name),
        };
        // Nor do they say that there is one filler of each.
        let filler = |name| weights.get_unchecked(name)?.reshape((1, dim));
        Ok(Transformer {
            time: TimestepEmbedder::new(dim.min(ADALN_EMBED_DIM), 1024, weights.pp("t_embedder"))?,
            caption_norm: rms_norm(config.cap_feat_dim, config.norm_eps, caption.pp(0))?,
            caption: linear(config.cap_feat_dim, dim, caption.pp(1))?,
            patches: linear(numbers, dim, of_patches("x_embedder"))?,
            caption_filler: filler("cap_pad_token")?,
            picture_filler: filler("x_pad_token")?,
            caption_blocks: blocks("context_refiner", config.n_refiner_layers, false)?,
            picture_blocks: blocks("noise_refiner", config.n_refiner_layers, true)?,
            blocks: blocks("layers", config.n_layers, true)?,
            last: FinalLayer::new(dim, numbers, of_patches("final_layer"))?,
            positions: RopeEmbedder::new(
                config.rope_theta,
                config.axes_dims.clone(),
                config.axes_lens.clone(),
                weights.device(),
                weights.dtype(),
            )?,
            dtype: weights.dtype(),
            config,
        })
    }

    /// The caption of a prompt the text encoder made `states` of. It doesn't
    /// depend on the time, so it is made once for all steps.
    pub fn caption(&self, states: &Tensor) -> candle_core::Result<Caption> {
        let states = states.to_dtype(self.dtype)?;
        let tokens = self.caption_norm.forward(&states)?.apply(&self.caption)?;
        let tokens = filled(&tokens, &self.caption_filler)?;
        // Its filler goes on counting where the prompt ends.
        let count = tokens.dim(1)?;
        let positions = create_coordinate_grid((count, 1, 1), (1, 0, 0), tokens.device())?;
        let (cos, sin) = self.positions.forward(&positions)?;
        let mut tokens = tokens;
        for block in &self.caption_blocks {
            tokens = block.forward(&tokens, (&cos, &sin), None)?;
        }
        Ok(Caption { tokens, positions })
    }

    /// Where each number of `latent`, which is 1 × channels × height × width,
    /// is headed at `time`, from 0 for nothing but noise to 1 for a picture.
    /// It calls `step` after each of [`Shape::blocks`], and stops with its
    /// error.
    pub fn velocity(
        &self,
        latent: &Tensor,
        time: f64,
        caption: &Caption,
        mut step: impl FnMut() -> Result<(), Stopped>,
    ) -> Result<Tensor, Stopped> {
        let device = latent.device();
        let latent = latent.to_dtype(self.dtype)?;
        let side = self.config.all_patch_size[0];
        let time = Tensor::new(&[(time * self.config.t_scale) as f32], device)?;
        let time = self.time.forward(&time)?;

        let (patches, size) = patchify(&latent.unsqueeze(2)?, side, 1)?;
        let count = patches.dim(1)?;
        let (_, height, width) = size;
        let mut picture = filled(&patches.apply(&self.patches)?, &self.picture_filler)?;
        let from = (caption.tokens.dim(1)? + 1, 0, 0);
        let positions = create_coordinate_grid((1, height / side, width / side), from, device)?;
        let filler = picture.dim(1)? - count;
        let positions = match filler {
            0 => positions,
            _ => {
                let nowhere = Tensor::zeros((filler, 3), positions.dtype(), device)?;
                Tensor::cat(&[&positions, &nowhere], 0)?
            }
        };
        let (cos, sin) = self.positions.forward(&positions)?;
        for block in &self.picture_blocks {
            picture = block.forward(&picture, (&cos, &sin), Some(&time))?;
            step()?;
        }

        let mut all = Tensor::cat(&[&picture, &caption.tokens], 1)?;
        let positions = Tensor::cat(&[&positions, &caption.positions], 0)?;
        let (cos, sin) = self.positions.forward(&positions)?;
        for block in &self.blocks {
            all = block.forward(&all, (&cos, &sin), Some(&time))?;
            step()?;
        }
        let patches = self.last.forward(&all.narrow(1, 0, count)?, &time)?;
        let velocity = unpatchify(&patches, size, side, 1, self.config.in_channels)?;
        Ok(velocity.squeeze(2)?)
    }
}

/// How many numbers of a latent picture one token stands for.
fn patch_numbers(config: &Config) -> usize {
    let side = config.all_patch_size[0];
    side * side * config.in_channels
}

/// `tokens` with as many times `filler` after them as make a multiple of
/// [`SEQ_MULTI_OF`].
fn filled(tokens: &Tensor, filler: &Tensor) -> candle_core::Result<Tensor> {
    let (one, count, features) = tokens.dims3()?;
    let missing = count.next_multiple_of(SEQ_MULTI_OF) - count;
    if missing == 0 {
        return Ok(tokens.clone());
    }
    let filler = filler.unsqueeze(0)?.expand((one, missing, features))?;
    Tensor::cat(&[tokens, &filler.contiguous()?], 1)
}

/// The decoder of a variational autoencoder: from a latent picture to pixels.
pub(crate) struct Picture {
    decoder: Decoder,
    /// What it computes in.
    dtype: DType,
    scale: f64,
    shift: f64,
}

impl Picture {
    pub fn new(shape: &Shape, weights: &Weights) -> candle_core::Result<Picture> {
        let weights = weights.plain();
        Ok(Picture {
            dtype: weights.dtype(),
            decoder: Decoder::new(&shape.vae, weights.pp("decoder"))?,
            scale: shape.vae.scaling_factor,
            shift: shape.vae.shift_factor,
        })
    }

    /// The RGB samples of `latent`, row by row, on the CPU.
    pub fn samples(&self, latent: &Tensor) -> candle_core::Result<Vec<u8>> {
        let pixels = self.decode(latent)?;
        let pixels = ((pixels / 2.0)? + 0.5)?.clamp(0f32, 1f32)?;
        let samples = (pixels * 255.0)?.round()?.to_dtype(DType::U8)?;
        samples
            .squeeze(0)?
            .permute((1, 2, 0))?
            .flatten_all()?
            .to_vec1()
    }

    /// The same as numbers from -1 to 1 or a little beyond, in 32 bits.
    fn decode(&self, latent: &Tensor) -> candle_core::Result<Tensor> {
        let latent = latent.to_dtype(self.dtype)?;
        let latent = ((latent / self.scale)? + self.shift)?;
        self.decoder.forward(&latent)?.to_dtype(DType::F32)
    }
}

/// How much of a latent picture is noise before each step and after the last.
pub(crate) fn schedule() -> [f64; STEPS + 1] {
    std::array::from_fn(|step| {
        let even = 1.0 - step as f64 / STEPS as f64;
        SHIFT * even / (1.0 + (SHIFT - 1.0) * even)
    })
}

/// The latent picture of a prompt with `states` in the noise `latent`, which
/// is in 32 bits. It calls `step` after each of
/// [`Shape::blocks`] in each of the [`STEPS`], and stops with its error. After
/// all but the last it hands `look` how many steps are done, and what the
/// picture would be if the rest went straight there.
pub(crate) fn denoise(
    transformer: &Transformer,
    states: &Tensor,
    mut latent: Tensor,
    mut step: impl FnMut() -> Result<(), Stopped>,
    mut look: impl FnMut(usize, &Tensor),
) -> Result<Tensor, Stopped> {
    let caption = transformer.caption(states)?;
    let schedule = schedule();
    for done in 1..=STEPS {
        let (noisy, after) = (schedule[done - 1], schedule[done]);
        let velocity = transformer.velocity(&latent, 1.0 - noisy, &caption, &mut step)?;
        let velocity = velocity.to_dtype(DType::F32)?;
        if done < STEPS {
            look(done, &(&latent + (&velocity * noisy)?)?);
        }
        latent = (latent + (velocity * (noisy - after))?)?;
        // A GPU has only been told what to do so far. Without this the Job
        // would be ahead of it, and couldn't be stopped between steps.
        latent.device().synchronize()?;
    }
    Ok(latent)
}

/// The noise that `seed` makes a picture of, channels × height × width. It is
/// made on the CPU, so that it is the same on every device.
pub(crate) fn noise(seed: u64, size: (usize, usize, usize)) -> candle_core::Result<Tensor> {
    let (channels, height, width) = size;
    let mut random = ChaCha20Rng::seed_from_u64(seed);
    let numbers = (0..channels * height * width)
        .map(|_| StandardNormal.sample(&mut random))
        .collect::<Vec<f32>>();
    Tensor::from_vec(numbers, (1, channels, height, width), &Device::Cpu)
}

/// `latent` made smaller by averaging, so that neither side is longer than
/// `longest`, for a quick look at it.
pub(crate) fn shrunk(latent: &Tensor, longest: usize) -> candle_core::Result<Tensor> {
    let long = latent.dim(D::Minus1)?.max(latent.dim(D::Minus2)?);
    match long.div_ceil(longest) {
        0 | 1 => Ok(latent.clone()),
        times => latent.avg_pool2d(times),
    }
}

/// The parts one by one, against what the publisher's code made of the same
/// noise: `reference/z_image.py` wrote it down.
#[cfg(all(test, feature = "test-provider"))]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use candle_core::quantized::{GgmlDType, QTensor, gguf_file};
    use studio_core::CancelSignal;
    use tokenizers::Tokenizer;

    use super::*;
    use crate::local::tensors::TensorFiles;
    use crate::weights::fixtures;

    /// Those of the script.
    const PROMPTS: [&str; 4] = [
        "a house in the light",
        "  They'll see 1024 houses,\n\n\tnot  one!  ",
        "Cafe\u{301} 海边的灯塔 🗼",
        "",
    ];

    fn reference() -> HashMap<String, Tensor> {
        let file = "tests/fixtures/z_image/reference.safetensors";
        let file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(file);
        candle_core::safetensors::load(file, &Device::Cpu).unwrap()
    }

    /// A build of the fixture weights, and its device: what is compared, and
    /// how near it must come.
    struct Place {
        device: Device,
        /// What it computes in where nothing is quantized.
        dtype: DType,
        build: Build,
        /// How far a number may be off, as a share of the largest.
        share: f32,
        /// How far a sample of the picture may be off.
        levels: u8,
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Build {
        Plain,
        Q8,
        Q4,
        /// The numbers that Q8 and Q4 stand for, in GGUF files too.
        Q8InFull,
        Q4InFull,
    }

    impl Place {
        fn has(&self, tensor: &Tensor) -> Tensor {
            let tensor = tensor.to_device(&self.device).unwrap();
            let dtype = match self.build {
                Build::Plain => self.dtype,
                _ => DType::F32,
            };
            tensor.to_dtype(dtype).unwrap()
        }

        /// What the publisher's code made as `name` with the same weights.
        fn theirs<'a>(&self, all: &'a HashMap<String, Tensor>, name: &str) -> &'a Tensor {
            match self.build {
                Build::Plain => &all[name],
                Build::Q8 | Build::Q8InFull => &all[&format!("q8.{name}")],
                Build::Q4 | Build::Q4InFull => &all[&format!("q4.{name}")],
            }
        }

        fn assert_near(&self, what: &str, ours: &Tensor, theirs: &Tensor) {
            let ours = plain(ours);
            let share = off(&ours, theirs) / largest(theirs);
            let (build, dtype) = (self.build, self.dtype);
            let device = self.device.location();
            assert!(
                share <= self.share,
                "{what} of {build:?} in {dtype:?} on {device:?}: {share}"
            );
        }

        /// The part `new` makes of the fixture file for `part`.
        fn load<T>(
            &self,
            part: &str,
            new: impl FnOnce(&Shape, &Weights) -> candle_core::Result<T>,
        ) -> T {
            let name = match self.build {
                Build::Q8 | Build::Q8InFull if part != "vae" => format!("{part}-q8.gguf"),
                Build::Q4 | Build::Q4InFull if part != "vae" => format!("{part}-q4.gguf"),
                _ => format!("{part}.safetensors"),
            };
            let mut bytes = fixtures::bytes(&name);
            if matches!(self.build, Build::Q8InFull | Build::Q4InFull) && part != "vae" {
                bytes = in_full(&bytes);
            }
            let file = tempfile::NamedTempFile::new().unwrap();
            std::fs::write(file.path(), bytes).unwrap();
            let (path, cancel) = (file.path(), CancelSignal::default());
            let weights = if name.ends_with("gguf") {
                Weights::Quantized(Gguf::open(path, &self.device, cancel).unwrap())
            } else {
                let files = TensorFiles::open([path].into_iter(), cancel).unwrap();
                Weights::Plain(files.weights(self.dtype, &self.device))
            };
            new(&fixtures::z_image::shape(), &weights).unwrap()
        }
    }

    /// The CPU, and the GPU of a Mac if there is one, each with how far it was
    /// at most when it was measured (candle 0.11.1, an M4).
    ///
    /// - In 32 bits both were 2 millionths off and a level of the picture. So
    ///   were they with the numbers that the quantized weights stand for, which
    ///   the publisher's code had too: the network of `quantized.rs` is the
    ///   publisher's.
    /// - The rest is how candle multiplies by quantized numbers. On a CPU it
    ///   rounds what goes into a product to 8 bits as well, as ggml does, and
    ///   was 2.5 % off. On Metal it makes the numbers of 16 bits as it goes,
    ///   and was 0.6 % off with 4 bits and 0.08 % with 8.
    /// - bf16 has 8 bits for a number: the GPU was 1.6 % off with it, and 3
    ///   levels. The publisher's own pipeline in bf16 on a CPU is as far from
    ///   itself in 32 bits: 1.8 %, and 2 levels.
    fn places() -> Vec<Place> {
        let cpu = [
            (DType::F32, Build::Plain, 1e-5, 1),
            (DType::F32, Build::Q8InFull, 1e-5, 1),
            (DType::F32, Build::Q4InFull, 1e-5, 1),
            (DType::F32, Build::Q8, 4e-2, 1),
            (DType::F32, Build::Q4, 4e-2, 1),
        ];
        let metal = [
            (DType::F32, Build::Plain, 1e-5, 1),
            (DType::F32, Build::Q8InFull, 1e-5, 1),
            (DType::F32, Build::Q4InFull, 1e-5, 1),
            // As a Job has them: the picture is always decoded in bf16.
            (DType::BF16, Build::Plain, 3e-2, 5),
            (DType::BF16, Build::Q8, 2e-3, 5),
            (DType::BF16, Build::Q4, 1e-2, 5),
        ];
        let on = |device: Device, builds: &[(DType, Build, f32, u8)]| {
            let places = builds.iter().map(|&(dtype, build, share, levels)| Place {
                device: device.clone(),
                dtype,
                build,
                share,
                levels,
            });
            places.collect::<Vec<_>>()
        };
        let mut places = on(Device::Cpu, &cpu);
        if let Some(device) = crate::local::devices::metal_device() {
            places.extend(on(device, &metal));
        }
        places
    }

    /// The GGUF file `bytes` with the numbers that its tensors stand for, in 32
    /// bits.
    fn in_full(bytes: &[u8]) -> Vec<u8> {
        let mut file = std::io::Cursor::new(bytes);
        let content = gguf_file::Content::read(&mut file).unwrap();
        let tensors = content.tensor_infos.keys().map(|name| {
            let tensor = content.tensor(&mut file, name, &Device::Cpu).unwrap();
            let plain = tensor.dequantize(&Device::Cpu).unwrap();
            let plain = QTensor::quantize(&plain, GgmlDType::F32).unwrap();
            (name.as_str(), plain)
        });
        let tensors: Vec<_> = tensors.collect();
        let tensors: Vec<_> = tensors.iter().map(|(name, t)| (*name, t)).collect();
        let mut written = std::io::Cursor::new(Vec::new());
        gguf_file::write(&mut written, &[], &tensors).unwrap();
        written.into_inner()
    }

    /// `tensor` in 32 bits on the CPU.
    fn plain(tensor: &Tensor) -> Tensor {
        let tensor = tensor.to_dtype(DType::F32).unwrap();
        tensor.to_device(&Device::Cpu).unwrap()
    }

    /// How far `ours` is from `theirs` at most.
    fn off(ours: &Tensor, theirs: &Tensor) -> f32 {
        assert_eq!(ours.dims(), theirs.dims());
        let off = (ours - theirs).unwrap().abs().unwrap();
        off.max_all().unwrap().to_scalar().unwrap()
    }

    fn largest(tensor: &Tensor) -> f32 {
        let largest = tensor.abs().unwrap().max_all().unwrap();
        largest.to_scalar().unwrap()
    }

    #[test]
    fn a_prompt_is_read_as_the_publishers_tokenizer_and_template_read_it() {
        let reference = reference();
        let tokenizer = Tokenizer::from_bytes(fixtures::bytes("tokenizer.json")).unwrap();
        for (i, prompt) in PROMPTS.iter().enumerate() {
            let ours = tokenizer.encode(asked(prompt), true).unwrap();
            let theirs = reference[&format!("tokens.{i}")].to_vec1::<i64>().unwrap();
            let ours: Vec<i64> = ours.get_ids().iter().map(|&id| i64::from(id)).collect();
            assert_eq!(ours, theirs, "{prompt:?}");
        }
        assert_eq!(read(&[7; 513]).len(), 512);
        assert_eq!(read(&[7; 5]).len(), 5);
    }

    #[test]
    fn the_text_encoder_says_what_the_publishers_says() {
        let reference = reference();
        let tokens = reference["tokens.0"].to_vec1::<i64>().unwrap();
        let tokens: Vec<u32> = tokens.into_iter().map(|token| token as u32).collect();
        for place in places() {
            let encoder = place.load("text_encoder", TextEncoder::new);

            let states = encoder.states(&tokens, &place.device).unwrap();

            place.assert_near("the prompt", &states, place.theirs(&reference, "states"));
        }
    }

    #[test]
    fn the_schedule_is_the_publishers() {
        let theirs = reference()["times"].to_vec1::<f32>().unwrap();
        let ours = schedule();
        assert_eq!((ours[0], ours[STEPS]), (1.0, 0.0));
        assert_eq!(theirs.len(), STEPS);
        for (noisy, time) in ours.iter().zip(theirs) {
            assert!((1.0 - noisy - f64::from(time)).abs() < 1e-6, "{ours:?}");
        }
    }

    /// Neither the prompt nor the picture is a whole number of 32 tokens, so
    /// both have filler.
    #[test]
    fn a_step_goes_where_the_publishers_goes() {
        let reference = reference();
        for place in places() {
            let transformer = place.load("transformer", Transformer::new);
            let states = place.has(place.theirs(&reference, "states"));
            let caption = transformer.caption(&states).unwrap();
            let mut steps = 0;
            let step = || {
                steps += 1;
                Ok(())
            };

            let noise = place.has(&reference["noise"]);
            let velocity = transformer.velocity(&noise, 0.0, &caption, step);

            place.assert_near(
                "a step",
                &velocity.unwrap(),
                place.theirs(&reference, "velocity"),
            );
            assert_eq!(steps, fixtures::z_image::shape().blocks());
        }
    }

    fn denoised(
        place: &Place,
        reference: &HashMap<String, Tensor>,
        look: impl FnMut(usize, &Tensor),
    ) -> Vec<f32> {
        let states = place.has(place.theirs(reference, "states"));
        // As a Job has it: the latent picture itself is always in 32 bits.
        let noise = reference["noise"].to_device(&place.device).unwrap();
        let transformer = place.load("transformer", Transformer::new);
        let latent = denoise(&transformer, &states, noise, || Ok(()), look);
        let latent = latent.unwrap();
        place.assert_near("all steps", &latent, place.theirs(reference, "latent"));
        plain(&latent).flatten_all().unwrap().to_vec1().unwrap()
    }

    /// Also: how the picture comes along can be looked at without changing a
    /// single bit of it.
    #[test]
    fn all_steps_end_where_the_publishers_end_whoever_looks() {
        let reference = reference();
        for place in places() {
            let picture = place.load("vae", Picture::new);
            let mut guesses = Vec::new();

            let unseen = denoised(&place, &reference, |_, _| ());
            let seen = denoised(&place, &reference, |step, guess| {
                let small = shrunk(guess, 7).unwrap();
                assert_eq!(small.dims(), [1, 4, 5, 7]);
                assert_eq!(picture.samples(&small).unwrap().len(), 40 * 56 * 3);
                guesses.push((step, off(&plain(guess), place.theirs(&reference, "latent"))));
            });

            let bits = |numbers: &[f32]| numbers.iter().map(|n| n.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits(&unseen), bits(&seen));
            assert_eq!(guesses.len(), STEPS - 1);
            let (first, last) = (guesses[0].1, guesses[STEPS - 2].1);
            assert!(last < first / 2.0, "the guesses get better: {guesses:?}");
        }
    }

    #[test]
    fn a_picture_is_decoded_as_the_publishers_decodes_it() {
        let reference = reference();
        let theirs = reference["picture"].flatten_all().unwrap();
        let theirs = theirs.to_vec1::<u8>().unwrap();
        let flat = theirs.iter().filter(|&&s| s == 0 || s == 255);
        assert!(flat.count() < theirs.len() / 4, "it says something");
        for place in places() {
            let picture = place.load("vae", Picture::new);

            let ours = picture.samples(&place.has(&reference["latent"])).unwrap();

            assert_eq!(ours.len(), theirs.len());
            let off = ours.iter().zip(&theirs).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(off <= Some(place.levels), "{:?}: {off:?}", place.dtype);
        }
    }

    /// A seed makes a picture of the same noise in every release and on every
    /// machine.
    #[test]
    fn a_seed_gives_the_same_noise_everywhere() {
        let numbers = |seed| {
            let noise = noise(seed, (16, 8, 8)).unwrap();
            assert_eq!(noise.dims(), [1, 16, 8, 8]);
            noise.flatten_all().unwrap().to_vec1::<f32>().unwrap()
        };
        let one = numbers(1);
        assert_eq!(one, numbers(1));
        assert_ne!(one, numbers(2));
        let mean = one.iter().sum::<f32>() / one.len() as f32;
        let spread = one.iter().map(|n| (n - mean).powi(2)).sum::<f32>() / one.len() as f32;
        assert!(
            mean.abs() < 0.1 && (spread - 1.0).abs() < 0.1,
            "{mean} {spread}"
        );
        assert_eq!(
            one[..3],
            [0.323_099_88, -0.729_104_46, 0.191_036_48],
            "pinned"
        );
    }
}
