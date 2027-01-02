//! Lifting a per-frame operation over media (ADR-0015): the input's Frames
//! are read one at a time, mapped, and written losslessly as they came, so the
//! media of a Node never has to fit in memory. A video that is drawn from
//! something else is written the same way. The first mapped Frame is
//! previewed (ADR-0018); staging device Frames joins with `HostStager`, and
//! until then every Frame is in host memory.

use std::fmt;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use crate::asset;
use crate::blobs::BlobStore;
use crate::exec::{ExecError, MediaRef, Supervisor, Value, Values};
use crate::media::{
    Frame, FrameRequest, MediaReader, MediaSink, MediaSpec, MediaWriter, VideoCodec, VideoEncoding,
};
use crate::preview::PreviewSink;
use crate::time::Rational;

/// Where a per-frame operation's media comes from and goes.
pub(crate) struct FrameIo<'a> {
    /// The project's bundle, which the output is ingested into.
    pub(crate) blobs: &'a BlobStore,
    pub(crate) reader: &'a dyn MediaReader,
    pub(crate) writer: &'a dyn MediaWriter,
    /// Where the first mapped Frame is previewed, if it is.
    pub(crate) previews: Option<&'a dyn PreviewSink>,
}

impl FrameIo<'_> {
    /// Previews `frame`, the first that is made, on a stream of its own.
    fn preview(&self, supervisor: &dyn Supervisor, frame: &Frame) {
        if let Some(previews) = self.previews {
            let stream = previews.open_stream();
            previews.push(stream, frame);
            supervisor.previewed(stream, frame.pts);
        }
    }

    /// Ingests `file`, which is made.
    fn keep(&self, file: &Path) -> Result<MediaRef, ExecError> {
        let ingested = asset::ingest(self.blobs, self.reader, file);
        let ingested = ingested.map_err(failed("ingest the output"))?;
        Ok(MediaRef {
            blob: ingested.blob,
            spec: ingested.spec,
        })
    }
}

/// Reads `input` from `io.blobs` as `request` asks, and writes what `map`
/// makes of each of its Frames, ingested into `io.blobs`: a video as FFV1, each
/// Frame at the time it had, and a still as a PNG. A video is cut at `end`, if
/// there is one, and else is as long as it was. The first mapped Frame goes to
/// `io.previews` on a stream of its own, which the `supervisor` is told of.
/// Stops between Frames, or before it keeps the output, once the `supervisor`
/// is cancelled.
pub(crate) fn map_frames(
    io: &FrameIo<'_>,
    supervisor: &dyn Supervisor,
    input: &MediaRef,
    request: FrameRequest,
    end: Option<Rational>,
    mut map: impl FnMut(Frame) -> Result<Frame, ExecError>,
) -> Result<MediaRef, ExecError> {
    let video = match &input.spec {
        MediaSpec::Video(video) => Some(video),
        MediaSpec::Image(_) => None,
        // Compile refuses the connection that would bring it here.
        MediaSpec::Audio(_) => return Err(ExecError::failed("audio has no Frames")),
        MediaSpec::Mesh(_) | MediaSpec::Splat(_) => {
            return Err(ExecError::failed("3D media has no Frames"));
        }
    };
    let end = end.or(video.map(|video| video.duration));
    // Dropped with everything in it, however this ends.
    let workspace = io.blobs.workspace().map_err(failed("make a workspace"))?;
    let file = workspace.path().join(match video {
        Some(_) => "mapped.mkv",
        None => "mapped.png",
    });
    let mut frames = io
        .reader
        .open(&io.blobs.path(&input.blob), request)
        .map_err(failed("open the input"))?;
    let mut sink: Option<Box<dyn MediaSink>> = None;
    let mut has_any = false;
    loop {
        if supervisor.is_cancelled() {
            return Err(ExecError::Cancelled);
        }
        let Some(frame) = frames.next_frame().map_err(failed("decode the input"))? else {
            break;
        };
        if has_any && end.is_some_and(|end| frame.pts >= end) {
            break;
        }
        let pts = frame.pts;
        let mapped = Frame { pts, ..map(frame)? };
        if !has_any {
            io.preview(supervisor, &mapped);
        }
        has_any = true;
        let sink = match (&mut sink, video, end) {
            (Some(sink), ..) => sink,
            // The first mapped Frame says what the video holds.
            (None, Some(video), Some(end)) => {
                let encoding = lossless(&mapped, video.frame_rate);
                let created = io.writer.create_timed(&file, &encoding, end);
                sink.insert(created.map_err(failed("write the output"))?)
            }
            (None, ..) => {
                let written = io.writer.write_still(&file, &mapped);
                written.map_err(failed("write the output"))?;
                break;
            }
        };
        sink.write_frame(&mapped)
            .map_err(failed("write the output"))?;
    }
    if !has_any {
        return Err(ExecError::failed("the input has no frames"));
    }
    // A still is over after its Frame, with no look at this in between.
    if supervisor.is_cancelled() {
        return Err(ExecError::Cancelled);
    }
    if let Some(sink) = sink {
        sink.finish().map_err(failed("write the output"))?;
    }
    io.keep(&file)
}

/// Media that a Node made and that isn't in the project's bundle yet. It is deleted when
/// dropped, and [`ExecCtx::keep_outputs`] ingests it.
///
/// [`ExecCtx::keep_outputs`]: crate::ExecCtx::keep_outputs
#[must_use = "it is deleted unless it is kept"]
pub struct Unkept {
    _folder: TempDir,
    file: PathBuf,
}

/// Ingests what was `made` for each output port into `io.blobs`, or nothing of it once
/// the `supervisor` is cancelled or if any of it is refused. What is there of it if the
/// disk fails at the very end is swept when the project is next opened.
pub(crate) fn keep_outputs(
    io: &FrameIo<'_>,
    supervisor: &dyn Supervisor,
    made: &[(&str, Unkept)],
) -> Result<Values, ExecError> {
    let goes_on = || match supervisor.is_cancelled() {
        true => Err(ExecError::Cancelled),
        false => Ok(()),
    };
    let prepared = made.iter().map(|(port, made)| {
        goes_on()?;
        let prepared = asset::prepare(io.blobs, io.reader, &made.file);
        Ok((port, prepared.map_err(failed("ingest the output"))?))
    });
    let prepared = prepared.collect::<Result<Vec<_>, _>>()?;
    goes_on()?;
    let kept = prepared.into_iter().map(|(port, prepared)| {
        let kept = prepared.place().map_err(failed("ingest the output"))?;
        let media = MediaRef {
            blob: kept.blob,
            spec: kept.spec,
        };
        Ok(((*port).to_owned(), Value::Media(media)))
    });
    kept.collect()
}

/// Writes `frames` Frames, each as `draw` draws it by its number and time, as an
/// FFV1 video at `rate`. The first goes to `io.previews` as that of [`map_frames`]
/// does. Stops between Frames once the `supervisor` is cancelled.
pub(crate) fn make_video(
    io: &FrameIo<'_>,
    supervisor: &dyn Supervisor,
    rate: Rational,
    frames: u32,
    mut draw: impl FnMut(u32, Rational) -> Result<Frame, ExecError>,
) -> Result<Unkept, ExecError> {
    let length = rate
        .recip()
        .ok_or_else(|| ExecError::failed("a video has no Frames at a rate of 0"))?;
    let folder = io.blobs.workspace().map_err(failed("make a workspace"))?;
    let file = folder.path().join("made.mkv");
    let mut sink: Option<Box<dyn MediaSink>> = None;
    for number in 0..frames {
        if supervisor.is_cancelled() {
            return Err(ExecError::Cancelled);
        }
        let pts = length.checked_mul(Rational::whole(number.into()));
        let pts = pts.ok_or_else(|| ExecError::failed("the video is too long"))?;
        let frame = Frame {
            pts,
            ..draw(number, pts)?
        };
        let sink = match &mut sink {
            Some(sink) => sink,
            None => {
                io.preview(supervisor, &frame);
                let encoding = lossless(&frame, rate);
                let created = io.writer.create(&file, &encoding);
                sink.insert(created.map_err(failed("write the output"))?)
            }
        };
        sink.write_frame(&frame)
            .map_err(failed("write the output"))?;
    }
    if supervisor.is_cancelled() {
        return Err(ExecError::Cancelled);
    }
    let sink = sink.ok_or_else(|| ExecError::failed("the video it makes has no Frames"))?;
    sink.finish().map_err(failed("write the output"))?;
    Ok(Unkept {
        _folder: folder,
        file,
    })
}

/// Writes `frame` as a lossless PNG still, previewing it on `io.previews` as
/// [`make_video`] does, unless the `supervisor` is cancelled.
pub(crate) fn make_still(
    io: &FrameIo<'_>,
    supervisor: &dyn Supervisor,
    frame: Frame,
) -> Result<Unkept, ExecError> {
    if supervisor.is_cancelled() {
        return Err(ExecError::Cancelled);
    }
    let frame = Frame {
        pts: Rational::ZERO,
        ..frame
    };
    io.preview(supervisor, &frame);
    let folder = io.blobs.workspace().map_err(failed("make a workspace"))?;
    let file = folder.path().join("made.png");
    io.writer
        .write_still(&file, &frame)
        .map_err(failed("write the output"))?;
    Ok(Unkept {
        _folder: folder,
        file,
    })
}

/// How a video of Frames like `frame` is written so that each is read as it was.
fn lossless(frame: &Frame, frame_rate: Rational) -> VideoEncoding {
    VideoEncoding {
        codec: VideoCodec::Ffv1,
        width: frame.width,
        height: frame.height,
        frame_rate,
        format: frame.format,
        color: frame.color,
    }
}

/// What an error is as a Node's, having failed at `doing` something.
pub(crate) fn failed<E: fmt::Display>(doing: &str) -> impl FnOnce(E) -> ExecError {
    move |error| ExecError::failed(format!("cannot {doing}: {error}"))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::blobs::BlobHash;
    use crate::media::{
        ColorMeta, ColorRange, FrameStream, ImageSpec, MediaError, PixelFormat, VideoSpec,
        YuvMatrix,
    };

    use crate::preview::FrameStreamId;

    struct NoPreviews;

    impl PreviewSink for NoPreviews {
        fn open_stream(&self) -> FrameStreamId {
            FrameStreamId(0)
        }

        fn push(&self, _: FrameStreamId, _: &Frame) {}
    }

    /// A reader of two-frame media, and a writer that keeps nothing.
    struct TwoFrames;

    struct Stream {
        spec: MediaSpec,
        left: u32,
    }

    fn spec() -> MediaSpec {
        MediaSpec::Video(VideoSpec {
            width: 1,
            height: 1,
            codec: "fake".to_owned(),
            frame_rate: Rational::whole(2),
            frames: 2,
            duration: Rational::whole(1),
            sound: None,
        })
    }

    impl MediaReader for TwoFrames {
        fn probe(&self, _: &Path) -> Result<MediaSpec, MediaError> {
            Ok(spec())
        }

        fn open(&self, _: &Path, _: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
            Ok(Box::new(Stream {
                spec: spec(),
                left: 2,
            }))
        }
    }

    impl FrameStream for Stream {
        fn spec(&self) -> &MediaSpec {
            &self.spec
        }

        fn seek(&mut self, _: Rational) -> Result<(), MediaError> {
            Ok(())
        }

        fn frame_at(&mut self, _: Rational) -> Result<Option<Frame>, MediaError> {
            unimplemented!("map_frames reads frames in order")
        }

        fn next_frame(&mut self) -> Result<Option<Frame>, MediaError> {
            if self.left == 0 {
                return Ok(None);
            }
            self.left -= 1;
            Ok(Some(Frame {
                pts: Rational::ZERO,
                width: 1,
                height: 1,
                format: PixelFormat::Rgb8,
                color: ColorMeta {
                    matrix: YuvMatrix::Bt709,
                    range: ColorRange::Full,
                },
                data: vec![0; 3],
            }))
        }
    }

    impl MediaWriter for TwoFrames {
        fn create(&self, _: &Path, _: &VideoEncoding) -> Result<Box<dyn MediaSink>, MediaError> {
            unimplemented!("map_frames keeps each Frame's time")
        }

        fn create_timed(
            &self,
            _: &Path,
            _: &VideoEncoding,
            _: Rational,
        ) -> Result<Box<dyn MediaSink>, MediaError> {
            Ok(Box::new(TwoFrames))
        }

        fn write_still(&self, _: &Path, _: &Frame) -> Result<(), MediaError> {
            Ok(())
        }
    }

    impl MediaSink for TwoFrames {
        fn write_frame(&mut self, _: &Frame) -> Result<(), MediaError> {
            Ok(())
        }

        fn finish(self: Box<Self>) -> Result<(), MediaError> {
            Ok(())
        }
    }

    #[test]
    fn a_cancel_during_the_only_frame_of_a_still_keeps_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::new(dir.path().to_owned());
        let still = MediaSpec::Image(ImageSpec {
            width: 2,
            height: 1,
            codec: "fake".to_owned(),
        });
        let input = MediaRef {
            blob: BlobHash::of(b"input"),
            spec: still,
        };
        let cancel = AtomicBool::new(false);

        let io = FrameIo {
            blobs: &blobs,
            reader: &TwoFrames,
            writer: &TwoFrames,
            previews: None,
        };
        let request = FrameRequest::new(PixelFormat::Rgb8);
        let result = map_frames(&io, &cancel, &input, request, None, |frame| {
            cancel.store(true, Ordering::Relaxed);
            Ok(frame)
        });

        assert_eq!(result, Err(ExecError::Cancelled));
    }

    #[test]
    fn a_cancel_stops_between_frames_and_keeps_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::new(dir.path().to_owned());
        let input = MediaRef {
            blob: BlobHash::of(b"input"),
            spec: spec(),
        };
        let cancel = AtomicBool::new(false);
        let mut mapped = 0;

        let io = FrameIo {
            blobs: &blobs,
            reader: &TwoFrames,
            writer: &TwoFrames,
            previews: Some(&NoPreviews),
        };
        let result = map_frames(
            &io,
            &cancel,
            &input,
            FrameRequest::new(PixelFormat::Rgb8),
            None,
            |frame| {
                mapped += 1;
                cancel.store(true, Ordering::Relaxed);
                Ok(frame)
            },
        );

        assert_eq!(result, Err(ExecError::Cancelled));
        assert_eq!(mapped, 1);
        let staging = dir.path().join(".staging");
        assert_eq!(std::fs::read_dir(staging).unwrap().count(), 0);
    }

    /// Takes anything for the same video, and does something else the second time.
    struct AtTheSecond<F>(AtomicBool, F);

    impl<F: Fn() -> Result<(), MediaError> + Send + Sync> MediaReader for AtTheSecond<F> {
        fn probe(&self, _: &Path) -> Result<MediaSpec, MediaError> {
            if self.0.swap(true, Ordering::Relaxed) {
                (self.1)()?;
            }
            Ok(spec())
        }

        fn open(&self, _: &Path, _: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
            unimplemented!("what is kept is only probed")
        }
    }

    /// Keeps two outputs with `reader`. Returns what came of it, and how many folders of
    /// blobs there are then.
    fn keep_two(
        reader: &dyn MediaReader,
        cancel: &AtomicBool,
    ) -> (Result<Values, ExecError>, usize) {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::new(dir.path().to_owned());
        let io = FrameIo {
            blobs: &blobs,
            reader,
            writer: &TwoFrames,
            previews: None,
        };
        let made = ["guide", "depth"].map(|port| {
            let folder = blobs.workspace().unwrap();
            let file = folder.path().join("made.png");
            std::fs::write(&file, port).unwrap();
            let _folder = folder;
            (port, Unkept { _folder, file })
        });
        let kept = keep_outputs(&io, cancel, &made);
        drop(made);
        let folders = std::fs::read_dir(dir.path()).unwrap();
        let folders = folders.filter(|entry| entry.as_ref().unwrap().file_name() != ".staging");
        (kept, folders.count())
    }

    #[test]
    fn outputs_are_kept_together() {
        let cancel = AtomicBool::new(false);

        let (kept, folders) = keep_two(&TwoFrames, &cancel);

        let ports = kept.unwrap().into_keys();
        assert_eq!(ports.collect::<Vec<_>>(), ["depth", "guide"]);
        assert_eq!(folders, 2);
    }

    #[test]
    fn a_cancel_while_outputs_are_got_ready_keeps_none() {
        let cancel = AtomicBool::new(false);
        let cancelling = AtTheSecond(AtomicBool::new(false), || {
            cancel.store(true, Ordering::Relaxed);
            Ok(())
        });

        assert_eq!(
            keep_two(&cancelling, &cancel),
            (Err(ExecError::Cancelled), 0)
        );
    }

    #[test]
    fn an_output_that_is_refused_has_none_kept() {
        let cancel = AtomicBool::new(false);
        let refusing = AtTheSecond(AtomicBool::new(false), || {
            Err(MediaError::Unreadable {
                reason: "the disk is gone".to_owned(),
            })
        });

        let (kept, folders) = keep_two(&refusing, &cancel);

        assert!(matches!(kept, Err(ExecError::Failed { .. })), "{kept:?}");
        assert_eq!(folders, 0);
    }
}
