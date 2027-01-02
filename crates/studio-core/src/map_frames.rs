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
    Frame, FrameRequest, FrameStream, MediaReader, MediaSink, MediaSpec, MediaWriter, SampleStream,
    SoundFormat, VideoCodec, VideoEncoding, VideoSound,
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
        Ok(ingested.into())
    }
}

/// Media whose Frames are read, and how.
#[derive(Debug, Clone, Copy)]
pub struct FramesOf<'a> {
    pub media: &'a MediaRef,
    pub request: FrameRequest,
}

/// Media that is gone through together, for
/// [`ExecCtx::map_together`](crate::ExecCtx::map_together).
#[derive(Debug, Clone, Copy)]
pub struct Together<'a> {
    /// Each of its Frames is mapped, and what comes of it has its time and lasts as
    /// long.
    pub lead: FramesOf<'a>,
    /// What is read beside it: of a still always its Frame, and of a video the one
    /// that shows at the time.
    pub beside: &'a [FramesOf<'a>],
    /// Whether the sound of a `lead` that has one goes along with its Frames.
    pub keeps_sound: bool,
}

/// How far apart two containers can put Frames that start at the same time: each
/// keeps times to the millisecond, or better.
const ROUNDING: (i64, u32) = (1, 1000);

/// The Frames of media read beside another.
struct Beside {
    stream: Box<dyn FrameStream>,
    /// When a video is over. A still has no end.
    end: Option<Rational>,
    /// The Frame that shows, or `None` once it is over.
    shown: Option<Frame>,
}

impl Beside {
    fn open(io: &FrameIo<'_>, read: &FramesOf<'_>) -> Result<Beside, ExecError> {
        let end = match &read.media.spec {
            MediaSpec::Video(video) => Some(video.duration),
            MediaSpec::Image(_) => None,
            other => return Err(frameless(other)),
        };
        let mut stream = open(io, read)?;
        let shown = match end {
            Some(_) => None,
            None => stream.next_frame().map_err(failed("decode the input"))?,
        };
        Ok(Beside { stream, end, shown })
    }

    fn go_to(&mut self, time: Rational) -> Result<(), ExecError> {
        let Some(end) = self.end else {
            return Ok(());
        };
        if time >= end {
            self.shown = None;
            return Ok(());
        }
        // The Frame that starts here may say that it starts a moment later.
        let (num, den) = ROUNDING;
        let rounding = Rational::new(num, den).expect("a non-zero denominator");
        let time = time.checked_add(rounding).unwrap_or(time);
        let shown = self.stream.frame_at(time);
        self.shown = shown.map_err(failed("decode the input"))?;
        Ok(())
    }
}

/// The sound that goes along with Frames being written.
struct Along {
    stream: Box<dyn SampleStream>,
    format: SoundFormat,
    /// How many samples of each channel are written, and where it is cut if it is.
    written: u64,
    cut: Option<u64>,
    block: Vec<f32>,
}

/// The samples of each channel that are copied at a time.
const BLOCK: usize = 8192;

impl Along {
    /// The sound of the `media`, unless it has none. It is cut at `end`, if there is
    /// one, and else is as long as it was, past the last Frame too.
    fn of(
        io: &FrameIo<'_>,
        supervisor: &dyn Supervisor,
        media: &MediaRef,
        end: Option<Rational>,
    ) -> Result<Option<Along>, ExecError> {
        let MediaSpec::Video(video) = &media.spec else {
            return Ok(None);
        };
        let file = io.blobs.path(&media.blob);
        let sound = match &video.sound {
            Some(sound) => Some(sound.clone()),
            None => {
                let cancelled = || supervisor.is_cancelled();
                let measured = (io.reader)
                    .measure_sound(&file, &cancelled)
                    .map_err(failed("measure the sound"))?;
                goes_on(supervisor)?;
                measured
            }
        };
        let Some(VideoSound::Heard(sound)) = sound else {
            return Ok(None);
        };
        let format = SoundFormat::of(&sound);
        let opened = io.reader.open_sound(&file, format);
        Ok(Some(Along {
            stream: opened.map_err(failed("open the sound"))?,
            format,
            written: 0,
            cut: end.map(|end| format.first_sample(end)),
            block: vec![0.0; BLOCK * format.layout.channels()],
        }))
    }

    /// Copies the sound into `sink` past `time`, or to its end.
    fn copy(
        &mut self,
        sink: &mut dyn MediaSink,
        supervisor: &dyn Supervisor,
        time: Option<Rational>,
    ) -> Result<(), ExecError> {
        let until = time.map_or(u64::MAX, |time| self.format.first_sample(time));
        let until = until.min(self.cut.unwrap_or(u64::MAX));
        let channels = self.format.layout.channels();
        while self.written < until {
            goes_on(supervisor)?;
            let left = self.cut.map_or(u64::MAX, |cut| cut - self.written);
            let room = usize::try_from(left).unwrap_or(BLOCK).min(BLOCK);
            let read = self.stream.read(&mut self.block[..room * channels]);
            let read = read.map_err(failed("decode the sound"))?;
            if read == 0 {
                break;
            }
            let samples = &self.block[..read * channels];
            sink.write_sound(samples)
                .map_err(failed("write the sound"))?;
            self.written += read as u64;
        }
        Ok(())
    }
}

fn open(io: &FrameIo<'_>, read: &FramesOf<'_>) -> Result<Box<dyn FrameStream>, ExecError> {
    let opened = io
        .reader
        .open(&io.blobs.path(&read.media.blob), read.request);
    opened.map_err(failed("open the input"))
}

/// What is wrong with media that was given as something with Frames. Compile refuses
/// the connection that would bring it.
fn frameless(spec: &MediaSpec) -> ExecError {
    ExecError::failed(match spec {
        MediaSpec::Audio(_) => "audio has no Frames",
        _ => "3D media has no Frames",
    })
}

fn goes_on(supervisor: &dyn Supervisor) -> Result<(), ExecError> {
    match supervisor.is_cancelled() {
        true => Err(ExecError::Cancelled),
        false => Ok(()),
    }
}

/// Reads `input` from `io.blobs` as `request` asks, and writes what `map`
/// makes of each of its Frames, as [`map_together`] does. A video is cut at `end`, if
/// there is one, and else is as long as it was.
pub(crate) fn map_frames(
    io: &FrameIo<'_>,
    supervisor: &dyn Supervisor,
    input: &MediaRef,
    request: FrameRequest,
    end: Option<Rational>,
    mut map: impl FnMut(Frame) -> Result<Frame, ExecError>,
) -> Result<MediaRef, ExecError> {
    let alone = Together {
        lead: FramesOf {
            media: input,
            request,
        },
        beside: &[],
        keeps_sound: false,
    };
    map_together(io, supervisor, &alone, end, |frame, _| map(frame))
}

/// Writes what `map` makes of each Frame of the lead of `read` and of those that
/// show beside it at the time, `None` of a video that is over. It is ingested into
/// `io.blobs`: a video as FFV1, each Frame at the time it had, and a still as a PNG. A
/// video is cut at `end`, if there is one, and else is as long as the lead. The first
/// mapped Frame goes to `io.previews` on a stream of its own, which the `supervisor` is
/// told of. Stops between Frames, or before it keeps the output, once the `supervisor`
/// is cancelled.
pub(crate) fn map_together(
    io: &FrameIo<'_>,
    supervisor: &dyn Supervisor,
    read: &Together<'_>,
    end: Option<Rational>,
    mut map: impl FnMut(Frame, &[Option<&Frame>]) -> Result<Frame, ExecError>,
) -> Result<MediaRef, ExecError> {
    let input = read.lead.media;
    let video = match &input.spec {
        MediaSpec::Video(video) => Some(video),
        MediaSpec::Image(_) => None,
        other => return Err(frameless(other)),
    };
    // Dropped with everything in it, however this ends.
    let workspace = io.blobs.workspace().map_err(failed("make a workspace"))?;
    let file = workspace.path().join(match video {
        Some(_) => "mapped.mkv",
        None => "mapped.png",
    });
    let mut frames = open(io, &read.lead)?;
    let beside = read.beside.iter().map(|read| Beside::open(io, read));
    let mut beside = beside.collect::<Result<Vec<_>, _>>()?;
    let mut sound = match read.keeps_sound {
        true => Along::of(io, supervisor, input, end)?,
        false => None,
    };
    let end = end.or(video.map(|video| video.duration));
    let mut sink: Option<Box<dyn MediaSink>> = None;
    let mut has_any = false;
    loop {
        goes_on(supervisor)?;
        let Some(frame) = frames.next_frame().map_err(failed("decode the input"))? else {
            break;
        };
        if has_any && end.is_some_and(|end| frame.pts >= end) {
            break;
        }
        let pts = frame.pts;
        for beside in &mut beside {
            beside.go_to(pts)?;
            goes_on(supervisor)?;
        }
        let shown: Vec<_> = beside.iter().map(|beside| beside.shown.as_ref()).collect();
        let mapped = Frame {
            pts,
            ..map(frame, &shown)?
        };
        goes_on(supervisor)?;
        if !has_any {
            io.preview(supervisor, &mapped);
        }
        has_any = true;
        let sink = match (&mut sink, video, end) {
            (Some(sink), ..) => sink,
            // The first mapped Frame says what the video holds.
            (None, Some(video), Some(end)) => {
                let encoding = lossless(&mapped, video.frame_rate);
                let created = match &sound {
                    Some(sound) => {
                        (io.writer).create_timed_with_sound(&file, &encoding, end, sound.format)
                    }
                    None => io.writer.create_timed(&file, &encoding, end),
                };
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
        if let Some(sound) = &mut sound {
            sound.copy(&mut **sink, supervisor, Some(pts))?;
        }
    }
    if !has_any {
        return Err(ExecError::failed("the input has no frames"));
    }
    // A still is over after its Frame, with no look at this in between.
    goes_on(supervisor)?;
    if let Some(mut sink) = sink {
        if let Some(sound) = &mut sound {
            sound.copy(&mut *sink, supervisor, None)?;
        }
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
    let prepared = made.iter().map(|(port, made)| {
        goes_on(supervisor)?;
        let prepared = asset::prepare(io.blobs, io.reader, &made.file);
        Ok((port, prepared.map_err(failed("ingest the output"))?))
    });
    let prepared = prepared.collect::<Result<Vec<_>, _>>()?;
    goes_on(supervisor)?;
    let kept = prepared.into_iter().map(|(port, prepared)| {
        let kept = prepared.place().map_err(failed("ingest the output"))?;
        Ok(((*port).to_owned(), Value::Media(kept.into())))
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
        goes_on(supervisor)?;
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
    goes_on(supervisor)?;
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
    goes_on(supervisor)?;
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
