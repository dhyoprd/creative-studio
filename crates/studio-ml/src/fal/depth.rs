//! Depth maps of videos on fal: the copy of a video that its Model is given,
//! and the map that is made of its answer.
//!
//! What fal takes and gives back is a video of one rate, compressed with
//! loss. So the Model gets a copy with the same Frames one after another, as
//! many a second as fit the video's length, and every Frame of its answer is
//! given the time of the one it is the map of. That way nothing depends on
//! how fal reads a video whose rate varies, whose picture is turned, or whose
//! format it can't decode, which none of its pages say. The copy has no sound
//! and says nothing about where the video is from.
//!
//! - The copy loses a little ([`VideoCodec::Vp9Fine`]), as there is no
//!   lossless format that fal takes.
//! - fal's answer is H.264, which loses a little too. From there on nothing
//!   more is lost: the map is kept as FFV1.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use candle_core::{Device, Tensor};
use serde::{Deserialize, Serialize};
use studio_core::{
    CancelSignal, ColorMeta, ColorRange, FailureKind, Frame, FrameRequest, JobFailure, JobInput,
    JobWorkspace, MediaError, MediaReader, MediaSpec, MediaWriter, PixelFormat, ProviderError,
    Rational, VideoCodec, VideoEncoding,
};
use tokio::task::spawn_blocking;

use super::storage::Upload;

/// The largest copy, along the longer and the shorter side. fal says of the
/// size of its answer: "'auto' preserves input (max 1080p)", so more would be
/// uploaded for nothing. The Model itself sees far less.
const LARGEST: (u32, u32) = (1920, 1080);

/// The longest side that is believed of a handle.
const LONGEST_SIDE: u32 = 1 << 15;

/// What has to be known of a video to make its map of fal's answer. A Job's
/// handle keeps it, as a Job that is resumed no longer has its video.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Source {
    width: u32,
    height: u32,
    /// The average, if it varies.
    frame_rate: Rational,
    /// How long its Frames show, in seconds, each with how many in a row do.
    shows: Vec<(u32, Rational)>,
}

/// Why there is no map of what fal answered.
pub(super) enum NoMap {
    /// The answer isn't the map of the video, however often it is fetched.
    Wrong(JobFailure),
    /// It can't be written down here.
    Unwritten(JobFailure),
}

impl Source {
    /// The video `input` is, if it has `most` Frames or fewer. All of them
    /// are decoded for this, as nothing else says when each one starts.
    pub async fn of(
        input: &JobInput,
        most: u64,
        workspace: &JobWorkspace,
    ) -> Result<Source, ProviderError> {
        let MediaSpec::Video(video) = &input.media.spec else {
            return Err(unsupported("it takes a video".to_owned()));
        };
        let too_many = |frames| {
            unsupported(format!(
                "it takes a video of at most {most} Frames, not {frames}"
            ))
        };
        if video.frames > most {
            return Err(too_many(video.frames));
        }
        let (video, file) = (video.clone(), input.file.clone());
        let reader = workspace.media_reader.clone();
        let starts = apart(move |stop| starts(&*reader, &file, stop)).await?;
        let frames = starts.len() as u64;
        if frames > most {
            return Err(too_many(frames));
        }
        let ends = starts.iter().skip(1).copied().chain([video.duration]);
        let mut shows: Vec<(u32, Rational)> = Vec::new();
        for (start, end) in starts.iter().zip(ends) {
            let length = end.checked_sub(*start).unwrap_or(Rational::ZERO);
            match shows.last_mut() {
                Some((count, last)) if *last == length => *count += 1,
                _ => shows.push((1, length)),
            }
        }
        let source = Source {
            width: video.width,
            height: video.height,
            frame_rate: video.frame_rate,
            shows,
        };
        if !source.is_sound(most) {
            return Err(unsupported("its video has no Frames to map".to_owned()));
        }
        Ok(source)
    }

    /// Whether this can be the source of a map. A handle comes from a file.
    pub fn is_sound(&self, most: u64) -> bool {
        let sides = 1..=LONGEST_SIDE;
        let shown = |(count, length): &(u32, Rational)| *count > 0 && *length >= Rational::ZERO;
        sides.contains(&self.width)
            && sides.contains(&self.height)
            && self.frame_rate > Rational::ZERO
            && self.shows.iter().all(shown)
            && (1..=most).contains(&self.frames())
            && self.starts().is_some_and(|(_, end)| end > Rational::ZERO)
    }

    fn frames(&self) -> u64 {
        self.shows.iter().map(|(count, _)| u64::from(*count)).sum()
    }

    /// When each Frame starts, and when the last one stops.
    fn starts(&self) -> Option<(Vec<Rational>, Rational)> {
        let (mut starts, mut now) = (Vec::new(), Rational::ZERO);
        for (count, length) in &self.shows {
            for _ in 0..*count {
                starts.push(now);
                now = now.checked_add(*length)?;
            }
        }
        Some((starts, now))
    }

    /// How many Frames a second a copy has that lasts as long as this.
    fn even_rate(&self) -> Option<Rational> {
        let (_, end) = self.starts()?;
        let frames = i64::try_from(self.frames()).ok()?;
        writable_rate(Rational::whole(frames).checked_mul(end.recip()?)?)
    }

    /// The copy of this video for fal, which `input` is.
    pub async fn copy(
        &self,
        input: &JobInput,
        workspace: &JobWorkspace,
    ) -> Result<Upload, ProviderError> {
        let Some(rate) = self.even_rate() else {
            return Err(unsupported("its video has no length to copy".to_owned()));
        };
        let limit = largest(self.width, self.height);
        let from = input.file.clone();
        let dir = workspace.dir.clone();
        let services = Services::of(workspace);
        apart(move |stop| {
            written_in(&dir, VIDEO, "video/webm", |made| {
                copy(&services, &from, limit, rate, made, stop)
            })
        })
        .await
    }

    /// Writes the map of this video, which `answer` holds as fal made it, as
    /// `map`. That is there only once it is complete.
    pub async fn map(
        &self,
        answer: &Path,
        map: &Path,
        workspace: &JobWorkspace,
    ) -> Result<(), NoMap> {
        let services = Services::of(workspace);
        let (source, answer, map) = (self.clone(), answer.to_owned(), map.to_owned());
        apart(move |stop| {
            let partial = map.with_extension("part");
            source.write_map(&services, &answer, &partial, stop)?;
            fs::rename(&partial, &map).map_err(|error| not_mapped(&error.to_string()))
        })
        .await
    }

    fn write_map(
        &self,
        services: &Services,
        answer: &Path,
        map: &Path,
        stop: &CancelSignal,
    ) -> Result<(), NoMap> {
        let unreadable = |error: MediaError| wrong(format!("fal's depth map is no video: {error}"));
        let (starts, end) = self.starts().expect("its times were added up before");
        let frames = starts.len();
        let miscounted = |made: &str| {
            wrong(format!(
                "fal mapped {made} of the {frames} Frames it was given"
            ))
        };
        let request = FrameRequest::new(PixelFormat::Nv12);
        let mut stream = services.reader.open(answer, request).map_err(unreadable)?;
        let mut starts = starts.into_iter();
        let mut sink = None;
        while let Some(frame) = stream.next_frame().map_err(unreadable)? {
            if stop.is_cancelled() {
                return Err(not_mapped("nobody waits for it any more"));
            }
            let Some(pts) = starts.next() else {
                return Err(miscounted("more"));
            };
            if !self.has_shape_of(&frame) {
                let (width, height) = (frame.width, frame.height);
                return Err(wrong(format!(
                    "fal's depth map is {width}x{height}, and the video {}x{}",
                    self.width, self.height
                )));
            }
            let map_frame = Frame {
                pts,
                width: self.width,
                height: self.height,
                format: PixelFormat::Rgb8,
                color: ColorMeta {
                    matrix: frame.color.matrix,
                    range: ColorRange::Full,
                },
                data: self
                    .greys(&frame)
                    .map_err(|error| wrong(error.to_string()))?,
            };
            let sink = match &mut sink {
                Some(sink) => sink,
                none => {
                    let encoding = VideoEncoding {
                        codec: VideoCodec::Ffv1,
                        width: self.width,
                        height: self.height,
                        frame_rate: self.frame_rate,
                        format: PixelFormat::Rgb8,
                        color: map_frame.color,
                    };
                    let created = services.writer.create_timed(map, &encoding, end);
                    none.insert(created.map_err(|error| not_mapped(&error.to_string()))?)
                }
            };
            let written = sink.write_frame(&map_frame);
            written.map_err(|error| not_mapped(&error.to_string()))?;
        }
        let missing = starts.len();
        let sink = sink.filter(|_| missing == 0);
        let sink = sink.ok_or_else(|| miscounted(&format!("only {}", frames - missing)))?;
        sink.finish()
            .map_err(|error| not_mapped(&error.to_string()))
    }

    /// Whether `frame` is a map of all of the picture, whatever its size: a
    /// side may be rounded by a pixel or two.
    fn has_shape_of(&self, frame: &Frame) -> bool {
        let (width, height) = (f64::from(self.width), f64::from(self.height));
        let expected = f64::from(frame.height) * width / height;
        let off = (f64::from(frame.width) - expected).abs();
        off <= 2.0_f64.max(expected * 0.02) || off * height / width <= 2.0
    }

    /// The brightness of `frame`, at the size of the video. It has no more
    /// than 220 levels, so none of them is lost.
    fn greys(&self, frame: &Frame) -> candle_core::Result<Vec<u8>> {
        let (width, height) = (frame.width as usize, frame.height as usize);
        let luma = &frame.data[..width * height];
        let grey = |luma: u8| (f32::from(luma.clamp(16, 235)) - 16.0) * 255.0 / 219.0;
        let rgb = |grey: f32| [grey.round() as u8; 3];
        if (frame.width, frame.height) == (self.width, self.height) {
            return Ok(luma.iter().flat_map(|&luma| rgb(grey(luma))).collect());
        }
        let greys = Tensor::from_iter(luma.iter().map(|&luma| grey(luma)), &Device::Cpu)?;
        let greys = greys.reshape((1, 1, height, width))?;
        let greys = greys.upsample_bilinear2d(self.height as usize, self.width as usize, false)?;
        let greys: Vec<f32> = greys.flatten_all()?.to_vec1()?;
        Ok(greys.into_iter().flat_map(rgb).collect())
    }
}

/// `studio-media`, for a thread of its own.
pub(super) struct Services {
    pub reader: Arc<dyn MediaReader>,
    pub writer: Arc<dyn MediaWriter>,
}

impl Services {
    pub fn of(workspace: &JobWorkspace) -> Services {
        Services {
            reader: workspace.media_reader.clone(),
            writer: workspace.media_writer.clone(),
        }
    }
}

/// When each Frame of `file` starts.
fn starts(
    reader: &dyn MediaReader,
    file: &Path,
    stop: &CancelSignal,
) -> Result<Vec<Rational>, ProviderError> {
    let request = FrameRequest {
        format: PixelFormat::Nv12,
        // Nobody looks at the pictures.
        max_size: Some((16, 16)),
    };
    let mut frames = reader.open(file, request).map_err(unreadable)?;
    let mut starts = Vec::new();
    while let Some(frame) = frames.next_frame().map_err(unreadable)? {
        if stop.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        starts.push(frame.pts);
    }
    Ok(starts)
}

/// `rate`, or one that a file can have where that is no simple number. A copy
/// is then up to a thousandth shorter, and never longer: fal bills by the
/// second.
pub(super) fn writable_rate(rate: Rational) -> Option<Rational> {
    const SIMPLE: i64 = 1_000_000;
    if rate.num() <= SIMPLE && i64::from(rate.den()) <= SIMPLE {
        return Some(rate);
    }
    let thousandths =
        (u128::from(rate.num().unsigned_abs()) * 1000).div_ceil(u128::from(rate.den()));
    Rational::new(i64::try_from(thousandths).ok()?, 1000).ok()
}

/// The largest copy of a video of this shape.
pub(super) fn largest(width: u32, height: u32) -> (u32, u32) {
    match width >= height {
        true => LARGEST,
        false => (LARGEST.1, LARGEST.0),
    }
}

pub(super) const VIDEO: &str = "video";

/// What `write` writes to the file it is given, which is in `dir` for as long
/// as it is needed. `what` it is is for people, and `content_type` such as
/// `video/webm`.
pub(super) fn written_in(
    dir: &Path,
    what: &'static str,
    content_type: &'static str,
    write: impl FnOnce(&Path) -> Result<(), ProviderError>,
) -> Result<Upload, ProviderError> {
    let not_made = |error: std::io::Error| not_copied(what, &error.to_string());
    let extension = content_type.rsplit('/').next().unwrap_or_default();
    let made = tempfile::Builder::new()
        .suffix(&format!(".{extension}"))
        .tempfile_in(dir);
    let made = made.map_err(not_made)?.into_temp_path();
    write(&made)?;
    let length = fs::metadata(&made).map_err(not_made)?;
    Ok(Upload {
        what,
        content_type,
        file: made.to_path_buf(),
        length: length.len(),
        _made: Some(made),
    })
}

/// How the Frames of a copy like `frame` are written, `rate` a second.
pub(super) fn encoding(frame: &Frame, rate: Rational) -> VideoEncoding {
    VideoEncoding {
        codec: VideoCodec::Vp9Fine,
        width: frame.width,
        height: frame.height,
        frame_rate: rate,
        format: PixelFormat::Nv12,
        color: frame.color,
    }
}

/// Writes the Frames of `from`, no larger than `limit`, to `to` at `rate`.
fn copy(
    services: &Services,
    from: &Path,
    limit: (u32, u32),
    rate: Rational,
    to: &Path,
    stop: &CancelSignal,
) -> Result<(), ProviderError> {
    let not_written = |error: MediaError| not_copied(VIDEO, &error.to_string());
    let request = FrameRequest {
        format: PixelFormat::Nv12,
        max_size: Some(limit),
    };
    let mut frames = services.reader.open(from, request).map_err(unreadable)?;
    let mut sink = None;
    let mut index = 0;
    while let Some(mut frame) = frames.next_frame().map_err(unreadable)? {
        if stop.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let start = (rate.recip()).and_then(|each| each.checked_mul(Rational::whole(index)));
        frame.pts = start.ok_or_else(|| failed("the video is too long".to_owned()))?;
        index += 1;
        let sink = match &mut sink {
            Some(sink) => sink,
            none => {
                let created = services.writer.create(to, &encoding(&frame, rate));
                none.insert(created.map_err(not_written)?)
            }
        };
        sink.write_frame(&frame).map_err(not_written)?;
    }
    match sink {
        Some(sink) => sink.finish().map_err(not_written),
        None => Err(unsupported("its video has no Frames to map".to_owned())),
    }
}

/// Does `work` on a thread where it may take its time. It is told to stop
/// once nobody waits for it.
pub(super) async fn apart<T, E>(
    work: impl FnOnce(&CancelSignal) -> Result<T, E> + Send + 'static,
) -> Result<T, E>
where
    T: Send + 'static,
    E: Send + 'static,
{
    struct Waiting(CancelSignal);
    impl Drop for Waiting {
        fn drop(&mut self) {
            self.0.cancel();
        }
    }
    let waiting = Waiting(CancelSignal::default());
    let stop = waiting.0.clone();
    match spawn_blocking(move || work(&stop)).await {
        Ok(done) => done,
        Err(error) => match error.try_into_panic() {
            Ok(panic) => std::panic::resume_unwind(panic),
            // The runtime is going, and this with it.
            Err(_) => std::future::pending().await,
        },
    }
}

pub(super) fn unreadable(error: MediaError) -> ProviderError {
    let reason = format!("the video can't be read: {error}");
    ProviderError::Failed(JobFailure::new(FailureKind::InvalidRequest, reason))
}

fn unsupported(reason: String) -> ProviderError {
    ProviderError::Unsupported { reason }
}

fn failed(reason: String) -> ProviderError {
    ProviderError::Failed(JobFailure::other(reason))
}

pub(super) fn not_copied(what: &str, why: &str) -> ProviderError {
    failed(format!("a copy of the {what} can't be written: {why}"))
}

fn wrong(reason: String) -> NoMap {
    NoMap::Wrong(JobFailure::other(reason))
}

fn not_mapped(reason: &str) -> NoMap {
    NoMap::Unwritten(JobFailure::other(format!(
        "the depth map can't be written: {reason}"
    )))
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    fn seconds(num: i64, den: u32) -> Rational {
        Rational::new(num, den).unwrap()
    }

    fn source(shows: Vec<(u32, Rational)>) -> Source {
        Source {
            width: 1920,
            height: 1080,
            frame_rate: Rational::whole(24),
            shows,
        }
    }

    #[test]
    fn a_copy_lasts_as_long_as_its_video_and_never_longer() {
        let film = source(vec![(48, seconds(1001, 24_000))]);
        assert_eq!(film.even_rate(), Some(seconds(24_000, 1001)));
        let varying = source(vec![(1, seconds(1, 10)), (3, seconds(3, 10))]);
        assert_eq!(varying.even_rate(), Some(Rational::whole(4)));

        // Its rate is 1799 / 59.999983 s, in terms no codec has room for.
        let odd = source(vec![
            (1798, seconds(1, 30)),
            (1, seconds(66_649, 1_000_000)),
        ]);
        let (_, end) = odd.starts().unwrap();
        let rate = odd.even_rate().unwrap();
        assert!(rate.den() <= 1000, "{rate:?}");
        let lasts = Rational::whole(1799).checked_mul(rate.recip().unwrap());
        let lasts = lasts.unwrap();
        assert!(lasts <= end);
        assert!(lasts >= end.checked_mul(seconds(999, 1000)).unwrap());
    }

    #[test]
    fn a_handle_may_describe_no_more_than_the_model_takes() {
        let each = seconds(1, 24);
        assert!(source(vec![(2400, each)]).is_sound(2400));
        // Two Frames may start together, but not all of them.
        assert!(source(vec![(1, Rational::ZERO), (1, each)]).is_sound(2400));
        for shows in [
            vec![],
            vec![(2401, each)],
            vec![(2400, each), (1, each)],
            vec![(u32::MAX, each), (u32::MAX, each)],
            vec![(0, each), (1, each)],
            vec![(2, Rational::ZERO)],
            vec![(2, each), (1, seconds(-1, 24))],
            vec![(2400, Rational::whole(i64::MAX))],
        ] {
            assert!(!source(shows.clone()).is_sound(2400), "{shows:?}");
        }
    }

    /// Such as a Job that is cancelled while its video is copied.
    #[tokio::test]
    async fn work_that_nobody_waits_for_any_more_stops() {
        let (begun, begins) = mpsc::channel();
        let (stopped, stops) = mpsc::channel();
        let working = apart(move |stop| {
            begun.send(()).unwrap();
            while !stop.is_cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
            stopped.send(()).unwrap();
            Ok::<_, ()>(())
        });

        let waited = tokio::time::timeout(Duration::from_millis(50), working).await;

        assert!(waited.is_err());
        let patience = Duration::from_secs(30);
        begins.recv_timeout(patience).unwrap();
        stops.recv_timeout(patience).unwrap();
    }
}
