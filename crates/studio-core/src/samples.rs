//! Some of the Frames of a video, evenly spread over it, in a video of their
//! own: enough to judge it by, without looking at every Frame.

use crate::asset;
use crate::blobs::BlobStore;
use crate::exec::{ExecError, MediaRef, Supervisor};
use crate::map_frames::failed;
use crate::media::{
    FrameRequest, MediaReader, MediaSink, MediaSpec, MediaWriter, PixelFormat, VideoCodec,
    VideoEncoding, VideoSpec,
};
use crate::time::Rational;

/// The most Frames there are samples of.
pub(crate) const MOST: u32 = 60;
/// How many there are of a second, if that is not too many.
pub(crate) const A_SECOND: u32 = 2;
/// No sample is wider or higher. A face that can be told in a larger Frame can
/// be told in this.
const MAX_SIZE: (u32, u32) = (1920, 1920);

/// Frames of some media.
pub(crate) struct Samples {
    /// A video of them, or the media itself if it is a still.
    pub(crate) media: MediaRef,
    /// When each of them shows in the media they are of.
    pub(crate) times: Vec<Rational>,
}

/// How samples are read, and how they were written.
pub(crate) fn request() -> FrameRequest {
    FrameRequest {
        max_size: Some(MAX_SIZE),
        ..FrameRequest::new(PixelFormat::Rgb8)
    }
}

/// When to look at a video this long: twice a second from the start on, or
/// [`MOST`] times evenly spread.
fn times(duration: Rational) -> Vec<Rational> {
    let seconds = duration.num() as f64 / f64::from(duration.den());
    let twice = (seconds * f64::from(A_SECOND)).ceil();
    let count = (twice as u32).clamp(1, MOST);
    let step = match twice <= f64::from(MOST) {
        true => Rational::new(1, A_SECOND).ok(),
        false => Rational::new(1, MOST)
            .ok()
            .and_then(|part| part.checked_mul(duration)),
    };
    let time = |at: u32| step?.checked_mul(Rational::whole(i64::from(at)));
    (0..count).filter_map(time).collect()
}

/// Samples of `media`, which has a picture, ingested into `blobs`. Stops
/// between two Frames once the `supervisor` is cancelled.
pub(crate) fn of(
    media: &MediaRef,
    blobs: &BlobStore,
    reader: &dyn MediaReader,
    writer: &dyn MediaWriter,
    supervisor: &dyn Supervisor,
) -> Result<Samples, ExecError> {
    let video = match &media.spec {
        MediaSpec::Video(video) => video,
        MediaSpec::Image(_) => {
            return Ok(Samples {
                media: media.clone(),
                times: vec![Rational::ZERO],
            });
        }
        MediaSpec::Audio(_) => return Err(ExecError::failed("audio has no Frames")),
        MediaSpec::Mesh(_) | MediaSpec::Splat(_) => {
            return Err(ExecError::failed("3D media has no Frames"));
        }
    };
    // Dropped with everything in it, however this ends.
    let workspace = blobs.workspace().map_err(failed("make a workspace"))?;
    let file = workspace.path().join("samples.mkv");
    let mut frames = reader
        .open(&blobs.path(&media.blob), request())
        .map_err(failed("open the video"))?;
    let mut sink: Option<Box<dyn MediaSink>> = None;
    let mut found: Vec<Rational> = Vec::new();
    for time in times(video.duration) {
        if supervisor.is_cancelled() {
            return Err(ExecError::Cancelled);
        }
        let frame = frames.frame_at(time).map_err(failed("decode the video"))?;
        let Some(frame) = frame else { break };
        // One that shows for longer than a step is one sample.
        if found.last().is_some_and(|&last| frame.pts <= last) {
            continue;
        }
        found.push(frame.pts);
        let sink = match &mut sink {
            Some(sink) => sink,
            None => {
                let encoding = VideoEncoding {
                    codec: VideoCodec::Ffv1,
                    width: frame.width,
                    height: frame.height,
                    frame_rate: rate(video),
                    format: frame.format,
                    color: frame.color,
                };
                let created = writer.create_timed(&file, &encoding, video.duration);
                sink.insert(created.map_err(failed("write the samples"))?)
            }
        };
        sink.write_frame(&frame)
            .map_err(failed("write the samples"))?;
    }
    let sink = sink.ok_or_else(|| ExecError::failed("the video has no Frames"))?;
    sink.finish().map_err(failed("write the samples"))?;
    let ingested = asset::ingest(blobs, reader, &file).map_err(failed("ingest the samples"))?;
    Ok(Samples {
        media: MediaRef {
            blob: ingested.blob,
            spec: ingested.spec,
        },
        times: found,
    })
}

/// About how many samples of `video` there are a second.
fn rate(video: &VideoSpec) -> Rational {
    let most = Rational::whole(i64::from(A_SECOND));
    let spread = (video.duration.recip()).and_then(|a| a.checked_mul(Rational::whole(MOST.into())));
    spread.map_or(most, |spread| spread.min(most))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_are_two_samples_a_second_or_sixty_evenly_spread() {
        let half = |halves: i64| Rational::new(halves, 2).unwrap();
        assert_eq!(times(half(3)), [half(0), half(1), half(2)]);
        assert_eq!(times(Rational::new(1, 24).unwrap()), [half(0)]);
        assert_eq!(times(Rational::whole(30)).len(), 60);
        let long = times(Rational::whole(120));
        assert_eq!(long.len(), 60);
        assert_eq!(long[59], Rational::whole(118));
    }
}
