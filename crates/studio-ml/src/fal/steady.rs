//! The copy of a video that fal is given to go by, at one rate and with each
//! Frame at its own time, without its sound.
//!
//! - A Control Map has as many Frames as the video that it steers, at that one's
//!   rate. No page of fal's says what is made of a map at another rate, so none
//!   is left for it to make anything of.
//! - A video that foley is made for has to be seen when it is heard. No page
//!   says what is made of one whose rate varies, either.
//! - One whose lips are to move comes back as large as it was sent, and at its
//!   rate.
//!
//! The copy loses a little, as [`super::depth`]'s does.

use std::fmt;
use std::ops::RangeInclusive;
use std::path::Path;

use studio_core::{
    CancelSignal, Frame, FrameRequest, JobInput, JobRequest, JobWorkspace, MediaSpec, PixelFormat,
    ProviderError, Rational, VideoSpec,
};

use super::depth::{
    Services, VIDEO, apart, encoding, largest, not_copied, unreadable, writable_rate, written_in,
};
use super::storage::Upload;

/// The Frames of a copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Steady {
    pub frames: u32,
    /// How many a second.
    pub rate: Rational,
    /// Whether they are as large as the video's, however large that is.
    pub full_size: bool,
}

/// The most and the fewest Frames a second of a video that foley is made for.
/// A screen recording may have one a second on average and yet many at once.
const FOLEY_RATES: RangeInclusive<i64> = 24..=60;

/// What tells this copy of a video from others.
impl fmt::Display for Steady {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let size = if self.full_size { ", full size" } else { "" };
        write!(
            f,
            " in {} Frames, {} a second{size}",
            self.frames, self.rate
        )
    }
}

impl Steady {
    /// Those of the copy of `video` that `request` is made from.
    pub fn of(request: &JobRequest, video: &VideoSpec) -> Result<Steady, ProviderError> {
        match request {
            JobRequest::VideoToAudio { .. } => Steady::for_foley(video),
            JobRequest::LipSync { .. } => Steady::for_lip_sync(video),
            _ => Steady::of_video_asked_for(request),
        }
    }

    /// Those of the video that `request` asks for, if it is of whole Frames.
    pub fn of_video_asked_for(request: &JobRequest) -> Result<Steady, ProviderError> {
        let (JobRequest::TextToVideo { duration, rate, .. }
        | JobRequest::ImageToVideo { duration, rate, .. }) = request
        else {
            return Err(unsupported("it makes no video of this".to_owned()));
        };
        let per_second = Rational::new(i64::from(rate.num()), rate.den()).ok();
        let steady = per_second.and_then(|per_second| {
            let frames = duration.checked_mul(per_second)?;
            Some(Steady {
                frames: u32::try_from(frames.num())
                    .ok()
                    .filter(|_| frames.den() == 1)?,
                rate: per_second,
                full_size: false,
            })
        });
        steady.ok_or_else(|| {
            unsupported(format!(
                "a video of {duration} seconds has no whole number of Frames"
            ))
        })
    }

    /// Those that show all of `video` at the times it is heard.
    fn for_foley(video: &VideoSpec) -> Result<Steady, ProviderError> {
        let whole = |value: Rational| {
            let den = i64::from(value.den());
            value.num().div_euclid(den) + i64::from(value.num() % den != 0)
        };
        let (fewest, most) = FOLEY_RATES.into_inner();
        let rate = Rational::whole(whole(video.frame_rate).clamp(fewest, most));
        let frames = video.duration.checked_mul(rate).map(whole);
        let frames = frames.and_then(|frames| u32::try_from(frames).ok());
        match frames {
            Some(frames) if frames > 0 => Ok(Steady {
                frames,
                rate,
                full_size: false,
            }),
            _ => Err(no_length()),
        }
    }

    /// Those that are on for as long as `video`, at its rate, or at the average
    /// of one that varies. What a file says of the rate may leave out that
    /// Frames are missing, so they are not counted.
    fn for_lip_sync(video: &VideoSpec) -> Result<Steady, ProviderError> {
        let rate = Some(video.frame_rate).filter(|rate| *rate > Rational::ZERO);
        let rate = rate.and_then(writable_rate).ok_or_else(no_length)?;
        // A container rounds a length up by a part of a Frame. One Frame more
        // may be one second more to pay for.
        let nearest = |frames: Rational| {
            let (num, den) = (i128::from(frames.num()), i128::from(frames.den()));
            (2 * num + den).div_euclid(2 * den)
        };
        let frames = video.duration.checked_mul(rate).map(nearest);
        let frames = frames.and_then(|frames| u32::try_from(frames).ok());
        let frames = frames.filter(|frames| *frames > 0).ok_or_else(no_length)?;
        Ok(Steady {
            frames,
            rate,
            full_size: true,
        })
    }

    /// The copy of the video `input` that shows at each of these Frames what
    /// it shows then. Its last Frame is held if it ends sooner.
    pub async fn copy(
        self,
        input: &JobInput,
        workspace: &JobWorkspace,
    ) -> Result<Upload, ProviderError> {
        let MediaSpec::Video(video) = &input.media.spec else {
            return Err(unsupported("it goes by a video".to_owned()));
        };
        let limit = match self.full_size {
            true => (video.width, video.height),
            false => largest(video.width, video.height),
        };
        let (from, dir) = (input.file.clone(), workspace.dir.clone());
        let services = Services::of(workspace);
        apart(move |stop| {
            written_in(&dir, VIDEO, "video/webm", |made| {
                self.write(&services, &from, limit, made, stop)
            })
        })
        .await
    }

    /// When the Frame at `index` starts.
    fn start(self, index: u32) -> Option<Rational> {
        Rational::whole(i64::from(index)).checked_mul(self.rate.recip()?)
    }

    fn write(
        self,
        services: &Services,
        from: &Path,
        limit: (u32, u32),
        to: &Path,
        stop: &CancelSignal,
    ) -> Result<(), ProviderError> {
        // Containers round a Frame's time by up to half of this.
        let slack = Rational::new(1, 1000).expect("a thousandth");
        let request = FrameRequest {
            format: PixelFormat::Nv12,
            max_size: Some(limit),
        };
        let mut given = services.reader.open(from, request).map_err(unreadable)?;
        let mut next = given.next_frame().map_err(unreadable)?;
        let first = next.take();
        let mut shown: Frame =
            first.ok_or_else(|| unsupported("its video has no Frames".to_owned()))?;
        let sink = services.writer.create(to, &encoding(&shown, self.rate));
        let mut sink = sink.map_err(|error| not_copied(VIDEO, &error.to_string()))?;
        next = given.next_frame().map_err(unreadable)?;
        for index in 0..self.frames {
            if stop.is_cancelled() {
                return Err(ProviderError::Cancelled);
            }
            let start = self.start(index);
            let start = start.ok_or_else(|| not_copied(VIDEO, "it is too long"))?;
            let now = start.checked_add(slack).unwrap_or(start);
            while let Some(frame) = next.take_if(|frame| frame.pts <= now) {
                shown = frame;
                next = given.next_frame().map_err(unreadable)?;
            }
            shown.pts = start;
            let written = sink.write_frame(&shown);
            written.map_err(|error| not_copied(VIDEO, &error.to_string()))?;
        }
        sink.finish()
            .map_err(|error| not_copied(VIDEO, &error.to_string()))
    }
}

fn no_length() -> ProviderError {
    unsupported("its video has no length to copy".to_owned())
}

fn unsupported(reason: String) -> ProviderError {
    ProviderError::Unsupported { reason }
}
