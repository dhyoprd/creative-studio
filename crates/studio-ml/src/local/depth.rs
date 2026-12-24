//! The depth of an image or a video: from a file to a Control Map in a file.
//!
//! The Model says how near each pixel is, with no unit, so the map is
//! relative: the nearest pixel is white, the farthest black. It is as large
//! as its source, and grey in 8 bits a channel. That is what every reader of
//! Control Maps takes, `MediaReader` included, and what the publisher's own
//! code writes; more bits would be lost at the next Node.
//!
//! The Model sees each Frame of a video on its own (ADR-0022), and the
//! nearest and the farthest are those of the whole video, so that Frames
//! which look the same have the same map. Between Frames that differ, what
//! the Model says of the same thing can still change a little.

use candle_core::{DType, Device, Tensor};
use candle_nn::VarBuilder;
use studio_core::{
    FailureKind, Frame, FrameRequest, FrameStream, JobFailure, JobOutput, JobPhase, MediaError,
    MediaRef, MediaSpec, PixelFormat, VideoCodec, VideoEncoding, VideoSpec, size_in_words,
};

use super::depth_anything::{DepthAnything, PATCH, Shape, resize};
use super::kept_depths::{self, KeptDepths};
use super::{NoResult, Stopped, Task};
use crate::weights::Lease;

/// The mean and the spread of each colour in the pictures the Model learnt
/// from, by which it expects its input scaled: `preprocessor_config.json`.
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const SPREAD: [f32; 3] = [0.229, 0.224, 0.225];

/// How much of a video's progress the Model counts for. Writing the map takes
/// the rest.
const MODEL_SHARE: f32 = 0.95;

/// Makes the depth map of `media`, one of `task`'s inputs: a still of an
/// image, and of a video a video.
pub(super) fn estimate(
    task: &Task,
    shape: Shape,
    weights: &Lease,
    media: &MediaRef,
) -> Result<Vec<JobOutput>, NoResult> {
    let size = media.spec.size();
    let size = size.ok_or_else(|| invalid("it makes the depth map of an image or a video only"))?;
    let seen = patches(size, &shape);
    if let MediaSpec::Video(video) = &media.spec {
        require_space(task, video, seen)?;
    }
    let mut source = Source::open(task, media, seen)?;
    let first = source.next()?.ok_or_else(|| {
        let reason = "it has no picture".to_owned();
        source.failed(MediaError::Decode { reason })
    })?;
    task.go_on()?;

    let file = &task.build.manifest.files[0].name;
    let tensors = candle_core::safetensors::load(weights.path(file), &Device::Cpu)?;
    let tensors = VarBuilder::from_tensors(tensors, DType::F32, &Device::Cpu);
    let estimator = Estimator {
        task,
        steps: shape.steps(),
        model: DepthAnything::new(shape, &tensors)?,
        seen,
        size,
    };
    match &media.spec {
        MediaSpec::Video(video) => estimator.map_video(video, first, source),
        _ => estimator.map_image(first),
    }
}

/// Fails if the disk can't hold what a map of `video` needs on the way.
///
/// The map itself takes room too. Nobody can say how much before it is made,
/// so a disk with less than that left fails the Job when it is written.
fn require_space(
    task: &Task,
    video: &VideoSpec,
    (rows, columns): (usize, usize),
) -> Result<(), NoResult> {
    let needed = kept_depths::size(video.frames, rows * PATCH * columns * PATCH);
    match task.weights.available(&task.workspace.dir) {
        Ok(available) if available < needed => Err(JobFailure::other(format!(
            "the depths of {} Frames need {} of space until the map is written, and the disk has \
             {} free",
            video.frames,
            size_in_words(needed),
            size_in_words(available)
        ))
        .into()),
        // A disk that doesn't say may well have it.
        _ => Ok(()),
    }
}

/// The Model at work on one input.
struct Estimator<'a> {
    task: &'a Task,
    model: DepthAnything,
    /// How many steps it takes for each Frame.
    steps: usize,
    /// The rows and columns of patches it sees a Frame as.
    seen: (usize, usize),
    /// The source's width and height, and the map's.
    size: (u32, u32),
}

impl Estimator<'_> {
    fn map_image(&self, image: Frame) -> Result<Vec<JobOutput>, NoResult> {
        let depth = self.depth(&image, |done| self.task.model_progress(done))?;
        let depth = self.enlarged(&depth)?;
        let map = self.map(&depth, &Range::of(&depth)?, &image);

        self.task.go_on()?;
        self.task.workspace.phases.enter(JobPhase::Saving);
        let output = self.task.output.with_extension("png");
        let written = self.task.workspace.media_writer.write_still(&output, &map);
        written.map_err(not_written)?;
        Ok(vec![JobOutput::File(output)])
    }

    /// Goes over the video once with the Model, which says at the last Frame
    /// what is nearest and farthest, and then over the depths it kept.
    fn map_video(
        &self,
        video: &VideoSpec,
        first: Frame,
        mut source: Source<'_>,
    ) -> Result<Vec<JobOutput>, NoResult> {
        let task = self.task;
        let not_kept =
            |error| JobFailure::other(format!("cannot keep the depths of its Frames: {error}"));
        let mut kept = KeptDepths::in_dir(&task.workspace.dir).map_err(not_kept)?;
        let mut whole: Option<Range> = None;
        // Everything of each Frame but its picture.
        let mut frames = Vec::new();
        let mut next = Some(first);
        while let Some(mut frame) = next {
            let depth = self.depth(&frame, |done| {
                let done = (frames.len() as f32 + done) / video.frames.max(1) as f32;
                task.model_progress(MODEL_SHARE * done.min(1.0));
            })?;
            let range = Range::of(&self.enlarged(&depth)?)?;
            whole = Some(whole.map_or(range, |whole| whole.with(&range)));
            kept.push(&depth.flatten_all()?.to_vec1()?)
                .map_err(not_kept)?;
            frame.data = Vec::new();
            frames.push(frame);
            task.go_on()?;
            next = source.next()?;
        }
        let whole = whole.expect("the first Frame has a range");

        task.workspace.phases.enter(JobPhase::Saving);
        let output = task.output.with_extension("mkv");
        let encoding = VideoEncoding {
            codec: VideoCodec::Ffv1,
            width: self.size.0,
            height: self.size.1,
            frame_rate: video.frame_rate,
            format: PixelFormat::Rgb8,
            color: frames[0].color,
        };
        let writer = &task.workspace.media_writer;
        let mut sink = writer
            .create_timed(&output, &encoding, video.duration)
            .map_err(not_written)?;
        let mut kept = kept.read().map_err(not_kept)?;
        for (index, frame) in frames.iter().enumerate() {
            task.go_on()?;
            let (rows, columns) = self.seen;
            let depth = kept.next().map_err(not_kept)?;
            let depth =
                Tensor::from_vec(depth, (1, 1, rows * PATCH, columns * PATCH), &Device::Cpu)?;
            let map = self.map(&self.enlarged(&depth)?, &whole, frame);
            sink.write_frame(&map).map_err(not_written)?;
            let done = (index + 1) as f32 / frames.len() as f32;
            task.model_progress(MODEL_SHARE + (1.0 - MODEL_SHARE) * done);
        }
        sink.finish().map_err(not_written)?;
        Ok(vec![JobOutput::File(output)])
    }

    /// The depth of `frame`, as large as the Model sees it. Tells `progress`
    /// after each step how much of it is done.
    fn depth(&self, frame: &Frame, progress: impl Fn(f32)) -> Result<Tensor, NoResult> {
        let mut done = 0;
        let depth = self.model.depth(&picture(frame, self.seen)?, || {
            self.task.go_on().map_err(|_| Stopped::Cancelled)?;
            done += 1;
            progress(done as f32 / self.steps as f32);
            Ok(())
        })?;
        Ok(depth)
    }

    /// `depth` at the size of the source.
    fn enlarged(&self, depth: &Tensor) -> candle_core::Result<Vec<f32>> {
        let (width, height) = (self.size.0 as usize, self.size.1 as usize);
        let depth = depth.upsample_bilinear2d(height, width, true)?;
        depth.flatten_all()?.to_vec1()
    }

    /// The map of `depths`, which are those of `source`.
    fn map(&self, depths: &[f32], range: &Range, source: &Frame) -> Frame {
        Frame {
            pts: source.pts,
            width: self.size.0,
            height: self.size.1,
            format: PixelFormat::Rgb8,
            color: source.color,
            data: range.greys(depths),
        }
    }
}

fn invalid(reason: impl Into<String>) -> JobFailure {
    JobFailure::new(FailureKind::InvalidRequest, reason)
}

fn not_written(error: MediaError) -> JobFailure {
    JobFailure::other(format!("cannot write the depth map: {error}"))
}

/// The Frames of the input, no larger than the Model sees them.
struct Source<'a> {
    media: &'a MediaRef,
    frames: Box<dyn FrameStream>,
}

impl<'a> Source<'a> {
    /// `media` in `task`'s workspace, at up to `rows` × `columns` patches.
    fn open(
        task: &Task,
        media: &'a MediaRef,
        (rows, columns): (usize, usize),
    ) -> Result<Source<'a>, JobFailure> {
        let mut inputs = task.workspace.inputs.iter();
        let input = inputs
            .find(|input| input.media == *media)
            .ok_or_else(|| invalid(format!("the workspace lacks the input {}", media.blob)))?;
        let request = FrameRequest {
            // Without alpha: what is transparent has the depth of its colours.
            format: PixelFormat::Rgb8,
            max_size: Some(((columns * PATCH) as u32, (rows * PATCH) as u32)),
        };
        let frames = task.workspace.media_reader.open(&input.file, request);
        let frames = frames.map_err(|error| unreadable(media, error))?;
        Ok(Source { media, frames })
    }

    fn next(&mut self) -> Result<Option<Frame>, JobFailure> {
        self.frames.next_frame().map_err(|error| self.failed(error))
    }

    fn failed(&self, error: MediaError) -> JobFailure {
        unreadable(self.media, error)
    }
}

fn unreadable(media: &MediaRef, error: MediaError) -> JobFailure {
    invalid(format!("the input {}: {error}", media.blob))
}

/// How many patches high and wide the Model sees an image of `size`.
///
/// Its shorter side becomes as many as in training, as the publisher does it,
/// and its shape stays, but for rounding to whole patches. Every patch looks
/// at every other one, so a long image would take memory without end: one
/// longer than 5:2 is made smaller instead, to as many patches as that has.
/// An image so narrow that this leaves it no patch is seen squeezed.
fn patches((width, height): (u32, u32), shape: &Shape) -> (usize, usize) {
    let (width, height) = (f64::from(width), f64::from(height));
    let grid = shape.grid as f64;
    let most = grid * grid * 2.5;
    let scale = (grid / width.min(height)).min((most / (width * height)).sqrt());
    let short = (width.min(height) * scale).round().max(1.0);
    let long = (width.max(height) * scale).round();
    let long = long.clamp(1.0, (most / short).floor());
    let (short, long) = (short as usize, long as usize);
    if height <= width {
        (short, long)
    } else {
        (long, short)
    }
}

/// `image` as the Model takes it, 1 × 3 × height × width, `rows` × `columns`
/// patches large.
fn picture(image: &Frame, (rows, columns): (usize, usize)) -> candle_core::Result<Tensor> {
    let (width, height) = (image.width as usize, image.height as usize);
    let per_channel = |values| Tensor::new(values, &Device::Cpu)?.reshape((3, 1, 1));
    let pixels = image.data.iter().map(|&sample| f32::from(sample) / 255.0);
    let pixels = Tensor::from_iter(pixels, &Device::Cpu)?.reshape((height, width, 3))?;
    let pixels = pixels.permute((2, 0, 1))?.contiguous()?;
    resize(&pixels, rows * PATCH, columns * PATCH)?
        .clamp(0f32, 1f32)?
        .broadcast_sub(&per_channel(&MEAN)?)?
        .broadcast_div(&per_channel(&SPREAD)?)?
        .unsqueeze(0)
}

/// From the farthest depth to the nearest. Depths are greater the nearer they
/// are.
#[derive(Clone, Copy)]
struct Range {
    farthest: f32,
    nearest: f32,
}

impl Range {
    fn of(depths: &[f32]) -> Result<Range, JobFailure> {
        let range = Range {
            farthest: depths.iter().copied().fold(f32::INFINITY, f32::min),
            nearest: depths.iter().copied().fold(f32::NEG_INFINITY, f32::max),
        };
        if !(range.nearest - range.farthest).is_finite() {
            return Err(JobFailure::other("the Model gave no depth"));
        }
        Ok(range)
    }

    /// This one and `other`, with all between them.
    fn with(&self, other: &Range) -> Range {
        Range {
            farthest: self.farthest.min(other.farthest),
            nearest: self.nearest.max(other.nearest),
        }
    }

    /// `depths` as RGB greys: the nearest of the range is white and the
    /// farthest black. Black throughout if they are the same, as nothing is
    /// then nearer than the rest.
    fn greys(&self, depths: &[f32]) -> Vec<u8> {
        let range = self.nearest - self.farthest;
        let scale = if range > 0.0 { 255.0 / range } else { 0.0 };
        let grey = |depth: &f32| ((depth - self.farthest) * scale).round() as u8;
        depths.iter().flat_map(|depth| [grey(depth); 3]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn greys(depths: &[f32]) -> Result<Vec<u8>, JobFailure> {
        Ok(Range::of(depths)?.greys(depths))
    }

    #[test]
    fn nearer_is_brighter_from_black_to_white() {
        // The Model's numbers grow as things come nearer.
        let (hill, tree, face) = (0.5, 1.5, 2.5);

        assert_eq!(
            greys(&[tree, hill, face]).unwrap(),
            [128, 128, 128, 0, 0, 0, 255, 255, 255]
        );
    }

    #[test]
    fn a_flat_wall_is_black_and_no_number_is_no_depth() {
        assert_eq!(greys(&[3.0, 3.0]).unwrap(), [0; 6]);
        assert!(greys(&[1.0, f32::INFINITY]).is_err());
        assert!(greys(&[f32::NAN]).is_err());
    }

    /// (width, height), and the rows and columns of patches it becomes.
    #[test]
    fn an_image_keeps_its_shape_and_never_has_more_patches_than_fit() {
        for (size, seen) in [
            ((518, 518), (37, 37)),
            // The publisher's code makes these 518 × 924 and 924 × 518 too.
            ((1920, 1080), (37, 66)),
            ((1080, 1920), (66, 37)),
            ((12_000, 9_000), (37, 49)),
            ((64, 48), (37, 49)),
            ((1, 1), (37, 37)),
            // As many patches as 5:2, 3422, or fewer.
            ((8_000, 1_000), (21, 162)),
            ((1, 60_000), (3422, 1)),
        ] {
            assert_eq!(patches(size, &Shape::SMALL), seen, "{size:?}");
        }
    }
}
