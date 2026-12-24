//! The pictures a Job works from, decoded one at a time as its Model gets to
//! them.

use studio_core::{
    FailureKind, Frame, FrameRequest, FrameStream, JobFailure, MediaError, MediaRef, PixelFormat,
};

use super::{NoResult, Task};

/// The Frames of one of a Job's inputs, as RGB. Alpha is left out: what is
/// transparent counts with its colours.
pub(super) struct Pictures<'a> {
    task: &'a Task,
    media: &'a MediaRef,
    frames: Box<dyn FrameStream>,
}

impl<'a> Pictures<'a> {
    /// Those of `media`, one of `task`'s inputs, made smaller to fit into
    /// `most` (width, height) if they don't.
    pub fn open(
        task: &'a Task,
        media: &'a MediaRef,
        most: (u32, u32),
    ) -> Result<Pictures<'a>, NoResult> {
        let mut inputs = task.workspace.inputs.iter();
        let input = inputs
            .find(|input| input.media == *media)
            .ok_or_else(|| invalid(format!("the workspace lacks the input {}", media.blob)))?;
        let request = FrameRequest {
            format: PixelFormat::Rgb8,
            max_size: Some(most),
        };
        let opened = task.workspace.media_reader.open(&input.file, request);
        Ok(Pictures {
            task,
            media,
            frames: opened.map_err(|error| unreadable(media, &error))?,
        })
    }

    /// The next one, or `None` after the last.
    pub fn next(&mut self) -> Result<Option<Frame>, NoResult> {
        self.task.go_on()?;
        let next = self.frames.next_frame();
        Ok(next.map_err(|error| unreadable(self.media, &error))?)
    }

    /// The first one, which must be there.
    pub fn first(mut self) -> Result<Frame, NoResult> {
        self.next()?.ok_or_else(|| self.none().into())
    }

    /// Why there is nothing to work on if there is no picture at all.
    pub fn none(&self) -> JobFailure {
        let reason = "it has no picture".to_owned();
        unreadable(self.media, &MediaError::Decode { reason })
    }
}

fn unreadable(media: &MediaRef, error: &MediaError) -> JobFailure {
    invalid(format!("the input {}: {error}", media.blob))
}

/// A failure of the request itself.
pub(super) fn invalid(reason: impl Into<String>) -> JobFailure {
    JobFailure::new(FailureKind::InvalidRequest, reason)
}

/// The colour of `picture` at (`x`, `y`), whole numbers of which are the middles
/// of pixels, between those of the four pixels around it. Beyond its edge it is
/// black.
pub(super) fn blend(picture: &Frame, [x, y]: [f64; 2]) -> [f32; 3] {
    let (left, top) = (x.floor(), y.floor());
    let (right_share, bottom_share) = (x - left, y - top);
    let mut colour = [0.0; 3];
    for (column, row, share) in [
        (left, top, (1.0 - right_share) * (1.0 - bottom_share)),
        (left + 1.0, top, right_share * (1.0 - bottom_share)),
        (left, top + 1.0, (1.0 - right_share) * bottom_share),
        (left + 1.0, top + 1.0, right_share * bottom_share),
    ] {
        let within = (0.0..f64::from(picture.width)).contains(&column)
            && (0.0..f64::from(picture.height)).contains(&row);
        if within {
            let pixel = 3 * (row as usize * picture.width as usize + column as usize);
            for (sum, &sample) in colour.iter_mut().zip(&picture.data[pixel..pixel + 3]) {
                *sum += share * f64::from(sample);
            }
        }
    }
    // Whole levels, as the pictures a Model learnt from had.
    colour.map(|sum| sum.round() as f32)
}
