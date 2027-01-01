//! Getting a picture to fal. Its Models take PNG, JPEG and WebP, and such a
//! picture goes as it is. Any other goes as a PNG of what a screen shows.

use std::path::Path;

use studio_core::{
    FailureKind, Frame, FrameRequest, JobFailure, JobInput, JobWorkspace, MediaError, MediaRef,
    MediaSpec, PixelFormat, ProviderError,
};

use super::depth::{Services, apart, not_copied, written_in};
use super::storage::Upload;

const WHAT: &str = "picture";

/// What kind of file `media` is, if fal's Models take it as it is.
fn content_type(media: &MediaRef) -> Option<&'static str> {
    let MediaSpec::Image(image) = &media.spec else {
        return None;
    };
    match &*image.codec {
        "png" => Some("image/png"),
        "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// What tells the copy of `media` that is uploaded from `media`, if it is one.
pub(super) fn how(media: &MediaRef) -> &'static str {
    match content_type(media) {
        Some(_) => "",
        None => " as a PNG",
    }
}

impl Upload {
    /// `input`, a picture, or its copy in `workspace`, in `largest` bytes at most.
    pub async fn picture(
        input: &JobInput,
        largest: Option<u64>,
        workspace: &JobWorkspace,
    ) -> Result<Upload, ProviderError> {
        if !matches!(input.media.spec, MediaSpec::Image(_)) {
            return Err(unsupported("it takes a picture".to_owned()));
        }
        let content_type = content_type(&input.media);
        let (from, dir) = (input.file.clone(), workspace.dir.clone());
        let services = Services::of(workspace);
        let picture = apart(move |_| match content_type {
            Some(content_type) => {
                let length = std::fs::metadata(&from).map_err(|e| unreadable(&e))?;
                Ok(Upload {
                    what: WHAT,
                    content_type,
                    file: from,
                    length: length.len(),
                    _made: None,
                })
            }
            None => written_in(&dir, WHAT, "image/png", |made| {
                let shown = shown(&services, &from).map_err(|e| unreadable(&e))?;
                let written = services.writer.write_still(made, &shown);
                written.map_err(|error| not_copied(WHAT, &error.to_string()))
            }),
        });
        let picture = picture.await?;
        match largest {
            Some(largest) if picture.length > largest => Err(unsupported(format!(
                "its picture has {} bytes, and the Model takes {largest} at most",
                picture.length
            ))),
            _ => Ok(picture),
        }
    }
}

/// The picture in `file` as a screen shows it, with alpha only if it can be
/// seen through: not every Model makes something of that.
fn shown(services: &Services, file: &Path) -> Result<Frame, MediaError> {
    let request = FrameRequest::new(PixelFormat::Rgba8);
    let frame = services.reader.open(file, request)?.next_frame()?;
    let mut frame = frame.ok_or_else(|| MediaError::Decode {
        reason: "there is nothing in it".to_owned(),
    })?;
    let pixels = frame.data.as_chunks::<4>().0;
    if pixels.iter().all(|[.., alpha]| *alpha == u8::MAX) {
        frame.data = pixels
            .iter()
            .flat_map(|[r, g, b, _]| [*r, *g, *b])
            .collect();
        frame.format = PixelFormat::Rgb8;
    }
    Ok(frame)
}

fn unreadable(error: &dyn std::fmt::Display) -> ProviderError {
    let reason = format!("the picture can't be read: {error}");
    ProviderError::Failed(JobFailure::new(FailureKind::InvalidRequest, reason))
}

fn unsupported(reason: String) -> ProviderError {
    ProviderError::Unsupported { reason }
}
