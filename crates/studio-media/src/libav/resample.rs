//! Samples through libswresample: a decoder's own format as interleaved
//! 32-bit float, and one sample rate as another.

use std::ptr;

use ffmpeg_sys_next as sys;
use libc::c_int;
use studio_core::MediaError;
use sys::AVSampleFormat::AV_SAMPLE_FMT_FLT;

use super::decode::RawFrame;
use super::error_text;

fn failed(what: &str, code: c_int) -> MediaError {
    MediaError::Decode {
        reason: format!("{what}: {}", error_text(code)),
    }
}

/// An open conversion.
struct Context(*mut sys::SwrContext);

// SAFETY: a `Context` owns its libav object outright, used by one thread at a
// time through `&mut self`.
unsafe impl Send for Context {}

impl Context {
    /// From `format` at `from` samples a second to float at `to`, in the same
    /// `layout`.
    ///
    /// # Safety
    ///
    /// `layout` is a valid channel layout.
    unsafe fn open(
        layout: *const sys::AVChannelLayout,
        format: sys::AVSampleFormat,
        from: c_int,
        to: c_int,
    ) -> Result<Context, MediaError> {
        let mut context = Context(ptr::null_mut());
        // SAFETY: the context is null, so libav allocates it; `layout` is
        // valid (caller contract) and copied.
        unsafe {
            let set = sys::swr_alloc_set_opts2(
                &mut context.0,
                layout,
                AV_SAMPLE_FMT_FLT,
                to,
                layout,
                format,
                from,
                0,
                ptr::null_mut(),
            );
            if set < 0 {
                return Err(failed("cannot convert its samples", set));
            }
            let opened = sys::swr_init(context.0);
            if opened < 0 {
                return Err(failed("cannot convert its samples", opened));
            }
        }
        Ok(context)
    }

    /// Converts `count` samples of each of `channels`, appending what comes
    /// out to `out`. No input drains what the conversion still holds.
    ///
    /// # Safety
    ///
    /// `input` is null, or points to the planes of `count` samples in the
    /// layout and format the context was opened with.
    unsafe fn convert(
        &mut self,
        input: *const *const u8,
        count: c_int,
        channels: usize,
        out: &mut Vec<f32>,
    ) -> Result<(), MediaError> {
        // SAFETY: the context is open.
        let room = unsafe { sys::swr_get_out_samples(self.0, count) };
        if room < 0 {
            return Err(failed("cannot convert its samples", room));
        }
        let start = out.len();
        out.resize(start + room as usize * channels, 0.0);
        let plane = out[start..].as_mut_ptr().cast::<u8>();
        // SAFETY: `plane` has room for `room` interleaved float samples, and
        // `input` is as the caller promised.
        let made = unsafe { sys::swr_convert(self.0, &plane, room, input, count) };
        if made < 0 {
            out.truncate(start);
            return Err(failed("cannot convert its samples", made));
        }
        out.truncate(start + made as usize * channels);
        Ok(())
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: allocated in `open` and freed once.
        unsafe { sys::swr_free(&mut self.0) };
    }
}

/// Turns the frames of one decoder into interleaved float samples.
pub(crate) struct ToFloat {
    context: Context,
    format: c_int,
    sample_rate: c_int,
    channels: usize,
}

impl ToFloat {
    /// For frames like `frame`.
    pub(crate) fn like(frame: &RawFrame) -> Result<ToFloat, MediaError> {
        let frame = frame.get();
        // SAFETY: a decoded audio frame has a valid layout and sample format,
        // which is what libav's own enum holds.
        let context = unsafe {
            let format = std::mem::transmute::<c_int, sys::AVSampleFormat>(frame.format);
            Context::open(
                &frame.ch_layout,
                format,
                frame.sample_rate,
                frame.sample_rate,
            )?
        };
        Ok(ToFloat {
            context,
            format: frame.format,
            sample_rate: frame.sample_rate,
            channels: usize::try_from(frame.ch_layout.nb_channels).unwrap_or(0),
        })
    }

    /// The samples of `frame`, in the channels it has.
    pub(crate) fn convert(&mut self, frame: &RawFrame) -> Result<Vec<f32>, MediaError> {
        let frame = frame.get();
        let is_alike = frame.format == self.format
            && frame.sample_rate == self.sample_rate
            && usize::try_from(frame.ch_layout.nb_channels) == Ok(self.channels);
        if !is_alike {
            return Err(MediaError::Decode {
                reason: "its sound changes its rate or channels midway".to_owned(),
            });
        }
        let mut samples = Vec::new();
        // SAFETY: the frame is as the context was opened for, and
        // `extended_data` holds the planes of its `nb_samples` samples.
        unsafe {
            self.context.convert(
                frame.extended_data.cast::<*const u8>().cast_const(),
                frame.nb_samples,
                self.channels,
                &mut samples,
            )?;
        }
        Ok(samples)
    }
}

/// Turns interleaved float samples at one rate into those at another.
pub(crate) struct Resampler {
    context: Context,
    channels: usize,
}

impl Resampler {
    pub(crate) fn new(channels: usize, from: u32, to: u32) -> Result<Resampler, MediaError> {
        let rate = |rate: u32| {
            let rate = c_int::try_from(rate).ok().filter(|&rate| rate > 0);
            rate.ok_or_else(|| MediaError::InvalidRequest {
                reason: "a sample rate is out of range".to_owned(),
            })
        };
        let (from, to) = (rate(from)?, rate(to)?);
        // SAFETY: libav fills in the layout for one or two channels, which
        // needs no freeing.
        let context = unsafe {
            let mut layout = std::mem::zeroed::<sys::AVChannelLayout>();
            sys::av_channel_layout_default(&mut layout, channels as c_int);
            Context::open(&layout, AV_SAMPLE_FMT_FLT, from, to)?
        };
        Ok(Resampler { context, channels })
    }

    /// Takes interleaved `samples` in and appends what comes out so far to
    /// `out`. The first that comes out is at the time of the first taken in.
    pub(crate) fn push(&mut self, samples: &[f32], out: &mut Vec<f32>) -> Result<(), MediaError> {
        let plane = samples.as_ptr().cast::<u8>();
        let count = (samples.len() / self.channels) as c_int;
        // SAFETY: `plane` is the one plane of `count` interleaved samples.
        unsafe { self.context.convert(&plane, count, self.channels, out) }
    }

    /// Appends what is left once there is no more to take in.
    pub(crate) fn finish(&mut self, out: &mut Vec<f32>) -> Result<(), MediaError> {
        // SAFETY: a null input drains.
        unsafe { self.context.convert(ptr::null(), 0, self.channels, out) }
    }
}
