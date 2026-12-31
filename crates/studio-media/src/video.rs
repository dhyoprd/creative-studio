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
    /// Half of one `time_base` tick: how far a container's rounding can
    /// move a timestamp.
    half_tick: Rational,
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
        let half_tick = time_base
            .checked_mul(Rational::new(1, 2).expect("a non-zero denominator"))
            .ok_or_else(|| unsupported("its time base is out of range"))?;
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
        let frames = Rational::whole(starts.len() as i64);
        let at = |ticks: i64| ticks_to_time(ticks - origin, time_base);
        let frame_rate = match input.frame_rate() {
            Some(rate) => rate,
            // No rate in the container: the average over the frames' starts,
            // or one per second for a lone frame.
            None => at(last_start)?
                .recip()
                .and_then(|per_second| {
                    per_second.checked_mul(Rational::whole(starts.len() as i64 - 1))
                })
                .unwrap_or(Rational::whole(1)),
        };
        let frame_time = frame_rate.recip().expect("a frame rate is positive");
        let end = if last_duration > 0 {
            at(last_start.saturating_add(last_duration))?
        } else {
            at(last_start)?
                .checked_add(frame_time)
                .ok_or_else(|| unsupported("its timestamps overflow"))?
        };
        let duration = match frames.checked_mul(frame_time) {
            Some(nominal) if within(end, nominal, rounding(time_base, frame_time)) => nominal,
            _ => end,
        };
        Ok(Index {
            time_base,
            half_tick,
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
        let limit = time.checked_add(self.half_tick)?;
        let shown = self
            .starts
            .partition_point(|&start| self.time(start).is_ok_and(|t| t <= limit));
        Some(self.with_keyframe(self.starts[shown.saturating_sub(1)]))
    }

    /// The last frame's timestamp, and its keyframe's.
    fn last(&self) -> (i64, i64) {
        let last = *self.starts.last().expect("a video has at least one frame");
        self.with_keyframe(last)
    }

    fn with_keyframe(&self, target: i64) -> (i64, i64) {
        let keys_before = self.keys.partition_point(|&key| key <= target);
        let key = keys_before
            .checked_sub(1)
            .map_or(self.origin, |i| self.keys[i]);
        (target, key)
    }
}

fn ticks_to_time(ticks: i64, time_base: Rational) -> Result<Rational, MediaError> {
    Rational::whole(ticks)
        .checked_mul(time_base)
        .ok_or_else(|| unsupported("its timestamps overflow"))
}

/// How far from `frames / rate` a constant-rate stream's end can be put by
/// its container rounding timestamps to `time_base`. The end adds two rounded
/// ones, the last frame's start and its length, so up to a whole tick. Where
/// ticks are not much shorter than a frame, a whole tick could instead be a
/// held or dropped frame, so only half of one counts as rounding.
fn rounding(time_base: Rational, frame_time: Rational) -> Rational {
    let fine = time_base
        .checked_mul(Rational::whole(4))
        .is_some_and(|ticks| ticks < frame_time);
    let half = Rational::new(1, 2).expect("a non-zero denominator");
    match time_base.checked_mul(half) {
        Some(half_tick) if !fine => half_tick,
        _ => time_base,
    }
}

/// Whether `a` and `b` differ by at most `tolerance`.
fn within(a: Rational, b: Rational, tolerance: Rational) -> bool {
    let (low, high) = if a < b { (a, b) } else { (b, a) };
    high.checked_sub(low)
        .is_some_and(|difference| difference <= tolerance)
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
    /// The timestamp of the last frame returned, unless a seek has moved
    /// the stream since.
    position: Option<i64>,
    /// The frame `frame_at` gave last, and its timestamp.
    held: Option<(i64, Frame)>,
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
            sound: None,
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
            position: None,
            held: None,
            draining: false,
            ended: false,
        };
        let (width, height) = stream.input.coded_size();
        if let MediaSpec::Video(video) = &mut stream.spec {
            (video.width, video.height) = (width, height);
        }
        Ok(stream)
    }

    /// Positions the stream to return the frame starting at `target` next,
    /// decoding from the keyframe at `key`.
    fn jump(&mut self, target: i64, key: i64) -> Result<(), MediaError> {
        self.input.seek(key)?;
        self.decoder.flush();
        self.skip_before = target;
        self.check_landing = true;
        self.position = None;
        self.draining = false;
        self.ended = false;
        Ok(())
    }

    /// Starts decoding over from the first frame.
    fn rewind(&mut self) -> Result<(), MediaError> {
        self.input.seek(self.index.origin)?;
        self.decoder.flush();
        self.position = None;
        self.draining = false;
        Ok(())
    }
}

impl FrameStream for VideoStream {
    fn spec(&self) -> &MediaSpec {
        &self.spec
    }

    fn seek(&mut self, time: Rational) -> Result<(), MediaError> {
        crate::reader::check_seek(time)?;
        let Some((target, key)) = self.index.locate(time) else {
            self.position = None;
            self.ended = true;
            return Ok(());
        };
        self.jump(target, key)
    }

    fn frame_at(&mut self, time: Rational) -> Result<Option<Frame>, MediaError> {
        crate::reader::check_seek(time)?;
        let (target, key) = self.index.locate(time).unwrap_or_else(|| self.index.last());
        if let Some((start, frame)) = &self.held
            && *start == target
            && self.position == Some(target)
            && !self.ended
        {
            return Ok(Some(frame.clone()));
        }
        match self.position {
            // Already past the keyframe a jump would decode from.
            Some(position) if !self.ended && key <= position && position < target => {
                self.skip_before = target;
            }
            _ => self.jump(target, key)?,
        }
        let frame = self.next_frame()?;
        self.held = frame.clone().map(|frame| (target, frame));
        Ok(frame)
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
                    self.position = Some(start);
                    let picture = self.converter.frame(&self.decoder, &self.raw)?;
                    return Ok(Some(Frame {
                        pts: self.index.time(start)?,
                        width: picture.width,
                        height: picture.height,
                        format: self.request.format,
                        color: picture.color,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn r(num: i64, den: u32) -> Rational {
        Rational::new(num, den).unwrap()
    }

    #[test]
    fn only_ticks_much_shorter_than_a_frame_round_by_a_whole_tick() {
        // WebM's milliseconds, at 24 fps.
        assert_eq!(rounding(r(1, 1000), r(1, 24)), r(1, 1000));
        // A tick a frame long: one more tick is one more frame.
        assert_eq!(rounding(r(1, 24), r(1, 24)), r(1, 48));
    }
}
