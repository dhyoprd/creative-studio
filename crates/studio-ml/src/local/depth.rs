//! The depth of an image: from a file to a Control Map in a file.
//!
//! The Model says how near each pixel is, with no unit, so the map is
//! relative: the nearest pixel is white, the farthest black. It is as large
//! as the image, and grey in 8 bits a channel. That is what every reader of
//! Control Maps takes, `MediaReader` included, and what the publisher's own
//! code writes; more bits would be lost at the next Node.

use candle_core::{DType, Device, Tensor};
use candle_nn::VarBuilder;
use studio_core::{
    FailureKind, Frame, FrameRequest, ImageSpec, JobFailure, JobOutput, JobPhase, MediaError,
    MediaRef, MediaSpec, PixelFormat,
};

use super::depth_anything::{DepthAnything, PATCH, Shape, Stopped, resize};
use super::{NoResult, Task};
use crate::weights::Lease;

/// The mean and the spread of each colour in the pictures the Model learnt
/// from, by which it expects its input scaled: `preprocessor_config.json`.
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const SPREAD: [f32; 3] = [0.229, 0.224, 0.225];

/// Makes the depth map of the image `media`, one of `task`'s inputs.
pub(super) fn estimate(
    task: &Task,
    weights: &Lease,
    media: &MediaRef,
) -> Result<Vec<JobOutput>, NoResult> {
    let shape = task.build.network;
    let MediaSpec::Image(ImageSpec { width, height, .. }) = media.spec else {
        return Err(invalid("it makes the depth map of an image only").into());
    };
    let seen = patches((width, height), &shape);
    let image = read(task, media, seen)?;
    task.go_on()?;

    let file = &task.build.manifest.files[0].name;
    let tensors = candle_core::safetensors::load(weights.path(file), &Device::Cpu)?;
    let tensors = VarBuilder::from_tensors(tensors, DType::F32, &Device::Cpu);
    let model = DepthAnything::new(shape, &tensors)?;
    let mut done = 0;
    let depth = model.depth(&picture(&image, seen)?, || {
        task.go_on().map_err(|_| Stopped::Cancelled)?;
        done += 1;
        task.model_progress(done as f32 / shape.steps() as f32);
        Ok(())
    })?;
    let depth = depth.upsample_bilinear2d(height as usize, width as usize, true)?;
    let map = Frame {
        width,
        height,
        data: greys(&depth.flatten_all()?.to_vec1()?)?,
        ..image
    };

    task.go_on()?;
    task.workspace.phases.enter(JobPhase::Saving);
    let output = task.output.with_extension("png");
    let written = task.workspace.media_writer.write_still(&output, &map);
    written.map_err(|error| JobFailure::other(format!("cannot write the depth map: {error}")))?;
    Ok(vec![JobOutput::File(output)])
}

fn invalid(reason: impl Into<String>) -> JobFailure {
    JobFailure::new(FailureKind::InvalidRequest, reason)
}

/// The image, no larger than `rows` × `columns` patches.
fn read(task: &Task, media: &MediaRef, (rows, columns): (usize, usize)) -> Result<Frame, NoResult> {
    let mut inputs = task.workspace.inputs.iter();
    let input = inputs
        .find(|input| input.media == *media)
        .ok_or_else(|| invalid(format!("the workspace lacks the input {}", media.blob)))?;
    let request = FrameRequest {
        // Without alpha: what is transparent has the depth of its colours.
        format: PixelFormat::Rgb8,
        max_size: Some(((columns * PATCH) as u32, (rows * PATCH) as u32)),
    };
    let reader = &task.workspace.media_reader;
    let frame = reader
        .open(&input.file, request)
        .and_then(|mut frames| frames.next_frame())
        .and_then(|frame| {
            frame.ok_or_else(|| MediaError::Decode {
                reason: "it has no picture".to_owned(),
            })
        });
    Ok(frame.map_err(|error| invalid(format!("the input {}: {error}", media.blob)))?)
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

/// `depths`, which are greater the nearer they are, as RGB greys: the
/// greatest is white and the smallest black. Black throughout if they are
/// all the same, as nothing is then nearer than the rest.
fn greys(depths: &[f32]) -> Result<Vec<u8>, JobFailure> {
    let farthest = depths.iter().copied().fold(f32::INFINITY, f32::min);
    let nearest = depths.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let range = nearest - farthest;
    if !range.is_finite() {
        return Err(JobFailure::other("the Model gave no depth"));
    }
    let scale = if range > 0.0 { 255.0 / range } else { 0.0 };
    let grey = |depth: &f32| ((depth - farthest) * scale).round() as u8;
    Ok(depths.iter().flat_map(|depth| [grey(depth); 3]).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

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
