//! Video through libav: a frame index built from the packets, and exact
//! seeking by jumping to the nearest keyframe and decoding forward (ADR-0015).

use std::path::Path;

use studio_core::{Frame, FrameRequest, FrameStream, MediaError, MediaSpec, Rational, VideoSpec};

use crate::Decoding;
use crate::libav::{Converter, Decoder, Input, Packet, RawFrame, Received};

/// Every frame's start, read from the packets without decoding. Times are
/// in the stream's time base and count from `origin`, the first frame's.
struct Index {
    time_base: Rational,
    origin: i64,
    /// Every shown frame's timestamp, in presentation order.
    starts: Vec<i64>,
    /// The keyframes' timestamps, ascending.
    keys: Vec<i64>,
    frame_rate: Rational,
    /// When the last frame stops showing, in seconds from the first.
    duration: Rational,
}

impl Index {
    fn build(file: &Path) -> Result<Index, MediaError> {
        let mut input = Input::open(file)?;
        let time_base = input.time_base();
        if time_base <= Rational::ZERO {
            return Err(unsupported("its video stream has no time base"));
        }
        let mut packet = Packet::new();
        let (mut starts, mut keys) = (Vec::new(), Vec::new());
        // The latest-starting frame and how long it shows.
        let mut last: Option<(i64, i64)> = None;
        while input.read(&mut packet)? {
            if packet.is_discarded() {
                continue;
            }
            let start = packet
                .timestamp()
                .ok_or_else(|| unsupported("its video packets have no timestamps"))?;
            starts.push(start);
            if packet.is_key() {
                keys.push(start);
            }
            if last.is_none_or(|(latest, _)| start >= latest) {
                last = Some((start, packet.duration()));
            }
        }
        let Some((last_start, last_duration)) = last else {
            return Err(unsupported("its video stream has no frames"));
        };
        starts.sort_unstable();
        keys.sort_unstable();
        let origin = starts[0];
        let frames = Rational::integer(starts.len() as i64);
        let at = |ticks: i64| ticks_to_time(ticks - origin, time_base);
        let frame_rate = match input.frame_rate() {
            Some(rate) => rate,
            // No rate in the container: the average over the frames' starts,
            // or one per second for a lone frame.
            None => at(last_start)?
                .recip()
                .and_then(|per_second| {
                    per_second.checked_mul(Rational::integer(starts.len() as i64 - 1))
                })
                .unwrap_or(Rational::integer(1)),
        };
        let frame_time = frame_rate.recip().expect("a frame rate is positive");
        let end = if last_duration > 0 {
            at(last_start.saturating_add(last_duration))?
        } else {
            at(last_start)?
                .checked_add(frame_time)
                .ok_or_else(|| unsupported("its timestamps overflow"))?
        };
        // Containers round timestamps to their time base, so a constant-rate
        // stream that ends within half a tick of frames / rate ends exactly there.
        let nominal = frames.checked_mul(frame_time);
        let duration = match nominal {
            Some(nominal) if within_half_tick(end, nominal, time_base) => nominal,
            _ => end,
        };
        Ok(Index {
            time_base,
            origin,
            starts,
            keys,
            frame_rate,
            duration,
        })
    }

    /// Seconds from the first frame to the frame at `ticks`.
    fn time(&self, ticks: i64) -> Result<Rational, MediaError> {
        ticks_to_time(ticks - self.origin, self.time_base)
    }

    /// The timestamp of the frame showing at `time`, and of the keyframe
    /// decoding must start from. A frame within half a tick of `time` counts
    /// as starting at it, since containers round timestamps to their base.
    /// `None` past the last frame's end.
    fn locate(&self, time: Rational) -> Option<(i64, i64)> {
        if time >= self.duration {
            return None;
        }
        let half_tick = self.time_base.checked_mul(Rational::new(1, 2).ok()?)?;
        let limit = time.checked_add(half_tick)?;
        let shown = self
            .starts
            .partition_point(|&start| self.time(start).is_ok_and(|t| t <= limit));
        let target = self.starts[shown.saturating_sub(1)];
        let keys_before = self.keys.partition_point(|&key| key <= target);
        let key = keys_before
            .checked_sub(1)
            .map_or(self.origin, |i| self.keys[i]);
        Some((target, key))
    }
}

fn ticks_to_time(ticks: i64, time_base: Rational) -> Result<Rational, MediaError> {
    Rational::integer(ticks)
        .checked_mul(time_base)
        .ok_or_else(|| unsupported("its timestamps overflow"))
}

fn within_half_tick(a: Rational, b: Rational, time_base: Rational) -> bool {
    let Some(difference) = a.checked_sub(b) else {
        return false;
    };
    let difference = if difference < Rational::ZERO {
        Rational::ZERO.checked_sub(difference)
    } else {
        Some(difference)
    };
    let half_tick = Rational::new(1, 2)
        .ok()
        .and_then(|half| time_base.checked_mul(half));
    matches!((difference, half_tick), (Some(d), Some(h)) if d <= h)
}

fn unsupported(reason: &str) -> MediaError {
    MediaError::Unsupported {
        reason: reason.to_owned(),
    }
}

/// An open video file's frames.
pub(crate) struct VideoStream {
    spec: MediaSpec,
    request: FrameRequest,
    index: Index,
    input: Input,
    decoder: Decoder,
    converter: Converter,
    packet: Packet,
    raw: RawFrame,
    /// Frames starting before this are decoded but not returned: the frames
    /// between a keyframe and the frame a seek asked for.
    skip_before: i64,
    /// Set by a seek, until the first frame after it shows whether the
    /// demuxer landed at or before the frame wanted.
    check_landing: bool,
    /// Every packet has been sent and the decoder is draining.
    draining: bool,
    ended: bool,
}

impl VideoStream {
    pub(crate) fn open(
        file: &Path,
        request: FrameRequest,
        decoding: Decoding,
    ) -> Result<VideoStream, MediaError> {
        let index = Index::build(file)?;
        let input = Input::open(file)?;
        let decoder = Decoder::open(&input, decoding)?;
        let spec = MediaSpec::Video(VideoSpec {
            width: 0,
            height: 0,
            codec: input.codec_name(),
            frame_rate: index.frame_rate,
            frames: index.starts.len() as u64,
            duration: index.duration,
        });
        let mut stream = VideoStream {
            spec,
            request,
            skip_before: index.origin,
            index,
            input,
            decoder,
            converter: Converter::new(request),
            packet: Packet::new(),
            raw: RawFrame::new(),
            check_landing: false,
            draining: false,
            ended: false,
        };
        let (width, height) = stream.input.coded_size();
        if let MediaSpec::Video(video) = &mut stream.spec {
            (video.width, video.height) = (width, height);
        }
        Ok(stream)
    }

    /// Starts decoding over from the first frame.
    fn rewind(&mut self) -> Result<(), MediaError> {
        self.input.seek(self.index.origin)?;
        self.decoder.flush();
        self.draining = false;
        Ok(())
    }
}

impl FrameStream for VideoStream {
    fn spec(&self) -> &MediaSpec {
        &self.spec
    }

    fn seek(&mut self, time: Rational) -> Result<(), MediaError> {
        if time < Rational::ZERO {
            return Err(MediaError::InvalidRequest {
                reason: format!("a seek to {time} s is before the first frame"),
            });
        }
        let Some((target, key)) = self.index.locate(time) else {
            self.ended = true;
            return Ok(());
        };
        self.input.seek(key)?;
        self.decoder.flush();
        self.skip_before = target;
        self.check_landing = true;
        self.draining = false;
        self.ended = false;
        Ok(())
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, MediaError> {
        while !self.ended {
            match self.decoder.receive(&mut self.raw)? {
                Received::Frame => {
                    let Some(start) = self.raw.timestamp() else {
                        continue;
                    };
                    if std::mem::take(&mut self.check_landing) && start > self.skip_before {
                        // The demuxer overshot the keyframe: decode from the top.
                        self.rewind()?;
                        continue;
                    }
                    if start < self.skip_before {
                        continue;
                    }
                    let picture = self.converter.frame(&self.decoder, &self.raw)?;
                    return Ok(Some(Frame {
                        pts: self.index.time(start)?,
                        width: picture.width,
                        height: picture.height,
                        format: self.request.format,
                        data: picture.data,
                    }));
                }
                Received::NeedsInput if self.draining => {
                    return Err(MediaError::Decode {
                        reason: "the decoder wants input after the end".to_owned(),
                    });
                }
                Received::NeedsInput => {
                    if self.input.read(&mut self.packet)? {
                        self.decoder.send(Some(&self.packet))?;
                    } else {
                        self.decoder.send(None)?;
                        self.draining = true;
                    }
                }
                Received::Ended => self.ended = true,
            }
        }
        Ok(None)
    }
}
