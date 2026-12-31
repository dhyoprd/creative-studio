//! `studio-media`'s [`MediaWriter`]: video through libav, FFV1 in Matroska
//! for lossless intermediates and AV1 or VP9 in WebM for Export (ADR-0013,
//! ADR-0015), lossless stills as PNG, and sound alone as 32-bit float WAV.

use std::path::Path;

use studio_core::{
    Frame, MediaError, MediaSink, MediaWriter, PixelFormat, Rational, SampleSink, SoundFormat,
    VideoEncoding,
};

use crate::libav::{self, Encoder, SoundCodec, SoundFile};
use crate::still;

/// Encodes video files, stills and sound.
#[derive(Debug, Clone)]
pub struct Writer;

impl Writer {
    pub fn new() -> Writer {
        libav::quiet_logging();
        Writer
    }
}

impl Default for Writer {
    fn default() -> Writer {
        Writer::new()
    }
}

/// The unit of the times Matroska and WebM keep.
const TICKS_PER_SECOND: u32 = 1000;

/// Refuses an encoding that no codec here can write.
fn check(encoding: &VideoEncoding) -> Result<Rational, MediaError> {
    if encoding.width == 0 || encoding.height == 0 {
        return Err(invalid(format!(
            "a {}x{} frame has no pixels",
            encoding.width, encoding.height
        )));
    }
    if encoding.format == PixelFormat::P010 {
        return Err(MediaError::Unsupported {
            reason: "10-bit P010 frames cannot be encoded yet".to_owned(),
        });
    }
    (encoding.frame_rate > Rational::ZERO)
        .then(|| encoding.frame_rate.recip())
        .flatten()
        .ok_or_else(|| {
            invalid(format!(
                "a frame rate of {} is not positive",
                encoding.frame_rate
            ))
        })
}

fn invalid(reason: String) -> MediaError {
    MediaError::InvalidRequest { reason }
}

impl MediaWriter for Writer {
    fn create(
        &self,
        file: &Path,
        encoding: &VideoEncoding,
    ) -> Result<Box<dyn MediaSink>, MediaError> {
        let frame_time = check(encoding)?;
        Ok(Box::new(Sink {
            encoding: *encoding,
            frame_time,
            written: 0,
            encoder: Encoder::create(file, encoding, frame_time)?,
        }))
    }

    fn create_timed(
        &self,
        file: &Path,
        encoding: &VideoEncoding,
        end: Rational,
    ) -> Result<Box<dyn MediaSink>, MediaError> {
        check(encoding)?;
        let tick = Rational::new(1, TICKS_PER_SECOND).expect("a non-zero denominator");
        Ok(Box::new(TimedSink {
            encoding: *encoding,
            end,
            last: None,
            encoder: Encoder::create(file, encoding, tick)?,
        }))
    }

    fn write_still(&self, file: &Path, frame: &Frame) -> Result<(), MediaError> {
        still::write(file, frame)
    }

    fn create_sound(
        &self,
        file: &Path,
        format: SoundFormat,
    ) -> Result<Box<dyn SampleSink>, MediaError> {
        let channels = format.layout.channels();
        let codec = SoundCodec::PcmFloat;
        Ok(Box::new(SoundSink {
            channels,
            file: SoundFile::create(file, codec, format.sample_rate, channels as u32)?,
        }))
    }
}

/// Refuses a frame that isn't one of `encoding`, whenever it starts.
fn check_frame(encoding: &VideoEncoding, frame: &Frame) -> Result<(), MediaError> {
    if (frame.width, frame.height) != (encoding.width, encoding.height) {
        return Err(invalid(format!(
            "a {}x{} frame in a {}x{} video",
            frame.width, frame.height, encoding.width, encoding.height
        )));
    }
    if frame.format != encoding.format {
        return Err(invalid(format!(
            "a {:?} frame in a video written from {:?}",
            frame.format, encoding.format
        )));
    }
    let expected = frame.format.frame_len(frame.width, frame.height);
    if frame.data.len() != expected {
        return Err(invalid(format!(
            "a frame of {} bytes, not the {expected} its size and layout take",
            frame.data.len()
        )));
    }
    Ok(())
}

/// A video file being written at a constant rate.
struct Sink {
    encoding: VideoEncoding,
    /// How long each frame shows.
    frame_time: Rational,
    /// How many frames have been written.
    written: i64,
    encoder: Encoder,
}

impl MediaSink for Sink {
    fn write_frame(&mut self, frame: &Frame) -> Result<(), MediaError> {
        check_frame(&self.encoding, frame)?;
        let next = self.frame_time.checked_mul(Rational::whole(self.written));
        if next != Some(frame.pts) {
            return Err(invalid(format!(
                "frame {} starts at {} s, not where the previous one stops",
                self.written, frame.pts
            )));
        }
        self.encoder.push(self.written, 1, &frame.data)?;
        self.written += 1;
        Ok(())
    }

    fn finish(self: Box<Self>) -> Result<(), MediaError> {
        self.encoder.finish()
    }
}

/// A video file being written whose frames start at times of their own.
struct TimedSink {
    encoding: VideoEncoding,
    /// When the last frame stops.
    end: Rational,
    /// The frame that came last. It waits here for the next one, as that says
    /// how long it shows.
    last: Option<Waiting>,
    encoder: Encoder,
}

/// A frame that isn't encoded yet.
struct Waiting {
    /// When it starts, and in which tick of the file.
    pts: Rational,
    tick: i64,
    data: Vec<u8>,
}

impl MediaSink for TimedSink {
    fn write_frame(&mut self, frame: &Frame) -> Result<(), MediaError> {
        check_frame(&self.encoding, frame)?;
        let pts = frame.pts;
        let refused = |why: &str| Err(invalid(format!("a frame starts at {pts} s, {why}")));
        if pts >= self.end {
            return refused("and the video stops before that");
        }
        let nearest = ticks(pts);
        let Some(last) = &mut self.last else {
            if pts != Rational::ZERO {
                return refused("and the first one starts at 0");
            }
            self.last = Some(Waiting {
                pts,
                tick: nearest,
                data: frame.data.clone(),
            });
            return Ok(());
        };
        if pts < last.pts {
            return refused("earlier than the one before it");
        }
        let tick = nearest.max(last.tick + 1);
        if tick > nearest + 1 {
            return refused("too close to those before it: they are less than a millisecond apart");
        }
        self.encoder.push(last.tick, tick - last.tick, &last.data)?;
        last.pts = pts;
        last.tick = tick;
        last.data.copy_from_slice(&frame.data);
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<(), MediaError> {
        if let Some(last) = &self.last {
            let shows = ticks(self.end) - last.tick;
            self.encoder.push(last.tick, shows.max(1), &last.data)?;
        }
        self.encoder.finish()
    }
}

/// A sound file being written.
struct SoundSink {
    channels: usize,
    file: SoundFile,
}

impl SampleSink for SoundSink {
    fn write(&mut self, samples: &[f32]) -> Result<(), MediaError> {
        if !samples.len().is_multiple_of(self.channels) {
            let (count, channels) = (samples.len(), self.channels);
            return Err(invalid(format!("{count} samples for {channels} channels")));
        }
        self.file.push(samples)
    }

    fn finish(self: Box<Self>) -> Result<(), MediaError> {
        self.file.finish()
    }
}

/// The tick nearest to `time`, which is 0 or later.
fn ticks(time: Rational) -> i64 {
    let (num, den) = (i128::from(time.num()), i128::from(time.den()));
    let nearest = (2 * num * i128::from(TICKS_PER_SECOND) + den) / (2 * den);
    i64::try_from(nearest).unwrap_or(i64::MAX - 1)
}
