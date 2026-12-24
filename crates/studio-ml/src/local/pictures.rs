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
