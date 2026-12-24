//! A picture from a prompt: from words to a still in a file, with a look at
//! it now and then on the way.

use std::sync::Arc;

use candle_core::{D, DType, Tensor};
use studio_core::{
    ColorMeta, ColorRange, Format, Frame, JobFailure, JobOutput, JobPhase, PixelFormat,
    PreviewSink, ProviderError, Rational, WeightFile, WeightFormat, YuvMatrix,
};
use tokenizers::Tokenizer;

use super::devices::Compute;
use super::gguf::Gguf;
use super::residents::PartKey;
use super::tensors::TensorFiles;
use super::z_image::{
    self, LATENT, Picture, STEPS, Shape, TOKEN, TextEncoder, Transformer, Weights, denoise, noise,
    shrunk,
};
use super::{NoResult, Stopped, Task};
use crate::weights::Lease;

/// After how many steps there is a preview each time.
const PREVIEW_EVERY: usize = 2;
/// The longest side of a preview, in pixels. It takes a small part of the time
/// of a step, and shows what will be in the picture.
const PREVIEW_SIDE: usize = 384;

/// How the names of the files of each part begin.
const TOKENIZER: &str = "tokenizer";
const TEXT: &str = "text_encoder";
const TRANSFORMER: &str = "transformer";
const VAE: &str = "vae";

/// Z-Image as one build of its weights runs it.
#[derive(Debug, Clone)]
pub(super) struct ZImage {
    pub shape: Shape,
    /// The largest picture it makes, in pixels.
    pub largest: u32,
    pub on_metal: Working,
    pub on_cuda: Working,
}

/// The bytes of the device's memory that computing takes at most beside the
/// weights, for the largest picture.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Working {
    /// Reading the longest prompt.
    pub text: u64,
    /// A step of the transformer, or a preview after one.
    pub steps: u64,
    /// Decoding the picture.
    pub decoding: u64,
}

/// Whether `build` can make a picture of `size`.
pub(super) fn takes(build: &ZImage, size: Format) -> Result<(), ProviderError> {
    let (width, height) = (size.width(), size.height());
    let tokens = |side: u32| side.div_ceil(TOKEN as u32);
    // As many positions as the Model has for a side.
    let most = build.shape.transformer.axes_lens[1] as u32;
    let fits = u64::from(width) * u64::from(height) <= u64::from(build.largest)
        && tokens(width.max(height)) <= most;
    if fits {
        return Ok(());
    }
    let megapixels = f64::from(build.largest) / 1e6;
    Err(ProviderError::Unsupported {
        reason: format!(
            "it makes pictures of up to {megapixels:.2} megapixels here, not {width}x{height}"
        ),
    })
}

/// Makes the picture that `task` asks for.
pub(super) fn make(
    task: &Task,
    model: &ZImage,
    weights: &Lease,
    (prompt, size, seed): (&str, Format, u64),
) -> Result<Vec<JobOutput>, NoResult> {
    let parts = Parts {
        task,
        model,
        // A CPU's memory isn't counted.
        working: match task.compute.device.is_cuda() {
            true => model.on_cuda,
            false => model.on_metal,
        },
        weights,
        compute: &task.compute,
    };
    let device = &task.compute.device;
    let tokens = tokens(parts.weights.path(&parts.files(TOKENIZER)[0].name), prompt)?;
    let states = {
        let encoder = parts.text_encoder()?;
        task.go_on()?;
        let states = encoder.states(&tokens, device)?;
        // Before the next part may take its place.
        device.synchronize()?;
        states
    };

    // Sides that are whole tokens, of which the picture is the middle.
    let sides = [size.width(), size.height()].map(|side| side.next_multiple_of(TOKEN as u32));
    let [wide, high] = sides.map(|side| side as usize / LATENT);
    let channels = model.shape.transformer.in_channels;
    let latent = noise(seed, (channels, high, wide))?.to_device(device)?;
    let latent = parts.denoise(latent, &states)?;

    let picture = parts.picture(parts.working.decoding)?;
    task.go_on()?;
    let samples = picture.samples(&latent)?;
    let still = frame(middle(&samples, sides, size), size.width(), size.height());

    task.go_on()?;
    task.workspace.phases.enter(JobPhase::Saving);
    let output = task.output.with_extension("png");
    let written = task.workspace.media_writer.write_still(&output, &still);
    written.map_err(|error| JobFailure::other(format!("cannot write the picture: {error}")))?;
    Ok(vec![JobOutput::File(output)])
}

/// The numbers the Model reads `prompt` as, cut as its tokenizer's `file`
/// says.
fn tokens(file: &std::path::Path, prompt: &str) -> Result<Vec<u32>, JobFailure> {
    let failed = |error| JobFailure::other(format!("the prompt can't be read: {error}"));
    let tokenizer = Tokenizer::from_file(file).map_err(failed)?;
    let read = tokenizer.encode(z_image::asked(prompt), true);
    Ok(z_image::read(read.map_err(failed)?.get_ids()).to_vec())
}

/// The parts of the Model for one Job. Each is loaded unless it is still
/// there, and stays while the device has room.
struct Parts<'a> {
    task: &'a Task,
    model: &'a ZImage,
    working: Working,
    weights: &'a Lease,
    compute: &'a Compute,
}

impl Parts<'_> {
    /// What it computes in where nothing is quantized: the bf16 its weights
    /// were trained in, but on a CPU 32 bits, as few have instructions for
    /// bf16.
    fn dtype(&self) -> DType {
        match self.compute.device.is_cpu() {
            true => DType::F32,
            false => DType::BF16,
        }
    }

    fn files(&self, part: &str) -> Vec<&WeightFile> {
        let files = self.task.build.manifest.files.iter();
        files.filter(|file| file.name.starts_with(part)).collect()
    }

    fn text_encoder(&self) -> Result<Arc<TextEncoder>, NoResult> {
        self.get(TEXT, self.working.text, TextEncoder::new)
    }

    fn transformer(&self) -> Result<Arc<Transformer>, NoResult> {
        self.get(TRANSFORMER, self.working.steps, Transformer::new)
    }

    /// The decoder, with room for `working` bytes to compute with.
    fn picture(&self, working: u64) -> Result<Arc<Picture>, NoResult> {
        self.get(VAE, working, Picture::new)
    }

    fn get<T: Send + Sync + 'static>(
        &self,
        part: &'static str,
        working: u64,
        new: impl FnOnce(&Shape, &Weights) -> candle_core::Result<T>,
    ) -> Result<Arc<T>, NoResult> {
        let files = self.files(part);
        let key = PartKey {
            part,
            files: files.iter().map(|file| file.sha256).collect(),
        };
        let paths = files.iter().map(|file| self.weights.path(&file.name));
        let device = &self.compute.device;
        let cancel = self.task.workspace.cancel.clone();
        // A part that is quantized is one file.
        let (bytes, weights) = match files[..] {
            [file] if file.format == WeightFormat::Gguf => {
                let file = Gguf::open(self.weights.path(&file.name), device, cancel)?;
                (file.bytes(), Weights::Quantized(file))
            }
            _ => {
                let files = TensorFiles::open(paths, cancel)?;
                let bytes = files.bytes_as(self.dtype());
                (bytes, Weights::Plain(files.weights(self.dtype(), device)))
            }
        };
        self.compute.residents.get(
            &key,
            bytes,
            working,
            // Only then does the device give back the memory of what went.
            || Ok(device.synchronize()?),
            || {
                let loaded = new(&self.model.shape, &weights);
                // It stops with an error of its own once it is cancelled.
                self.task.go_on()?;
                Ok(loaded?)
            },
        )
    }

    /// The latent picture in the noise `latent`, of a prompt with `states`.
    fn denoise(&self, latent: Tensor, states: &Tensor) -> Result<Tensor, NoResult> {
        let transformer = self.transformer()?;
        // The decoder is small and stays beside it, for the previews.
        let picture = self.picture(self.working.steps)?;
        let mut previews = Previews {
            sink: &*self.task.workspace.previews,
            stream: None,
        };
        let blocks = (STEPS * self.model.shape.blocks()) as f32;
        let mut done = 0;
        let step = || {
            self.task.go_on().map_err(|_| Stopped::Cancelled)?;
            done += 1;
            self.task.model_progress(done as f32 / blocks);
            Ok(())
        };
        let look = |step: usize, guess: &Tensor| {
            if step.is_multiple_of(PREVIEW_EVERY) {
                previews.show(&picture, guess);
            }
        };
        let latent = denoise(&transformer, states, latent, step, look);
        // Also what the GPU still did when it was cancelled.
        self.task.go_on()?;
        Ok(latent?)
    }
}

/// Where the looks at a picture in the making go.
struct Previews<'a> {
    sink: &'a dyn PreviewSink,
    stream: Option<studio_core::FrameStreamId>,
}

impl Previews<'_> {
    /// Shows `latent`, a guess at the finished latent picture. It only looks
    /// at it, and the picture doesn't need it: if it can't be made, there is
    /// none this time.
    fn show(&mut self, picture: &Picture, latent: &Tensor) {
        let frame = || -> candle_core::Result<Frame> {
            let small = shrunk(latent, PREVIEW_SIDE / LATENT)?;
            let pixels = |side| Ok::<_, candle_core::Error>((small.dim(side)? * LATENT) as u32);
            let (width, height) = (pixels(D::Minus1)?, pixels(D::Minus2)?);
            Ok(frame(picture.samples(&small)?, width, height))
        };
        if let Ok(frame) = frame() {
            let stream = self.stream.get_or_insert_with(|| self.sink.open_stream());
            self.sink.push(*stream, &frame);
        }
    }
}

/// The RGB samples of the middle of a picture of `from`, as much as `size`.
fn middle(samples: &[u8], from: [u32; 2], size: Format) -> Vec<u8> {
    let [wide, high] = from.map(|side| side as usize);
    let (width, height) = (size.width() as usize, size.height() as usize);
    let (left, top) = ((wide - width) / 2, (high - height) / 2);
    let rows = samples.chunks_exact(wide * 3).skip(top).take(height);
    rows.flat_map(|row| &row[left * 3..(left + width) * 3])
        .copied()
        .collect()
}

fn frame(samples: Vec<u8>, width: u32, height: u32) -> Frame {
    Frame {
        pts: Rational::ZERO,
        width,
        height,
        format: PixelFormat::Rgb8,
        // It never was anything but RGB, so no matrix is truer than another.
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        },
        data: samples,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_the_middle_of_whole_tokens() {
        // Two rows more than asked for, and two columns, each with its place.
        let samples: Vec<u8> = (0..4 * 4).flat_map(|at| [at; 3]).collect();
        let size = Format::new(2, 2).unwrap();

        let cut = middle(&samples, [4, 4], size);

        assert_eq!(cut, [5, 5, 5, 6, 6, 6, 9, 9, 9, 10, 10, 10]);
    }
}
