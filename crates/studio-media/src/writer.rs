//! `studio-media`'s [`MediaWriter`]: video through libav, FFV1 in Matroska
//! for lossless intermediates and AV1 or VP9 in WebM for Export (ADR-0013,
//! ADR-0015), with sound as 32-bit float and as Opus,
//! lossless stills as PNG, and sound
//! alone as 32-bit float WAV.

use std::path::Path;

use studio_core::{
    Frame, MediaError, MediaSink, MediaWriter, PixelFormat, Rational, SampleDepth, SampleSink,
    SoundFormat, VideoCodec, VideoEncoding,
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

/// Of the sound beside a picture, in bits a second.
const SOUND_BIT_RATE: u32 = 192_000;

/// Refuses an encoding that no codec here can write.
fn check(encoding: &VideoEncoding) -> Result<Rational, MediaError> {
    if encoding.width == 0 || encoding.height == 0 {
        return Err(invalid(format!(
            "a {}x{} frame has no pixels",
            encoding.width, encoding.height
        )));
    }
    let unsupported = match encoding.format {
        PixelFormat::P010 => Some("10-bit frames cannot be encoded yet"),
        PixelFormat::RgbaF32 => Some("frames in linear light cannot be encoded"),
        PixelFormat::Nv12 | PixelFormat::Rgb8 | PixelFormat::Rgba8 | PixelFormat::Gray8 => None,
    };
    if let Some(reason) = unsupported {
        return Err(MediaError::Unsupported {
            reason: reason.to_owned(),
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

/// How sound is written in the file with `encoding`, unless it can't be.
fn sound_codec(encoding: &VideoEncoding, sound: SoundFormat) -> Result<SoundCodec, MediaError> {
    if encoding.codec == VideoCodec::Ffv1 {
        // As lossless as the picture.
        return Ok(SoundCodec::PcmFloat);
    }
    if sound.sample_rate != SoundFormat::PROJECT.sample_rate {
        return Err(invalid(format!(
            "Opus is written at 48 kHz, not at {} Hz",
            sound.sample_rate
        )));
    }
    Ok(SoundCodec::Opus {
        bit_rate: SOUND_BIT_RATE,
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
        create(file, encoding, None)
    }

    fn create_with_sound(
        &self,
        file: &Path,
        encoding: &VideoEncoding,
        sound: SoundFormat,
    ) -> Result<Box<dyn MediaSink>, MediaError> {
        create(file, encoding, Some(sound))
    }

    fn create_timed(
        &self,
        file: &Path,
        encoding: &VideoEncoding,
        end: Rational,
    ) -> Result<Box<dyn MediaSink>, MediaError> {
        create_timed(file, encoding, end, None)
    }

    fn create_timed_with_sound(
        &self,
        file: &Path,
        encoding: &VideoEncoding,
        end: Rational,
        sound: SoundFormat,
    ) -> Result<Box<dyn MediaSink>, MediaError> {
        create_timed(file, encoding, end, Some(sound))
    }

    fn write_still(&self, file: &Path, frame: &Frame) -> Result<(), MediaError> {
        still::write(file, frame)
    }

    fn create_sound(
        &self,
        file: &Path,
        format: SoundFormat,
        depth: SampleDepth,
    ) -> Result<Box<dyn SampleSink>, MediaError> {
        let channels = format.layout.channels();
        let codec = match depth {
            SampleDepth::Float32 => SoundCodec::PcmFloat,
            SampleDepth::Int16 => SoundCodec::Pcm16,
        };
        let file = SoundFile::create(file, codec, format.sample_rate, channels as u32)?;
        Ok(Box::new(SoundSink(file)))
    }
}

fn create(
    file: &Path,
    encoding: &VideoEncoding,
    sound: Option<SoundFormat>,
) -> Result<Box<dyn MediaSink>, MediaError> {
    let frame_time = check(encoding)?;
    let written_as = written_as(encoding, sound)?;
    Ok(Box::new(Sink {
        encoding: *encoding,
        frame_time,
        written: 0,
        encoder: Encoder::create(file, encoding, frame_time, written_as)?,
    }))
}

fn create_timed(
    file: &Path,
    encoding: &VideoEncoding,
    end: Rational,
    sound: Option<SoundFormat>,
) -> Result<Box<dyn MediaSink>, MediaError> {
    check(encoding)?;
    let written_as = written_as(encoding, sound)?;
    let tick = Rational::new(1, TICKS_PER_SECOND).expect("a non-zero denominator");
    Ok(Box::new(TimedSink {
        encoding: *encoding,
        end,
        last: None,
        encoder: Encoder::create(file, encoding, tick, written_as)?,
    }))
}

/// `sound`, if there is any, and how it is written beside `encoding`.
fn written_as(
    encoding: &VideoEncoding,
    sound: Option<SoundFormat>,
) -> Result<Option<(SoundCodec, SoundFormat)>, MediaError> {
    let codec = |format| Ok((sound_codec(encoding, format)?, format));
    sound.map(codec).transpose()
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

    fn write_sound(&mut self, samples: &[f32]) -> Result<(), MediaError> {
        self.encoder.push_sound(samples)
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

    fn write_sound(&mut self, samples: &[f32]) -> Result<(), MediaError> {
        self.encoder.push_sound(samples)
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
struct SoundSink(SoundFile);

impl SampleSink for SoundSink {
    fn write(&mut self, samples: &[f32]) -> Result<(), MediaError> {
        self.0.push(samples)
    }

    fn finish(self: Box<Self>) -> Result<(), MediaError> {
        self.0.finish()
    }
}

/// The tick nearest to `time`, which is 0 or later.
fn ticks(time: Rational) -> i64 {
    let (num, den) = (i128::from(time.num()), i128::from(time.den()));
    let nearest = (2 * num * i128::from(TICKS_PER_SECOND) + den) / (2 * den);
    i64::try_from(nearest).unwrap_or(i64::MAX - 1)
}
