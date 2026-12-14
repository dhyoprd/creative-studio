//! Lifting a per-frame operation over media (ADR-0015): the input's Frames
//! are read one at a time, mapped, and written losslessly as a new video, so
//! the media of a Node never has to fit in memory.

use std::fmt;

use crate::asset;
use crate::blobs::BlobStore;
use crate::exec::{ExecError, MediaRef, Supervisor};
use crate::media::{
    Frame, FrameRequest, MediaReader, MediaSink, MediaSpec, MediaWriter, VideoCodec, VideoEncoding,
};
use crate::time::Rational;

/// Reads `input` from `blobs` as `request` asks, and writes what `map` makes
/// of each of its Frames as an FFV1 video, ingested into `blobs`. The video
/// runs at the input's frame rate, a variable-rate input at its average; a
/// still gives one Frame, shown for a second. Stops between Frames once the
/// `supervisor` is cancelled, keeping nothing.
pub(crate) fn map_frames(
    blobs: &BlobStore,
    reader: &dyn MediaReader,
    writer: &dyn MediaWriter,
    supervisor: &dyn Supervisor,
    input: &MediaRef,
    request: FrameRequest,
    mut map: impl FnMut(Frame) -> Result<Frame, ExecError>,
) -> Result<MediaRef, ExecError> {
    let frame_rate = match &input.spec {
        MediaSpec::Video(video) => video.frame_rate,
        MediaSpec::Image(_) => Rational::whole(1),
    };
    let frame_time = frame_rate
        .recip()
        .ok_or_else(|| ExecError::failed("the input has no frame rate"))?;
    // Dropped with everything in it, however this ends.
    let workspace = blobs.workspace().map_err(failed("make a workspace"))?;
    let file = workspace.path().join("mapped.mkv");
    let mut frames = reader
        .open(&blobs.path(&input.blob), request)
        .map_err(failed("open the input"))?;
    let mut sink: Option<Box<dyn MediaSink>> = None;
    let mut index = 0;
    loop {
        if supervisor.is_cancelled() {
            return Err(ExecError::Cancelled);
        }
        let Some(frame) = frames.next_frame().map_err(failed("decode the input"))? else {
            break;
        };
        let mut mapped = map(frame)?;
        mapped.pts = frame_time
            .checked_mul(Rational::whole(index))
            .ok_or_else(|| ExecError::failed("the input is too long"))?;
        let sink = match &mut sink {
            Some(sink) => sink,
            // The first mapped Frame says what the video holds.
            None => {
                let encoding = VideoEncoding {
                    codec: VideoCodec::Ffv1,
                    width: mapped.width,
                    height: mapped.height,
                    frame_rate,
                    format: mapped.format,
                    color: mapped.color,
                };
                let created = writer.create(&file, &encoding);
                sink.insert(created.map_err(failed("write the output"))?)
            }
        };
        sink.write_frame(&mapped)
            .map_err(failed("write the output"))?;
        index += 1;
    }
    sink.ok_or_else(|| ExecError::failed("the input has no frames"))?
        .finish()
        .map_err(failed("write the output"))?;
    let ingested = asset::ingest(blobs, reader, &file).map_err(failed("ingest the output"))?;
    Ok(MediaRef {
        blob: ingested.blob,
        spec: ingested.spec,
    })
}

fn failed<E: fmt::Display>(doing: &str) -> impl FnOnce(E) -> ExecError {
    move |error| ExecError::failed(format!("cannot {doing}: {error}"))
}
